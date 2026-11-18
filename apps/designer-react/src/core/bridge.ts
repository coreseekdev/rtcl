// core/bridge.ts —— wasm 宿主桥：rtcl wasm 实例 + 设计器 API
//
// 复用 crates/rtcl-wasm/pkg（build.sh 产物，经 scripts/sync-wasm.sh 到
// public/pkg）。wasm 特性面不含 regexp，需注入 regexpmod（与旧版
// designer.html 同款 wrapper）。R4 将在此挂 designer::* Tcl 扩展包。

import init, { RtclHandle as WasmHandle } from '@rtcl/wasm';
import { makeRegexpMod } from '@rtcl/regexpmod';
import type { Catalog, IRRecord } from './types';

type RtclHandle = {
  exec(script: string): string;
  dispatch_event(script: string): void;
  design_load(script: string): string;
  design_catalog_json(): string;
  set_output_handler(fn: (s: string) => void): void;
  register_command(name: string, fn: (arg: string) => string): void;
  register_module(name: string, mod: unknown): void;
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

/** ui 事件回灌钩子（Canvas 视图注入）。 */
export interface UiBridge {
  applyOps(ops: unknown[]): void;
  fire(path: string, event: string, detail?: string | number): void;
  commitModel(path: string, value: unknown): void;
}

let handle: RtclHandle | null = null;
let uiBridge: UiBridge | null = null;
/** 初始化单例：boot 与画布 effect 并发进入时只允许创建一个 wasm 解释器。
 *
 * 竞态曾导致两个 RtclHandle：被 GC 的旧 handle 可能在另一次
 * design_load 的 `_ui` 回调中途析构，重入 wasm 分配器（dlmalloc
 * `psize >= size` 断言 / recursive use）。 */
let initPromise: Promise<void> | null = null;
let handlesCreated = 0;

export function isReady(): boolean {
  return handle !== null;
}

/** 调试计数（浏览器压力测试/回归用；不参与业务）。 */
export function bridgeStats(): { handlesCreated: number } {
  return { handlesCreated };
}

export async function initBridge(opts: { onOutput?: (s: string) => void } = {}): Promise<void> {
  if (handle) return;
  if (initPromise) return initPromise;
  initPromise = (async () => {
    // wasm-bindgen glue 经 Vite alias 静态导入：dev/build 都由 Vite
    // 处理 new URL('rtcl_wasm_bg.wasm', import.meta.url) 的资产语义。
    await init();
    const h = new WasmHandle() as unknown as RtclHandle;
    handlesCreated += 1;
    if (typeof window !== 'undefined') {
      (window as unknown as { __rtclHandlesCreated?: number }).__rtclHandlesCreated = handlesCreated;
    }
    h.set_output_handler(opts.onOutput ?? ((s) => console.log('[rtcl]', s.replace(/\n$/, ''))));
    if (!h.exec('namespace which -command ::regexp')) {
      h.register_module('regexp', makeRegexpMod());
      h.exec('load regexp');
      h.exec(REGEXP_SETUP_TCL);
    }
    // _ui 是唯一桥命令（契约 §3）；Canvas 挂载前为 noop
    h.register_command('_ui', (opsJson: string) => {
      if (uiBridge) uiBridge.applyOps(JSON.parse(opsJson));
      return '';
    });
    handle = h;
  })();
  try {
    await initPromise;
  } catch (e) {
    initPromise = null; // 允许重试（首次 init 失败不锁死）
    throw e;
  }
}

export function attachUiBridge(bridge: UiBridge | null): void {
  uiBridge = bridge;
}

/** wasm 调用深度：`_ui` 回调里（applyOps）若同步再进解释器会被
 * wasm-bindgen 的 RefCell 判为 recursive use（解锁后句柄中毒）。
 * 这里提前拒绝并给可操作错误，调用方应排到事件循环之后。 */
let wasmBusy = 0;

function withWasm<T>(label: string, fn: () => T): T {
  if (wasmBusy > 0) {
    throw new Error(`wasm 重入被拒绝（${label}）：请把这次调用排到事件循环之后`);
  }
  wasmBusy += 1;
  try {
    return fn();
  } finally {
    wasmBusy -= 1;
  }
}

export function exec(script: string): string {
  if (!handle) throw new Error('wasm 尚未就绪');
  return withWasm('exec', () => handle!.exec(script));
}

export function designLoad(script: string): { records: IRRecord[] } {
  if (!handle) throw new Error('wasm 尚未就绪');
  return withWasm('design_load', () => ({
    records: JSON.parse(handle!.design_load(script)) as IRRecord[],
  }));
}

export function catalogJson(): Catalog {
  if (!handle) throw new Error('wasm 尚未就绪');
  return withWasm('catalog_json', () => JSON.parse(handle!.design_catalog_json()) as Catalog);
}

export function dispatchEvent(script: string): void {
  if (!handle) throw new Error('wasm 尚未就绪');
  withWasm('dispatch_event', () => handle!.dispatch_event(script));
}

/** Tcl 双引号词转义（无损四替换，docs/UI-DSL.md §8.19）。 */
export function quoteTclWord(s: string): string {
  return '"' + String(s)
    .replace(/\\/g, '\\\\')
    .replace(/"/g, '\\"')
    .replace(/\$/g, '\\$')
    .replace(/\[/g, '\\[') + '"';
}
