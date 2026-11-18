// core/export-mini-app.ts —— 迷你设计器 App / 样式模板（自举导出）
import type { Model } from './model';

export function miniAppSource(_model: Model): string {
  return `// 迷你设计器：内嵌 rtcl 解释器的可编辑自举界面
import { useEffect, useRef, useState } from 'react';
import { init, setOpsHandler, setOutputHandler, execTcl, loadDesign } from './mini/bridge';
import { createUiRuntime, registerDomRenderers, injectUiStyles } from './mini/ui-runtime.js';
import { DESIGN_SOURCE } from './source';

type WidgetRec = { path: string; type: string; props: Record<string, string> };
type Mode = 'design' | 'run';

const num = (v: unknown, d: number) => {
  const n = parseFloat(String(v ?? ''));
  return Number.isFinite(n) ? n : d;
};
const snap = (v: number) => Math.round(v / 8) * 8;

function quoteWord(s: string): string {
  const v = String(s);
  if (v !== '' && /^[A-Za-z0-9_.:/%+-]+$/.test(v)) return v;
  return '"' + v.replace(/\\\\/g, '\\\\\\\\').replace(/"/g, '\\\\"').replace(/\\$/g, '\\\\$').replace(/\\[/g, '\\\\[') + '"';
}

interface RuntimeLike {
  applyOps(ops: unknown[]): void;
}

export default function App() {
  const [source, setSource] = useState(DESIGN_SOURCE);
  const [draft, setDraft] = useState(DESIGN_SOURCE);
  const [status, setStatus] = useState('loading');
  const [msg, setMsg] = useState('');
  const [mode, setMode] = useState<Mode>('design');
  const [widgets, setWidgets] = useState<Map<string, WidgetRec>>(new Map());
  const [selected, setSelected] = useState<string | null>(null);
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 24, y: 24 });
  const [history, setHistory] = useState<string[]>([]);
  const [future, setFuture] = useState<string[]>([]);
  const stageRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLDivElement>(null);
  const runtimeRef = useRef<RuntimeLike | null>(null);
  const widgetsRef = useRef(widgets);
  widgetsRef.current = widgets;
  const modeRef = useRef<Mode>(mode);
  modeRef.current = mode;

  const applyFrames = () => {
    const stage = canvasRef.current;
    if (!stage) return;
    for (const [path, rec] of Array.from(widgetsRef.current.entries())) {
      if (rec.type !== 'Surface') continue;
      const el = stage.querySelector('[data-ui-path="' + path + '"]') as HTMLElement | null;
      if (!el) continue;
      el.style.position = 'absolute';
      el.style.margin = '0';
      el.style.overflow = 'hidden';
      el.style.left = num(rec.props.x, 0) + 'px';
      el.style.top = num(rec.props.y, 0) + 'px';
      el.style.width = num(rec.props.width, 480) + 'px';
      el.style.height = num(rec.props.height, 480) + 'px';
      el.style.zIndex = String(num(rec.props.z, 0));
    }
  };

  const loadSource = async (src: string, keepHistory = true) => {
    if (keepHistory) {
      setHistory((h) => [...h.slice(-24), source]);
      setFuture([]);
    }
    setSource(src);
    setDraft(src);
    await execTcl('foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }');
    await loadDesign(src);
    setStatus('ready');
  };

  useEffect(() => {
    let cancelled = false;
    injectUiStyles();
    void (async () => {
      setOpsHandler((ops: unknown[]) => {
        runtimeRef.current?.applyOps(ops);
        setWidgets((prev) => {
          const next = new Map(prev);
          for (const op of ops as Array<{ op: string; path?: string; type?: string; props?: Record<string, unknown> }>) {
            if (op.op === 'create' && op.path) {
              next.set(op.path, {
                path: op.path,
                type: String(op.type ?? ''),
                props: Object.fromEntries(Object.entries(op.props ?? {}).map(([k, v]) => [k, String(v)])),
              });
            } else if (op.op === 'delete' && op.path) {
              for (const k of [...next.keys()]) {
                if (k === op.path || k.startsWith(op.path + '.')) next.delete(k);
              }
            }
          }
          return next;
        });
        requestAnimationFrame(() => applyFrames());
      });
      setOutputHandler((t) => console.log('[rtcl]', t.replace(/\\n$/, '')));
      await init();
      if (cancelled) return;
      const runtime = createUiRuntime(canvasRef.current!, {
        fire: (path: string, event: string, detail?: string | number) => {
          if (modeRef.current === 'design') return;
          void execTcl(
            detail === undefined
              ? '::ui::fire ' + path + ' ' + event
              : '::ui::fire ' + path + ' ' + event + ' ' + detail,
          ).catch((e) => console.error(e));
        },
        commitModel: (path: string, value: unknown) => {
          void execTcl('ui::model set ' + path + ' ' + JSON.stringify(JSON.stringify(value))).catch((e) => console.error(e));
        },
        onError: (m: string) => console.error('[ui-runtime]', m),
      });
      registerDomRenderers(runtime);
      runtimeRef.current = runtime as unknown as RuntimeLike;
      await loadSource(DESIGN_SOURCE, false);
    })();
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const configure = async (path: string, opt: string, value: string) => {
    await execTcl('ui::configure ' + path + ' -' + opt + ' ' + quoteWord(value));
    setWidgets((prev) => {
      const next = new Map(prev);
      const rec = next.get(path);
      if (rec) next.set(path, { ...rec, props: { ...rec.props, [opt]: value } });
      return next;
    });
    requestAnimationFrame(() => applyFrames());
  };

  const undo = async () => {
    if (!history.length) return;
    const prev = history[history.length - 1];
    setHistory((h) => h.slice(0, -1));
    setFuture((f) => [source, ...f]);
    setSource(prev);
    setDraft(prev);
    await loadSource(prev, false);
  };
  const redo = async () => {
    if (!future.length) return;
    const next = future[0];
    setFuture((f) => f.slice(1));
    setHistory((h) => [...h, source]);
    setSource(next);
    setDraft(next);
    await loadSource(next, false);
  };
  const loadInitial = async () => { await loadSource(DESIGN_SOURCE, true); };

  // 设计模式：点选组件（拦截运行时点击语义）
  const onCanvasClick = (e: React.MouseEvent) => {
    if (mode !== 'design') return;
    const el = (e.target as HTMLElement).closest('[data-ui-path]') as HTMLElement | null;
    if (el) {
      e.preventDefault();
      e.stopPropagation();
      const path = el.dataset.uiPath ?? null;
      setSelected(path);
      // 同步设计稿内建的属性监视器（Kv -path /inspView 活绑定）
      const rec = path ? widgetsRef.current.get(path) : undefined;
      const view = rec
        ? { kind: rec.type, path: rec.path, ...rec.props }
        : { kind: '（未选中）' };
      void execTcl('ui::model set /inspView ' + quoteWord(JSON.stringify(view))).catch(() => undefined);
      return;
    }
    setSelected(null);
    void execTcl('ui::model set /inspView ' + quoteWord(JSON.stringify({ kind: '（未选中）' }))).catch(() => undefined);
  };

  const selectedRec = selected ? widgets.get(selected) : undefined;
  const surfaces = Array.from(widgets.values()).filter((w) => w.type === 'Surface');
  const fit = () => {
    const stage = stageRef.current;
    if (!stage) return;
    let x1 = Infinity, y1 = Infinity, x2 = -Infinity, y2 = -Infinity;
    for (const w of surfaces) {
      x1 = Math.min(x1, num(w.props.x, 0));
      y1 = Math.min(y1, num(w.props.y, 0));
      x2 = Math.max(x2, num(w.props.x, 0) + num(w.props.width, 480));
      y2 = Math.max(y2, num(w.props.y, 0) + num(w.props.height, 480));
    }
    if (!Number.isFinite(x1)) return;
    const z = Math.min((stage.clientWidth - 64) / Math.max(x2 - x1, 1), (stage.clientHeight - 64) / Math.max(y2 - y1, 1), 1);
    setZoom(z);
    setPan({ x: stage.clientWidth / 2 - (x1 + (x2 - x1) / 2) * z, y: stage.clientHeight / 2 - (y1 + (y2 - y1) / 2) * z });
  };
  const zoomBy = (factor: number) => {
    const stage = stageRef.current;
    if (!stage) return;
    const cx = stage.clientWidth / 2;
    const cy = stage.clientHeight / 2;
    setZoom((z) => {
      const nz = Math.min(2.5, Math.max(0.25, z * factor));
      setPan((p) => ({ x: cx - ((cx - p.x) / z) * nz, y: cy - ((cy - p.y) / z) * nz }));
      return nz;
    });
  };

  const onWheel = (e: React.WheelEvent) => {
    if (!e.ctrlKey && !e.metaKey) return;
    e.preventDefault();
    const rect = stageRef.current!.getBoundingClientRect();
    zoomBy(e.deltaY < 0 ? 1.15 : 1 / 1.15);
    void rect;
  };
  const panRef = useRef<{ px: number; py: number; ox: number; oy: number } | null>(null);
  const onBgPointerDown = (e: React.PointerEvent) => {
    if (e.target !== stageRef.current && !(e.target as HTMLElement).classList.contains('stage-transform')) return;
    panRef.current = { px: e.clientX, py: e.clientY, ox: pan.x, oy: pan.y };
    stageRef.current?.setPointerCapture(e.pointerId);
  };
  const onBgPointerMove = (e: React.PointerEvent) => {
    if (!panRef.current) return;
    setPan({ x: panRef.current.ox + e.clientX - panRef.current.px, y: panRef.current.oy + e.clientY - panRef.current.py });
  };
  const onBgPointerUp = () => { panRef.current = null; };

  const applyKey = (e: React.KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
      e.preventDefault();
      void loadSource(draft);
    }
  };

  const deleteWidget = async (path: string) => {
    await execTcl('ui::destroy ' + path);
    setWidgets((prev) => {
      const n = new Map(prev);
      for (const k of [...n.keys()]) {
        if (k === path || k.startsWith(path + '.')) n.delete(k);
      }
      return n;
    });
    setSelected(null);
    requestAnimationFrame(() => applyFrames());
  };

  return (
    <div className="mini-root">
      <header className="mini-topbar">
        <b className="mini-brand">rtcl 自举设计器</b>
        <button onClick={() => void undo()} disabled={!history.length} title="撤销（源码回滚）">↶</button>
        <button onClick={() => void redo()} disabled={!future.length} title="重做">↷</button>
        <span className={'mini-mode ' + mode}>{mode === 'design' ? '设计' : '运行'}</span>
        <button onClick={() => setMode(mode === 'design' ? 'run' : 'design')}>{mode === 'design' ? '▶ 运行' : '✎ 设计'}</button>
        <button title="缩放 80%" onClick={() => zoomBy(1 / 1.2)}>−</button>
        <span className="mini-zoom">{Math.round(zoom * 100)}%</span>
        <button title="缩放 120%" onClick={() => zoomBy(1.2)}>+</button>
        <button title="适配内容" onClick={fit}>适配</button>
        <button title="载入初始源码" onClick={() => void loadInitial()}>载入初始</button>
        <span className="mini-status">{status} · {widgets.size} 组件 · {surfaces.length} 窗体</span>
        {msg ? <span className="mini-msg">{msg}</span> : null}
      </header>
      <main className="mini-main">
        <aside className="mini-code">
          <div className="mini-code-head">源码（Ctrl+Enter 应用重投影）</div>
          <textarea
            className="mini-code-editor"
            spellCheck={false}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={applyKey}
          />
          <button className="mini-apply" onClick={() => void loadSource(draft)}>应用</button>
        </aside>
        <section
          ref={stageRef}
          className={'mini-stage' + (mode === 'design' ? ' design' : '')}
          onWheel={onWheel}
          onPointerDown={onBgPointerDown}
          onPointerMove={onBgPointerMove}
          onPointerUp={onBgPointerUp}
          onClickCapture={onCanvasClick}
        >
          <div className="stage-transform" style={{ transform: 'translate(' + pan.x + 'px,' + pan.y + 'px) scale(' + zoom + ')' }}>
            <div className="stage-canvas" ref={canvasRef} />
          </div>
        </section>
        <aside className="mini-insp">
          <div className="mini-code-head">属性监视器{selected ? ' · ' + selected : ''}</div>
          {selectedRec ? (
            Object.entries(selectedRec.props).map(([k, v]) => (
              <label className="mini-prop" key={k}>
                <span>-{k}</span>
                <input
                  value={v}
                  onChange={(e) => void configure(selectedRec.path, k, e.target.value)}
                />
              </label>
            ))
          ) : (
            <div className="mini-empty">画布点选组件后可编辑属性</div>
          )}
          {selectedRec ? (
            <button className="mini-del" onClick={() => void deleteWidget(selectedRec.path)}>
              删除组件
            </button>
          ) : null}
        </aside>
      </main>
    </div>
  );
}
`;
}

