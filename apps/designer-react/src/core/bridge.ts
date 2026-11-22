// core/bridge.ts —— wasm 宿主桥：rtcl 解释器跑在专用 Web Worker
//
// 主线程只做异步 RPC 与 UI 投影；所有 Tcl 执行（init/exec/design_load/
// 事件回灌）都在 worker 内。`_ui` 桥 op 由 worker 流回主线程，交给
// CanvasView 注入的 ui-runtime 应用（contract §3）。
//
// 恢复模型：worker 是 fresh-interpreter 边界——terminate + 重建即可
// 摆脱 wasm 中毒（recursive use / unreachable），无需整页 reload。
// 同时避免 wasm-bindgen 并发 init 的双实例问题（单 worker 单实例）。

import type { Catalog, IRRecord } from './types';

/** ui 事件回灌钩子（Canvas 视图注入）。 */
export interface UiBridge {
  applyOps(ops: unknown[]): void;
  fire(path: string, event: string, detail?: string | number): void;
  commitModel(path: string, value: unknown): void;
}

interface PendingCall {
  resolve(value: string | null): void;
  reject(error: Error): void;
}

interface WorkerMessage {
  kind: string;
  id?: number;
  ok?: boolean;
  value?: string | null;
  error?: string;
  ops?: unknown[];
  text?: string;
}

let worker: Worker | null = null;
let uiBridge: UiBridge | null = null;
/** 壳层 chrome（.shell.* 前缀）的 ops 分流钩子（ShellHost 注入）。 */
let shellOpsHandler: ((ops: unknown[]) => void) | null = null;
let ready = false;
let initPromise: Promise<void> | null = null;
let initWaiter: { resolve(): void; reject(error: Error): void } | null = null;
let initTimer: ReturnType<typeof setTimeout> | null = null;
let nextId = 1;
/** worker 代数（每 restart +1；调试/验收用）。 */
let generation = 0;
const pending = new Map<number, PendingCall>();

// ── host 桥（宿主注册表）：-command @name 直接复用宿主 TS handler ──
// Tcl 侧 unknown 把 @name 转发到 `_host` 桥命令；这里查表执行。
// 另注册 windows/viewport 查询命令（访问窗口/视口的能力）。
type HostHandler = (args: string[]) => void;
const hostHandlers = new Map<string, HostHandler>();
const hostQueries = new Map<string, () => unknown>();

/** 注册宿主命令（设计器真实操作的 TS handler）。 */
export function registerHostHandler(name: string, fn: HostHandler): void {
  hostHandlers.set(name, fn);
  if (typeof window !== 'undefined') {
    (window as unknown as { __hostHandlers?: string[] }).__hostHandlers = [...hostHandlers.keys()];
  }
}

/** 设计模式门闩例外：@name 是否已注册宿主命令（壳层 chrome 按钮）。 */
export function isHostRegistered(name: string): boolean {
  return hostHandlers.has(name);
}

/** 注册宿主查询（Tcl 侧以同名命令调用，返回 JSON 串）。 */
export function registerHostQuery(name: string, fn: () => unknown): void {
  hostQueries.set(name, fn);
}

/** 推送宿主状态到 worker（Tcl 查询命令 windows/viewport 读缓存）。 */
export function pushHostState(windows: unknown, viewport: unknown): void {
  if (!worker || !ready) return;
  worker.postMessage({
    kind: 'host_state',
    windows: JSON.stringify(windows),
    viewport: JSON.stringify(viewport),
  });
}

export function isReady(): boolean {
  return ready;
}

/** 调试计数（浏览器压力测试/回归用；不参与业务）。 */
export function bridgeStats(): { handlesCreated: number; generation: number; pending: number } {
  return { handlesCreated: generation, generation, pending: pending.size };
}

