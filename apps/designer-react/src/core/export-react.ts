// core/export-react.ts —— R5：Model → 独立 React + Tailwind（shadcn 风格）项目
//
// 映射原则：组件结构 1:1（Surface/Row/Column/Card/Text/Button/Field/
// Table/Kv/Log…），数据来自 ui::model 记录（data.ts），样式走 studio
// token（index.css）。交互（-command / ui::on）导出为 commands.ts 命令
// 注册表（TS 侧实现）；画布模式另带 wm.tsx 窗口运行时。

import { zipSync, strToU8 } from 'fflate';
import type { Model } from './model';
import type { IRRecord, WidgetKind, WidgetNode } from './types';
import type { SurfaceFrame, WorldLayout } from './world';

export interface ExportWorld {
  layout?: WorldLayout;
  bg?: string;
  surfaces?: Record<string, SurfaceFrame>;
}

const esc = (s: string) =>
  s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/{/g, '&#123;').replace(/}/g, '&#125;');

const jsxText = (s: string) => JSON.stringify(s);

/** 模型记录 → 嵌套数据对象（/info/cluster → {info:{cluster:…}}）。 */
function buildData(records: IRRecord[]): Record<string, unknown> {
  const root: Record<string, unknown> = {};
  for (const rec of records) {
    if (rec.cls !== 'model' || rec.argv[1] !== 'set') continue;
    const path = rec.argv[2];
    let value: unknown = rec.argv[3] ?? '';
    try { value = JSON.parse(String(value)); } catch { /* 原串 */ }
    const segs = path.split('/').filter(Boolean);
    let cur = root;
    for (let i = 0; i < segs.length - 1; i++) {
      const k = segs[i];
      if (typeof cur[k] !== 'object' || cur[k] === null) cur[k] = {};
      cur = cur[k] as Record<string, unknown>;
    }
    cur[segs[segs.length - 1]] = value;
  }
  return root;
}

/** 数据路径取值（生成代码内联用，字符串形式）。 */
function dataExpr(data: Record<string, unknown>, path: string | undefined): string {
  if (!path) return 'undefined';
  const segs = path.split('/').filter(Boolean);
  let cur: unknown = data;
  for (const s of segs) {
    if (cur && typeof cur === 'object' && !Array.isArray(cur)) cur = (cur as Record<string, unknown>)[s];
    else return 'undefined';
  }
  return JSON.stringify(cur ?? null);
}

/** 交互脚本（-command / ui::on）→ 导出包命令注册表条目。 */
interface InteractionDef {
  key: string;
  script: string;
  path: string;
  event: string;
}

/** -command 绑定的事件（与 ui.tcl _parse_options 一致）。 */
const COMMAND_EVENT: Partial<Record<WidgetKind, string>> = { Confirm: 'ok', Form: 'commit' };

/** 收集设计稿交互：Tcl 脚本原文映射到 TS 侧命令键。 */
function collectInteractions(model: Model): {
  defs: InteractionDef[];
  byPath: Map<string, InteractionDef[]>;
} {
  const defs: InteractionDef[] = [];
  const byPath = new Map<string, InteractionDef[]>();
  const byScript = new Map<string, string>();
  let seq = 0;
  // 约定 -command @name 直接作键；否则自动 cmdN（原脚本可对照）
  const keyFor = (script: string): string => {
    const cached = byScript.get(script);
    if (cached) return cached;
    const explicit = /^@([A-Za-z_][\w-]*)$/.exec(script.trim());
    let key = explicit ? explicit[1] : `cmd${++seq}`;
    if (defs.some((d) => d.key === key)) key = `${key}_${++seq}`;
    byScript.set(script, key);
    return key;
  };
  const add = (path: string, event: string, script: string) => {
    if (!path || !script.trim()) return;
    const key = keyFor(script);
    if (!defs.some((d) => d.key === key)) defs.push({ key, script, path, event });
    const list = byPath.get(path) ?? [];
    if (!list.some((d) => d.key === key && d.event === event)) {
      list.push({ key, script, path, event });
    }
    byPath.set(path, list);
  };
  // 函数实例（origin=function）也在 widgets 中，命令同样导出
  for (const w of model.widgets) {
    const cmd = w.props.command;
    if (!cmd) continue;
    add(w.path, COMMAND_EVENT[w.kind] ?? 'click', cmd);
  }
  for (const rec of model.records) {
    if (rec.cls !== 'on') continue;
    const [cmd, path, event, script] = rec.argv;
    if (cmd !== 'ui::on' || !path || !event || script === undefined) continue;
    add(path, event, script);
  }
  return { defs, byPath };
}