export function miniCssSource(): string {
  return `/* 迷你设计器样式（壳层 chrome；rui-* 由 ui-runtime 注入） */
:root { --bg: #494c47; --panel: #fbfdfa; --border: #e4e6e3; --border-d: #d8dad7; --text: #292b28; --muted: #8b8e89; --dark: #292b28; }
* { box-sizing: border-box; }
body { margin: 0; font-family: -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif; font-size: 13px; color: var(--text); background: #f3f5f2; }
.mini-root { display: flex; flex-direction: column; height: 100vh; }
.mini-topbar { display: flex; align-items: center; gap: 8px; padding: 8px 12px; background: var(--panel); border-bottom: 1px solid var(--border); }
.mini-brand { margin-right: 8px; }
.mini-topbar button { border: 1px solid var(--border-d); background: var(--panel); border-radius: 6px; padding: 4px 10px; font: inherit; cursor: pointer; white-space: nowrap; }
.mini-topbar button:disabled { opacity: 0.45; cursor: default; }
.mini-mode { padding: 2px 8px; border-radius: 4px; background: #e8eae6; font-size: 11px; color: var(--muted); }
.mini-zoom { min-width: 38px; text-align: center; color: var(--muted); font-size: 12px; }
.mini-status { margin-left: auto; color: var(--muted); font-size: 12px; }
.mini-msg { color: #2b6cb8; font-size: 12px; }
.mini-main { display: grid; grid-template-columns: 360px 1fr 260px; gap: 8px; padding: 8px; flex: 1; min-height: 0; }
.mini-code, .mini-insp { background: var(--panel); border: 1px solid var(--border); border-radius: 8px; display: flex; flex-direction: column; min-height: 0; overflow: auto; }
.mini-code-head { padding: 8px 10px; color: var(--muted); font-size: 12px; border-bottom: 1px solid var(--border); position: sticky; top: 0; background: var(--panel); z-index: 1; }
.mini-code-editor { flex: 1; min-height: 240px; border: 0; resize: none; padding: 10px; font: 12px/18px ui-monospace, Consolas, monospace; color: var(--text); background: transparent; outline: none; white-space: pre; }
.mini-apply { margin: 8px; border: 1px solid var(--dark); background: var(--dark); color: #fff; border-radius: 6px; padding: 6px 12px; cursor: pointer; }
.mini-stage { position: relative; overflow: hidden; background: var(--bg); border-radius: 8px; border: 1px solid var(--border); touch-action: none; cursor: default; }
.mini-stage.design [data-ui-path] { cursor: pointer; }
.stage-transform { position: absolute; left: 0; top: 0; transform-origin: 0 0; }
.stage-canvas { position: absolute; left: 0; top: 0; width: 0; height: 0; }
.stage-canvas .rui-surface { background: #fff; border: 1px solid var(--border-d); border-radius: 8px; }
.mini-prop { display: flex; align-items: center; gap: 6px; padding: 4px 10px; }
.mini-prop span { flex: 0 0 76px; color: var(--muted); font-family: ui-monospace, monospace; font-size: 11px; }
.mini-prop input { flex: 1; border: 1px solid var(--border-d); border-radius: 5px; padding: 4px 8px; font: inherit; min-width: 0; }
.mini-empty { padding: 12px; color: var(--muted); font-size: 12px; }
.mini-del { margin: 8px 10px; border: 1px solid #a3342d; color: #a3342d; background: #fff; border-radius: 6px; padding: 5px 10px; cursor: pointer; }
`;
}

export function miniMainSource(): string {
  return `import { createRoot } from 'react-dom/client';
import App from './App';
import './index.css';

createRoot(document.getElementById('root')!).render(<App />);
`;
}

export function miniRuntimeDts(): string {
  return `import type * as React from 'react';

export interface Runtime {
  applyOps(ops: unknown[]): void;
}

export interface RuntimeOpts {
  fire?: (path: string, event: string, detail?: string | number) => void;
  commitModel?: (path: string, value: unknown) => void;
  onError?: (m: string) => void;
}

export function createUiRuntime(root: HTMLElement, opts?: RuntimeOpts): Runtime;
export function registerDomRenderers(runtime: Runtime): void;
export function injectUiStyles(): void;
export type R = React;
`;
}

export function miniWasmDts(): string {
  return `declare const init: (input?: unknown) => Promise<unknown>;
export default init;
export class RtclHandle {
  constructor();
  exec(script: string): string;
  dispatch_event(script: string): void;
  design_load(script: string): string;
  design_catalog_json(): string;
  set_output_handler(fn: (s: string) => void): void;
  register_command(name: string, fn: (arg: string) => string): void;
  register_module(name: string, mod: unknown): void;
}
`;
}