function clearInitWaiter(error?: Error): void {
  if (initTimer !== null) {
    clearTimeout(initTimer);
    initTimer = null;
  }
  if (initWaiter) {
    if (error) initWaiter.reject(error);
    else initWaiter.resolve();
    initWaiter = null;
  }
}

function failPending(error: Error): void {
  for (const [, p] of pending) p.reject(error);
  pending.clear();
}

function onWorkerMessage(ev: MessageEvent): void {
  const msg = ev.data as WorkerMessage;
  if (!msg || typeof msg !== 'object') return;
  switch (msg.kind) {
    case 'ready':
      ready = true;
      clearInitWaiter();
      break;
    case 'init_error':
      ready = false;
      clearInitWaiter(new Error(msg.error ?? 'worker 初始化失败'));
      break;
    case 'result': {
      const p = msg.id !== undefined ? pending.get(msg.id) : undefined;
      if (!p) break;
      pending.delete(msg.id!);
      if (msg.ok) p.resolve((msg.value ?? null) as string | null);
      else p.reject(new Error(msg.error ?? 'wasm 调用失败'));
      break;
    }
    case 'ops': {
      if (!Array.isArray(msg.ops)) break;
      const shellOps = (msg.ops as Array<{ op?: string; path?: string }>).filter(
        (op) => typeof op.path === 'string' && op.path.startsWith('.shell'),
      );
      const rest = (msg.ops as Array<{ op?: string; path?: string }>).filter(
        (op) => !(typeof op.path === 'string' && op.path.startsWith('.shell')),
      );
      if (typeof window !== 'undefined') {
        (window as unknown as { __opsSeen?: number }).__opsSeen = ((window as unknown as { __opsSeen?: number }).__opsSeen ?? 0) + 1;
        (window as unknown as { __shellOpsSeen?: number }).__shellOpsSeen =
          ((window as unknown as { __shellOpsSeen?: number }).__shellOpsSeen ?? 0) + shellOps.length;
      }
      if (shellOps.length) {
        (window as unknown as { __lastShellOps?: string[] }).__lastShellOps = [
          ...((window as unknown as { __lastShellOps?: string[] }).__lastShellOps ?? []),
          ...shellOps.map((o) => (o as { op: string; path?: string }).op + ' ' + (o as { path?: string }).path),
        ];
      }
      if (shellOps.length && shellOpsHandler) {
        try {
          shellOpsHandler(shellOps);
        } catch (e) {
          console.error('[bridge] shell applyOps', e);
        }
      }
      if (uiBridge && rest.length) {
        try {
          uiBridge.applyOps(rest);
        } catch (e) {
          console.error('[bridge] applyOps', e);
        }
      }
      break;
    }
    case 'ops_error':
      console.error('[bridge] _ui payload', msg.error);
      break;
    case 'host': {
      // worker 侧 unknown → _host 转发（payload = ["name", ...args]）：
      // 宿主注册表执行真实 TS handler
      try {
        const parsed = JSON.parse(String((ev.data as { payload?: string }).payload ?? '[]')) as
          | string[]
          | { name: string; args?: string[] };
        const name = Array.isArray(parsed) ? parsed[0] : parsed.name;
        const args = Array.isArray(parsed) ? parsed.slice(1) : (parsed.args ?? []);
        const f = hostHandlers.get(name);
        if (!f) throw new Error(`host 未注册：${name}`);
        f(args);
      } catch (e) {
        console.error('[bridge] host', e);
      }
      break;
    }
    case 'output':
      console.log('[rtcl]', String(msg.text ?? '').replace(/\n$/, ''));
      break;
    case 'panic':
      if (typeof window !== 'undefined') {
        (window as unknown as { __wasm_panic?: string }).__wasm_panic = msg.text ?? '';
      }
      console.error('[rtcl] wasm panic', msg.text);
      break;
    default:
      break;
  }
}

function onWorkerFailure(error: Error): void {
  ready = false;
  clearInitWaiter(error);
  failPending(error);
}