function weightStyle(w: WidgetNode): string {
  const wgt = w.props.weight;
  if (wgt === undefined || wgt === '') return '';
  return ` style={{ flex: '${Number(wgt)} 1 auto' }}`;
}

function genNode(
  w: WidgetNode,
  data: Record<string, unknown>,
  indent: number,
  interactions: Map<string, InteractionDef[]>,
  opts: { bareSurface?: boolean } = {},
): string {
  const pad = ' '.repeat(indent);
  const kids = w.children.map((c) => genNode(c, data, indent + 2, interactions)).join('\n');
  const text = w.props.text ?? '';
  const title = w.props.title ?? '';
  const variant = w.props.variant ?? '';
  const ws = weightStyle(w);
  switch (w.kind) {
    case 'Surface':
      // 画布模式的 Window 已提供画框与标题；surface 只留内容，避免双标题/双边框
      if (opts.bareSurface) return kids;
      return `${pad}<section className="surface">
${pad}  <div className="surface-title">${esc(title)}</div>
${pad}  <div className="surface-body">
${kids}
${pad}  </div>
${pad}</section>`;
    case 'Row':
      return `${pad}<div className="row"${ws}>
${kids}
${pad}</div>`;
    case 'Column':
      return `${pad}<div className="col"${ws}>
${kids}
${pad}</div>`;
    case 'Card':
      return `${pad}<div className="card"${ws}>
${kids}
${pad}</div>`;
    case 'Divider':
      return `${pad}<hr className="divider" />`;
    case 'Text': {
      const tag = variant === 'h1' ? 'h1' : variant === 'h2' ? 'h2' : variant === 'h3' ? 'h3' : 'p';
      return `${pad}<${tag} className="text${variant ? ' text-' + variant : ''}"${ws}>{${jsxText(text)}}</${tag}>`;
    }
    case 'Button': {
      const clicks = (interactions.get(w.path) ?? []).filter((d) => d.event === 'click');
      const onClick = clicks.length
        ? ` onClick={() => runAll(${JSON.stringify(clicks.map((d) => d.key))}, { path: ${jsxText(w.path)}, event: 'click' })}`
        : '';
      return `${pad}<Button${variant === 'primary' ? ' variant="primary"' : ''}${ws}${onClick}>{${jsxText(text)}}</Button>`;
    }
    case 'Field':
      return `${pad}<label className="field"${ws}><span>${esc(w.props.label ?? '')}</span><Input defaultValue={${dataExpr(data, w.props.path)}} /></label>`;
    case 'Checkbox':
      return `${pad}<label className="check"${ws}><Checkbox defaultChecked={${dataExpr(data, w.props.path)} === true} /> ${esc(w.props.label ?? '')}</label>`;
    case 'Slider':
      return `${pad}<Slider defaultValue={${dataExpr(data, w.props.path)}}${ws} />`;
    case 'Choice':
      return `${pad}<Select${ws}><option>（选择）</option></Select>`;
    case 'Table': {
      const cols = String(w.props.columns ?? '').split(/\s+/).filter(Boolean);
      const rows = dataExpr(data, w.props.path);
      const head = cols.map((c) => `<th>${esc(c)}</th>`).join('');
      const body = `{asRows(${rows}).map((r, i) => (
${pad}  <tr key={i}>{${JSON.stringify(cols)}.map((c) => <td key={c}>{String(r?.[c] ?? '')}</td>)}</tr>
${pad}))}`;
      return `${pad}<table className="table"${ws}>
${pad}  <thead><tr>${head}</tr></thead>
${pad}  <tbody>${body}</tbody>
${pad}</table>`;
    }
    case 'Kv': {
      const keys = String(w.props.keys ?? '').split(/\s+/).filter(Boolean);
      const obj = dataExpr(data, w.props.path);
      const items = `{Object.entries(asRecord(${obj})).filter(([k]) => ${JSON.stringify(keys)}.includes(k)).map(([k, v]) => (
${pad}  <div key={k} className="kv-row"><dt>{k}</dt><dd>{String(v)}</dd></div>
${pad}))}`;
      return `${pad}<dl className="kv"${ws}>${items}</dl>`;
    }
    case 'Log': {
      const lines = dataExpr(data, w.props.path);
      const rows = `{asLines(${lines}).map((l, i) => (
${pad}  <div key={i} className={'log-line log-' + (typeof l === 'object' && l && 'level' in (l as object) ? String((l as Record<string, unknown>).level) : 'info')}>{typeof l === 'object' && l ? String((l as Record<string, unknown>).text ?? '') : String(l)}</div>
${pad}))}`;
      return `${pad}<div className="log"${ws}>${rows}</div>`;
    }
    default:
      return `${pad}{/* TODO(${w.kind}): ${esc(w.props.title ?? w.path)} —— 该组件待映射 */}\n${pad}<div className="placeholder"${ws}>${esc(w.kind)} · ${esc(w.path)}</div>`;
  }
}

