// workers/rtcl-worker.ts —— rtcl wasm 解释器专用 worker
//
// 全部 Tcl 执行（init/exec/design_load/事件回灌）都在这里完成；主线程
// 只做 RPC 与 UI。`_ui` 桥 op 以消息流回主线程（ui-runtime DOM 投影），
// 因此设计载入期间主线程不阻塞，也不会与 wasm 借用发生重入。
//
// 协议：
//   main → worker  {kind:'init'}
//                  {kind:'call', id, op:'exec'|'design_load'|'catalog'|'event', script?}
//   worker → main  {kind:'ready'} | {kind:'init_error', error}
//                  {kind:'result', id, ok, value?, error?}
//                  {kind:'ops', ops}          // _ui 回调（design_load/事件期间）
//                  {kind:'output', text}      // tcl puts
//
// worker 是 fresh-interpreter 的边界：主线程 terminate() 后重建即得到
// 全新 wasm 实例，无需整页 reload。

import init, { RtclHandle as WasmHandle } from '@rtcl/wasm';
import { makeRegexpMod } from '@rtcl/regexpmod';

interface CallMessage {
  kind: 'call';
  id: number;
  op: 'exec' | 'design_load' | 'catalog' | 'event';
  script?: string;
}

type InMessage = { kind: 'init' } | CallMessage | { kind: 'host_state'; windows: string; viewport: string };

const post = (msg: unknown) => {
  (self as unknown as { postMessage(m: unknown): void }).postMessage(msg);
};

const REGEXP_SETUP_TCL = `
proc ::regexp {args} {
  set r [::regexp::regexp [join $args "\\u0001"]]
  if {[lindex $r 0] eq "__RXCAP"} {
    set k [lindex $r 1]
    set vals [lrange $r 2 end]
    set i 0
    foreach name [lrange $args [expr {[llength $args] - $k}] end] {
      upvar 1 $name v
      set v [lindex $vals $i]
      incr i
    }
    return 1
  }
  if {[lindex $r 0] eq "__RXIDX"} {
    set k [lindex $r 1]
    set pairs [lrange $r 2 end]
    set i 0
    foreach name [lrange $args [expr {[llength $args] - $k}] end] {
      upvar 1 $name v
      set v [lindex $pairs $i]
      incr i
    }
    return 1
  }
  return $r
}
proc ::regsub {args} {
  set r [::regexp::regsub [join $args "\\u0001"]]
  if {[lindex $r 0] eq "__RS"} {
    upvar 1 [lindex $args end] v
    set v [lindex $r 2]
    return [lindex $r 1]
  }
  return $r
}
`;

let handle: WasmHandle | null = null;
// 宿主状态缓存（主线程推送；Tcl 查询命令 windows/viewport 读这里）
let hostState = { windows: '[]', viewport: '{ "w": 0, "h": 0 }' };

/** wasm panic hook 写 globalThis.__wasm_panic（worker 没有 window）。 */
function panicText(): string | null {
  const t = (globalThis as unknown as { __wasm_panic?: string }).__wasm_panic;
  return t ?? null;
}

function reportPanic(): void {
  const text = panicText();
  if (text) post({ kind: 'panic', text });
}

async function boot(): Promise<void> {
  if (handle) return;
  await init();
  const h = new WasmHandle();
  h.set_output_handler((s) => post({ kind: 'output', text: s }));
  if (!h.exec('namespace which -command ::regexp')) {
    h.register_module('regexp', makeRegexpMod());
    h.exec('load regexp');
    h.exec(REGEXP_SETUP_TCL);
  }
  // host 桥：@name 命令经 unknown 转发主线程宿主注册表（fire-and-forget）
  h.register_command('_host', (json: string) => {
    post({ kind: 'host', payload: json });
    return '';
  });
  // 窗口/视口查询：主线程推送的宿主状态缓存（JSON 串）
  h.register_command('windows', () => hostState.windows);
  h.register_command('viewport', () => hostState.viewport);
  // _ui = 唯一桥命令：ops 直接 post 给主线程，返回空串保持 Tcl 侧契约
  h.register_command('_ui', (opsJson: string) => {
    let ops: unknown;
    try {
      ops = JSON.parse(opsJson);
    } catch (e) {
      post({ kind: 'ops_error', error: String((e as Error)?.message ?? e) });
      return '';
    }
    post({ kind: 'ops', ops });
    return '';
  });
  handle = h;
}

function call(msg: CallMessage): unknown {
  if (!handle) throw new Error('wasm 尚未就绪');
  (globalThis as unknown as { __wasm_panic?: string | null }).__wasm_panic = null;
  const script = msg.script ?? '';
  switch (msg.op) {
    case 'exec':
      return handle.exec(script);
    case 'design_load':
      return handle.design_load(script);
    case 'catalog':
      return handle.design_catalog_json();
    case 'event':
      handle.dispatch_event(script);
      return null;
    default:
      throw new Error(`未知 op：${String((msg as { op?: string }).op)}`);
  }
}

self.onmessage = async (ev: MessageEvent) => {
  const msg = ev.data as InMessage;
  if (!msg || typeof msg !== 'object') return;
  if (msg.kind === 'init') {
    try {
      await boot();
      post({ kind: 'ready' });
    } catch (e) {
      reportPanic();
      post({ kind: 'init_error', error: String((e as Error)?.message ?? e) });
    }
    return;
  }
  if (msg.kind === 'host_state') {
    hostState = { windows: msg.windows, viewport: msg.viewport };
    return;
  }
  if (msg.kind === 'call') {
    try {
      const value = call(msg);
      post({ kind: 'result', id: msg.id, ok: true, value });
    } catch (e) {
      reportPanic();
      post({ kind: 'result', id: msg.id, ok: false, error: String((e as Error)?.message ?? e) });
    }
  }
};

self.addEventListener('error', (ev) => {
  reportPanic();
  post({ kind: 'panic', text: panicText() ?? String((ev as ErrorEvent).message ?? 'worker error') });
});
self.addEventListener('unhandledrejection', (ev) => {
  reportPanic();
  post({ kind: 'panic', text: panicText() ?? String((ev as PromiseRejectionEvent).reason ?? 'worker rejection') });
});