function spawnWorker(): Worker {
  const w = new Worker(new URL('../workers/rtcl-worker.ts', import.meta.url), {
    type: 'module',
    name: 'rtcl-interp',
  });
  w.onmessage = onWorkerMessage;
  w.onerror = (ev) => {
    onWorkerFailure(new Error(ev.message || 'rtcl worker 异常'));
  };
  w.onmessageerror = () => {
    onWorkerFailure(new Error('rtcl worker 消息无法反序列化'));
  };
  return w;
}

function teardownWorker(): void {
  if (worker) {
    worker.onmessage = null;
    worker.onerror = null;
    worker.onmessageerror = null;
    worker.terminate();
    worker = null;
  }
  ready = false;
}

export async function initBridge(_opts: { onOutput?: (s: string) => void } = {}): Promise<void> {
  if (ready) return;
  if (initPromise) return initPromise;
  initPromise = (async () => {
    teardownWorker();
    generation += 1;
    if (typeof window !== 'undefined') {
      (window as unknown as { __rtclHandlesCreated?: number }).__rtclHandlesCreated = generation;
    }
    const w = spawnWorker();
    worker = w;
    await new Promise<void>((resolve, reject) => {
      initWaiter = { resolve, reject };
      // wasm 2.3MB + init：给足超时，避免永久挂起
      initTimer = setTimeout(() => {
        clearInitWaiter(new Error('rtcl worker 初始化超时（30s）'));
      }, 30_000);
      w.postMessage({ kind: 'init' });
    });
    ready = true;
  })().catch((e) => {
    initPromise = null;
    teardownWorker();
    throw e;
  });
  return initPromise;
}

/** 终止当前 worker 并重建解释器（fresh wasm 实例，无整页 reload）。 */
export async function restartBridge(): Promise<void> {
  failPending(new Error('解释器已重启，未完成的调用被取消'));
  clearInitWaiter(new Error('解释器已重启'));
  teardownWorker();
  initPromise = null;
  await initBridge();
}

function call(op: 'exec' | 'design_load' | 'catalog' | 'event', script = ''): Promise<string | null> {
  if (!worker || !ready) return Promise.reject(new Error('wasm 尚未就绪'));
  const w = worker;
  const id = nextId++;
  return new Promise<string | null>((resolve, reject) => {
    pending.set(id, { resolve, reject });
    try {
      w.postMessage({ kind: 'call', id, op, script });
    } catch (e) {
      pending.delete(id);
      reject(e as Error);
    }
  });
}

export function attachUiBridge(bridge: UiBridge | null): void {
  uiBridge = bridge;
}

/** 壳层 chrome ops 分流（ShellHost 挂载后注入；画布收到的 ops 已扣除 .shell.*）。 */
export function attachShellOpsHandler(fn: ((ops: unknown[]) => void) | null): void {
  shellOpsHandler = fn;
  if (typeof window !== 'undefined') {
    (window as unknown as { __shellAttached?: boolean }).__shellAttached = fn !== null;
  }
}

export async function exec(script: string): Promise<string> {
  return (await call('exec', script)) ?? '';
}

export async function designLoad(script: string): Promise<{ records: IRRecord[] }> {
  const raw = await call('design_load', script);
  return { records: JSON.parse(raw ?? '[]') as IRRecord[] };
}

export async function catalogJson(): Promise<Catalog> {
  const raw = await call('catalog');
  return JSON.parse(raw ?? '{}') as Catalog;
}

export async function dispatchEvent(script: string): Promise<void> {
  await call('event', script);
}

/** Tcl 双引号词转义（无损四替换，docs/UI-DSL.md §8.19）。 */
export function quoteTclWord(s: string): string {
  return '"' + String(s)
    .replace(/\\/g, '\\\\')
    .replace(/"/g, '\\"')
    .replace(/\$/g, '\\$')
    .replace(/\[/g, '\\[') + '"';
}