/** 生成项目文件清单（path → 内容）。 */
export function exportReactFiles(
  model: Model,
  world?: ExportWorld,
): Record<string, string> {
  const data = buildData(model.records);
  const surfaces = model.widgets.filter((w) => !w.path.includes('.', 1) && w.kind === 'Surface');
  const frames = world?.surfaces ?? {};
  // 布局模式：显式指定优先；auto = 单 surface 流式、多 surface 画布
  const mode: 'canvas' | 'flow' =
    world?.layout && world.layout !== 'auto'
      ? world.layout
      : surfaces.filter((w) => frames[w.path]).length > 1
        ? 'canvas'
        : 'flow';
  const bg = world?.bg ?? '#494c47';
  // CSS 变量不能带 JSON 引号（会被当作非法颜色 → transparent）
  const cssBg = /^#[0-9a-fA-F]{3,8}$/.test(bg) ? bg : '#494c47';
  const interactions = collectInteractions(model);
  const body = surfaces.map((w) => genNode(w, data, 6, interactions.byPath)).join('\n');
  const used = new Set(model.widgets.map((w) => w.kind));
  const usesCommands = model.widgets.some(
    (w) => w.kind === 'Button' && (interactions.byPath.get(w.path) ?? []).some((d) => d.event === 'click'),
  );
  const imports: string[] = [];
  if (used.has('Button')) imports.push('Button');
  if (used.has('Field')) imports.push('Input');
  if (used.has('Checkbox')) imports.push('Checkbox');
  if (used.has('Slider')) imports.push('Slider');
  if (used.has('Choice')) imports.push('Select');

  const files: Record<string, string> = {};

  files['package.json'] = JSON.stringify({
    name: 'rtcl-exported-ui',
    private: true,
    version: '0.1.0',
    type: 'module',
    scripts: { dev: 'vite', build: 'tsc --noEmit && vite build', preview: 'vite preview' },
    dependencies: { clsx: '^2.1.1', react: '^18.3.1', 'react-dom': '^18.3.1' },
    devDependencies: {
      '@tailwindcss/vite': '^4.0.0',
      '@types/react': '^18.3.18',
      '@types/react-dom': '^18.3.5',
      '@vitejs/plugin-react': '^4.3.4',
      tailwindcss: '^4.0.0',
      typescript: '~5.7.2',
      vite: '^6.0.7',
    },
  }, null, 2);

  files['vite.config.ts'] = `import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

export default defineConfig({ plugins: [react(), tailwindcss()] });
`;

  files['tsconfig.json'] = JSON.stringify({
    compilerOptions: {
      target: 'ES2022', lib: ['ES2022', 'DOM', 'DOM.Iterable'], module: 'ESNext',
      moduleResolution: 'bundler', jsx: 'react-jsx', strict: true, skipLibCheck: true,
      noEmit: true, types: ['vite/client'],
    },
    include: ['src'],
  }, null, 2);

  files['index.html'] = `<!DOCTYPE html>
<html lang="zh-CN">
  <head><meta charset="UTF-8" /><meta name="viewport" content="width=device-width, initial-scale=1.0" /><title>rtcl 导出界面</title></head>
  <body><div id="root"></div><script type="module" src="/src/main.tsx"></script></body>
</html>
`;

  files['src/main.tsx'] = `import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import './index.css';

createRoot(document.getElementById('root')!).render(<StrictMode><App /></StrictMode>);
`;

  // 画布模式：按画框绝对布局生成窗口；流式：保持 .board 纵排
  const liveFrames: Record<string, SurfaceFrame> = {};
  for (const w of surfaces) if (frames[w.path]) liveFrames[w.path] = frames[w.path];
  const winBlocks = surfaces
    .filter((w) => frames[w.path])
    .map((w) => {
      const f = frames[w.path];
      const attrs = [
        `id=${JSON.stringify(w.path)}`,
        `title=${JSON.stringify(w.props.title ?? '')}`,
        `x={${f.x}}`,
        `y={${f.y}}`,
        `width={${f.w}}`,
        `height={${f.h}}`,
      ];
      if (f.z) attrs.push(`z={${f.z}}`);
      if (f.ws) attrs.push(`ws={${f.ws}}`);
      if (f.collapsed) attrs.push('minimized');
      return `        <Window ${attrs.join(' ')}>\n${genNode(w, data, 10, interactions.byPath, { bareSurface: true })}\n        </Window>`;
    })
    .join('\n');
  const wsCount = Math.max(1, ...Object.values(liveFrames).map((f) => (f.ws ?? 0) + 1));
  const desktopOpen = `<Desktop${wsCount > 1 ? ` workspaces={${wsCount}}` : ''}>`;
  const layoutJson = JSON.stringify({ mode, bg: cssBg, frames: liveFrames }, null, 2);

  const uiImport = imports.length ? `import { ${imports.join(', ')} } from './components/ui';\n` : '';
  const cmdImport = usesCommands ? `import { runAll } from './commands';\n` : '';

  files['src/App.tsx'] =
    mode === 'canvas'
      ? `// 由 rtcl 设计器导出：画布模式（窗口绝对布局 + wm 运行时）
// 拖动标题 / 双击最小化 / 双击图标还原 / 右下角缩放 / 点击置顶。
// 交互脚本 → src/commands.ts（TS 侧实现，与 rtcl/ui 解耦）。
${uiImport}import { asLines, asRecord, asRows } from './data';
${cmdImport}import { Desktop, Window } from './wm';

export default function App() {
  return (
    ${desktopOpen}
${winBlocks}
    </Desktop>
  );
}
`
      : `// 由 rtcl 设计器导出（docs/UI-DESIGNER-REACT.md R5）
// 交互脚本 → src/commands.ts（TS 侧实现，与 rtcl/ui 解耦）。
${uiImport}import { asLines, asRecord, asRows } from './data';
${cmdImport}
export default function App() {
  return (
    <div className="board">
${body}
    </div>
  );
}
`;

  if (mode === 'canvas') {
    files['src/layout.ts'] = `// 画框布局（设计数据；wm.tsx 以 Window props 接收初始帧）
export const layout = ${layoutJson} as const;
`;
  }

  const scriptMap = interactions.defs
    .map((d) => `  ${JSON.stringify(d.key)}: ${JSON.stringify(d.script)},`)
    .join('\n');
  const handlerEntries = interactions.defs
    .map((d) => `  ${JSON.stringify(d.key)}: (ctx) => {
    // 原脚本 ${JSON.stringify(d.script)}（${d.path} ${d.event}）
    // TODO: 在此实现真实业务（fetch 后端 / 更新本地状态）。
    console.info('[command] ${d.key}', ctx);
  },`)
    .join('\n');

  // 交互命令注册表：Tcl 脚本留在注释里对照，TS 侧实现与 rtcl/ui 解耦
  files['src/commands.ts'] = `// 由 rtcl 设计器导出：交互命令注册表（TS 侧，与 rtcl/ui 解耦）
// 设计稿 -command / ui::on 的脚本登记为键（@name 或自动 cmdN）；
// 组件只负责 runAll(['key'], ctx)，业务写在 commands 里。
export interface CommandCtx {
  /** 触发组件的设计路径（.s.head.refresh）。 */
  path: string;
  /** 事件名（click / commit / rowopen…）。 */
  event: string;
  /** 事件明细（表格行号等）。 */
  detail?: string | number;
}

export type CommandHandler = (ctx: CommandCtx) => void | Promise<void>;

/** 键 → 设计稿原脚本（对照后端 Tcl 实现用）。 */
export const COMMAND_SCRIPTS: Record<string, string> = {
${scriptMap || '  // （设计稿未包含 -command / ui::on 脚本）'}
};

export const commands: Record<string, CommandHandler> = {
${handlerEntries || '  // （无交互命令；在导出应用中按需追加）'}
};

export function run(name: string, ctx: CommandCtx): void {
  const fn = commands[name];
  if (!fn) {
    console.warn('[command] 未注册：' + name, ctx);
    return;
  }
  void fn(ctx);
}

/** 同一事件可挂多条命令（Tcl handlers 列表语义）。 */
export function runAll(names: string[], ctx: CommandCtx): void {
  for (const n of names) run(n, ctx);
}
`;

  files['src/data.ts'] = `// 由 ui::model 记录导出的数据（/info/cluster → data.info.cluster）
export const data = ${JSON.stringify(data, null, 2)} as const;

/** 数字键对象/数组 → 行数组（ui::model 的行值可能两种形态）。 */
export const asRows = (v: unknown) =>
  Object.values((v ?? {}) as Record<string, Record<string, unknown>>);
export const asLines = (v: unknown) => Object.values((v ?? {}) as Record<string, unknown>);
export const asRecord = (v: unknown) => (v ?? {}) as Record<string, unknown>;
`;

  if (mode === 'canvas') {
    // 窗口运行时：拖拽 / 缩放 / 最小化 / 置顶 / 工作区（纯 React，无 rtcl 依赖）
    files['src/wm.tsx'] = `// 由 rtcl 设计器导出：画布窗口管理器
// 拖动标题 / 双击标题最小化 / 双击图标还原 / 右下角缩放 / 点击置顶。
// 工作区仅在画框出现 ws>0 时显示切换条。
import {
  createContext,
  useContext,
  useRef,
  useState,
  type PointerEvent as RPointerEvent,
  type ReactNode,
} from 'react';

const SNAP = 8;
const snap = (v: number) => Math.round(v / SNAP) * SNAP;

interface WmState {
  raise(id: string): void;
  zOf(id: string): number | undefined;
  activeWs: number;
}

const WmCtx = createContext<WmState | null>(null);

function useWm(): WmState {
  const ctx = useContext(WmCtx);
  if (!ctx) throw new Error('Window 必须放在 <Desktop> 内');
  return ctx;
}

export function Desktop({ workspaces = 1, children }: { workspaces?: number; children: ReactNode }) {
  const [activeWs, setActiveWs] = useState(0);
  const [zs, setZs] = useState<Record<string, number>>({});
  const counter = useRef(1000);
  const raise = (id: string) => {
    counter.current += 1;
    setZs((prev) => ({ ...prev, [id]: counter.current }));
  };
  return (
    <WmCtx.Provider value={{ raise, zOf: (id) => zs[id], activeWs }}>
      <div className="app-world">
        {children}
        {workspaces > 1 ? (
          <div className="ws-bar" title="虚拟工作区">
            {Array.from({ length: workspaces }, (_, i) => (
              <button
                key={i}
                type="button"
                className={i === activeWs ? 'on' : ''}
                title={'工作区 ' + (i + 1)}
                onClick={() => setActiveWs(i)}
              >
                {i + 1}
              </button>
            ))}
          </div>
        ) : null}
      </div>
    </WmCtx.Provider>
  );
}

export function Window({
  id,
  title = '',
  x,
  y,
  width,
  height,
  z = 0,
  ws = 0,
  minimized = false,
  children,
}: {
  id: string;
  title?: string;
  x: number;
  y: number;
  width: number;
  height: number;
  z?: number;
  ws?: number;
  minimized?: boolean;
  children?: ReactNode;
}) {
  const wm = useWm();
  const [frame, setFrame] = useState({ x, y, w: width, h: height });
  const [collapsed, setCollapsed] = useState(minimized);
  const drag = useRef<{ dx: number; dy: number } | null>(null);
  const resize = useRef<{ px: number; py: number; w: number; h: number } | null>(null);

  if (wm.activeWs !== ws) return null;
  const zi = wm.zOf(id) ?? z;

  const startDrag = (e: RPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    wm.raise(id);
    drag.current = { dx: e.clientX - frame.x, dy: e.clientY - frame.y };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onDrag = (e: RPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    setFrame((f) => ({ ...f, x: snap(e.clientX - d.dx), y: snap(e.clientY - d.dy) }));
  };
  const endDrag = (e: RPointerEvent<HTMLDivElement>) => {
    drag.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
  };
  const startResize = (e: RPointerEvent<HTMLDivElement>) => {
    e.stopPropagation();
    resize.current = { px: e.clientX, py: e.clientY, w: frame.w, h: frame.h };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onResize = (e: RPointerEvent<HTMLDivElement>) => {
    const r = resize.current;
    if (!r) return;
    setFrame((f) => ({
      ...f,
      w: Math.max(120, snap(r.w + e.clientX - r.px)),
      h: Math.max(80, snap(r.h + e.clientY - r.py)),
    }));
  };
  const endResize = (e: RPointerEvent<HTMLDivElement>) => {
    resize.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
  };

  if (collapsed) {
    return (
      <button
        type="button"
        className="win-icon"
        style={{ left: frame.x, top: frame.y, zIndex: zi }}
        title="双击还原窗口"
        onDoubleClick={() => setCollapsed(false)}
      >
        {title || id}
      </button>
    );
  }

  return (
    <section
      className="win"
      style={{ left: frame.x, top: frame.y, width: frame.w, height: frame.h, zIndex: zi }}
      onPointerDown={() => wm.raise(id)}
    >
      {title ? (
        <div
          className="win-title"
          onPointerDown={startDrag}
          onPointerMove={onDrag}
          onPointerUp={endDrag}
          onDoubleClick={() => setCollapsed(true)}
        >
          <span className="win-title-text">{title}</span>
          <button
            type="button"
            className="win-btn"
            title="最小化"
            onPointerDown={(e) => e.stopPropagation()}
            onClick={() => setCollapsed(true)}
          >
            —
          </button>
        </div>
      ) : null}
      <div className="win-body">{children}</div>
      <div
        className="win-resize"
        title="拖动调整大小"
        onPointerDown={startResize}
        onPointerMove={onResize}
        onPointerUp={endResize}
      />
    </section>
  );
}
`;
  }

  files['src/components/ui.tsx'] = `import { clsx, type ClassValue } from 'clsx';

export const cn = (...a: ClassValue[]) => clsx(a);

export function Button({ variant = 'default', className, ...p }: React.ButtonHTMLAttributes<HTMLButtonElement> & { variant?: 'default' | 'primary' }) {
  return <button className={cn('btn', variant === 'primary' && 'btn-primary', className)} {...p} />;
}
export function Input(p: React.InputHTMLAttributes<HTMLInputElement>) {
  return <input className={cn('input', p.className)} {...p} />;
}
export function Select(p: React.SelectHTMLAttributes<HTMLSelectElement>) {
  return <select className={cn('input', p.className)} {...p} />;
}
export function Checkbox(p: React.InputHTMLAttributes<HTMLInputElement>) {
  return <input type="checkbox" className={cn('checkbox', p.className)} {...p} />;
}
export function Slider(p: React.InputHTMLAttributes<HTMLInputElement>) {
  return <input type="range" className={cn('slider', p.className)} {...p} />;
}
`;

  files['src/index.css'] = `@import "tailwindcss";

@theme {
  --color-background: #f3f5f2;
  --color-panel: #fbfdfa;
  --color-foreground: #292b28;
  --color-muted: #8b8e89;
  --color-border: #e4e6e3;
  --color-border-strong: #d8dad7;
  --color-primary: #292b28;
  --radius-lg: 10px;
  --font-sans: -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
  --font-mono: ui-monospace, "SF Mono", Consolas, monospace;
}

:root { --panel: #fbfdfa; --border: #e4e6e3; --border-d: #d8dad7; --text: #292b28; --muted: #8b8e89; --dark: #292b28; }
* { box-sizing: border-box; }
body { margin: 0; font-family: var(--font-sans); font-size: 13px; color: var(--text); background: var(--color-background); }
.board { padding: 24px; display: flex; flex-direction: column; gap: 16px; }
.app-world { position: fixed; inset: 0; overflow: hidden; background: var(--world-bg); }
.win { position: absolute; background: #fff; border: 1px solid var(--border-d); border-radius: 8px; overflow: hidden; display: flex; flex-direction: column; box-shadow: 0 2px 10px rgba(0,0,0,0.12); }
.win-title { padding: 6px 8px 6px 10px; background: #494c47; color: #e8eae6; font-size: 12px; flex: none; display: flex; align-items: center; gap: 8px; cursor: move; user-select: none; touch-action: none; }
.win-title-text { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.win-btn { flex: none; width: 18px; height: 18px; border: 0; border-radius: 4px; background: transparent; color: #c9cec6; font: inherit; line-height: 1; cursor: pointer; opacity: 0; }
.win:hover .win-btn { opacity: 1; }
.win-btn:hover { background: rgba(255,255,255,0.14); color: #fff; }
.win-body { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 10px; padding: 12px; overflow: auto; }
.win-resize { position: absolute; right: 0; bottom: 0; width: 14px; height: 14px; cursor: nwse-resize; touch-action: none; }
.win-resize::after { content: ""; position: absolute; right: 3px; bottom: 3px; width: 7px; height: 7px; border-right: 2px solid #c6cbc3; border-bottom: 2px solid #c6cbc3; opacity: 0.55; }
.win-icon { position: absolute; width: 64px; height: 64px; border-radius: 8px; background: #fff; border: 1px solid var(--border-d); display: grid; place-items: center; align-content: center; padding: 4px; font-size: 10px; line-height: 1.25; text-align: center; word-break: break-all; overflow: hidden; color: #5d615c; cursor: pointer; box-shadow: 0 2px 8px rgba(0,0,0,0.18); }
.win-icon:hover { border-color: #9aa39a; color: #292b28; }
.ws-bar { position: absolute; left: 50%; bottom: 12px; transform: translateX(-50%); display: flex; gap: 4px; padding: 4px; border-radius: 8px; background: rgba(30,31,28,0.72); z-index: 2000000; }
.ws-bar button { width: 28px; height: 22px; border: 0; border-radius: 5px; background: transparent; color: #c9cec6; font: inherit; font-size: 12px; cursor: pointer; }
.ws-bar button:hover { background: rgba(255,255,255,0.12); }
.ws-bar button.on { background: #e8eae6; color: #292b28; }
.surface { background: #fff; border: 1px solid var(--border-d); border-radius: 8px; box-shadow: 0 1px 3px rgba(0,0,0,0.05); overflow: hidden; }
.surface-title { padding: 8px 12px; border-bottom: 1px solid var(--border); color: var(--muted); font-size: 12px; }
.surface-title:empty { display: none; }
.surface-body { padding: 12px; display: flex; flex-direction: column; gap: 10px; }
.row { display: flex; flex-direction: row; gap: 10px; align-items: center; }
.col { display: flex; flex-direction: column; gap: 10px; }
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 6px; padding: 10px; display: flex; flex-direction: column; gap: 8px; }
.divider { border: none; border-top: 1px solid var(--border); width: 100%; margin: 0; }
.text { color: var(--text); white-space: pre-wrap; }
.text-h1 { font-size: 20px; font-weight: 600; } .text-h2 { font-size: 17px; font-weight: 600; } .text-h3 { font-size: 15px; font-weight: 600; }
.text-caption { font-size: 11px; color: var(--muted); }
.btn { background: var(--panel); color: var(--text); border: 1px solid var(--border-d); border-radius: 6px; padding: 5px 14px; font: inherit; font-size: 13px; cursor: pointer; align-self: flex-start; }
.btn:hover { background: #f0f2ef; }
.btn-primary { background: var(--dark); border-color: var(--dark); color: #fff; }
.field { display: flex; flex-direction: column; gap: 4px; font-size: 12px; color: var(--muted); }
.input { background: #fff; border: 1px solid var(--border-d); border-radius: 6px; color: var(--text); padding: 5px 8px; font: inherit; font-size: 13px; }
.check { display: flex; gap: 8px; align-items: center; font-size: 13px; }
.checkbox { accent-color: var(--dark); }
.slider { accent-color: var(--dark); }
.table { width: 100%; border-collapse: collapse; background: #fff; border: 1px solid var(--border); border-radius: 6px; font-size: 12px; }
.table th { text-align: left; background: var(--panel); color: var(--muted); font-weight: 600; border-bottom: 1px solid var(--border); padding: 6px 10px; }
.table td { border-bottom: 1px solid #e7e9e6; padding: 6px 10px; }
.kv { margin: 0; background: #fff; border: 1px solid var(--border); border-radius: 6px; }
.kv-row { display: flex; border-bottom: 1px solid #e7e9e6; }
.kv-row:last-child { border-bottom: none; }
.kv-row dt { flex: 0 0 38%; padding: 6px 10px; color: var(--muted); font-family: var(--font-mono); font-size: 11px; }
.kv-row dd { flex: 1; margin: 0; padding: 6px 10px; font-family: var(--font-mono); font-size: 11px; }
.log { background: var(--panel); border: 1px solid var(--border); border-radius: 6px; font-family: var(--font-mono); font-size: 12px; line-height: 22px; padding: 6px 10px; }
.log-warn { color: #8a6d1f; } .log-error { color: #a3342d; }
.placeholder { border: 1px dashed var(--border-d); border-radius: 6px; padding: 16px; color: var(--muted); font-size: 11px; text-align: center; }
`;
  if (mode === 'canvas') {
    // 必须在 CSS 模板赋值后追加（此前 += 在赋值前是空操作）
    files['src/index.css'] += `\n:root { --world-bg: ${cssBg}; }\n`;
  }

  files['README.md'] = `# rtcl 导出界面

由 rtcl 设计器导出的 React + Tailwind 项目（shadcn 风格组件）。

\`\`\`bash
npm install
npm run dev
\`\`\`

- \`src/App.tsx\`：设计稿映射（画布模式接入 Desktop/Window 运行时）
- \`src/data.ts\`：ui::model 数据
- \`src/commands.ts\`：交互命令注册表（-command / ui::on 的 TS 实现）
- \`src/wm.tsx\`：画布窗口管理器（拖动/缩放/最小化/置顶/工作区）
- \`src/components/ui.tsx\`：shadcn 风格原语
`;

  return files;
}

/** 导出为 zip 字节（浏览器下载用）。 */
export function exportReactZip(model: Model, world?: ExportWorld): Uint8Array {
  const files = exportReactFiles(model, world);
  const entries: Record<string, Uint8Array> = {};
  for (const [p, c] of Object.entries(files)) entries[p] = strToU8(c);
  return zipSync(entries, { level: 6 });
}
