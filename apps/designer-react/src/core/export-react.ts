// core/export-react.ts —— R5：Model → 独立 React + Tailwind（shadcn 风格）项目
//
// 映射原则：组件结构 1:1（Surface/Row/Column/Card/Text/Button/Field/
// Table/Kv/Log…），数据来自 ui::model 记录（data.ts），样式走 studio
// token（index.css）。交互（-command / ui::on）导出为 commands.ts 命令
// 注册表（TS 侧实现）；画布模式另带 wm.tsx 窗口运行时。

import { zipSync, strToU8 } from 'fflate';
import { miniDesignerPackage } from './export-mini';
import { miniAppSource, miniCssSource, miniMainSource, miniRuntimeDts, miniWasmDts } from './export-mini-app';
import workerSourceRaw from '@/workers/rtcl-worker.ts?raw';
import uiRuntimeRaw from '@rtcl/ui-runtime?raw';
import regexpModRaw from '@rtcl/regexpmod?raw';
import wasmGlueRaw from '@rtcl/wasm?raw';
import type { Model } from './model';
import type { IRRecord, WidgetKind, WidgetNode } from './types';
import type { SurfaceFrame, WorldLayout } from './world';

export interface ExportWorld {
  layout?: WorldLayout;
  bg?: string;
  surfaces?: Record<string, SurfaceFrame>;
}

export interface ExportOpts {
  /** 自举导出：打包迷你设计器（内嵌解释器，可编辑/重投影） */
  selfhost?: boolean;
  /** wasm 二进制（自举导出必需；rtcl_wasm_bg.wasm 字节） */
  wasmBinary?: Uint8Array;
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

/** 数据路径取值（生成代码内联用）：导出包有响应式 model，读 useData()
 *  返回的 data；命令/表单通过 setModel 更新后自动重渲染。 */
function dataExpr(_data: Record<string, unknown>, path: string | undefined): string {
  if (!path) return 'undefined';
  return `resolvePath(data, ${JSON.stringify(path)})`;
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

/** Tcl 列表顶层切分（-rowactions 的 `name {script}` 对）。保留词内
 *  大括号/引号内容；完整包裹的 {…} 去掉外壳。 */
function splitTclList(s: string): string[] {
  const out: string[] = [];
  let cur = '';
  let depth = 0;
  let quote = false;
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (quote) {
      if (c === '\\' && i + 1 < s.length) { cur += s[++i]; continue; }
      if (c === '"') { quote = false; continue; }
      cur += c;
      continue;
    }
    if (c === '\\' && i + 1 < s.length) { cur += s[++i]; continue; }
    if (c === '{') { depth += 1; cur += c; continue; }
    if (c === '}') { depth -= 1; cur += c; continue; }
    if (c === '"' && depth === 0) { quote = true; continue; }
    if (/\s/.test(c) && depth === 0) {
      if (cur.trim()) out.push(cur);
      cur = '';
      continue;
    }
    cur += c;
  }
  if (cur.trim()) out.push(cur);
  return out.map((t) => (t.startsWith('{') && t.endsWith('}') ? t.slice(1, -1) : t));
}

/** JSON 类 prop → JS 表达式（非法 JSON 退化为字符串字面量）。 */
function jsonExpr(raw: string | undefined, fallback = 'null'): string {
  if (!raw || !raw.trim()) return fallback;
  try {
    JSON.parse(raw);
    return raw;
  } catch {
    return JSON.stringify(raw);
  }
}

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
    if (cmd) add(w.path, COMMAND_EVENT[w.kind] ?? 'click', cmd);
    // Table 行动作：-rowactions {open {script} del {script}} → rowopen/rowdel
    const rowactions = w.props.rowactions;
    if (rowactions) {
      const parts = splitTclList(rowactions);
      for (let i = 0; i + 1 < parts.length; i += 2) {
        add(w.path, `row${parts[i]}`, parts[i + 1]);
      }
    }
  }
  for (const rec of model.records) {
    if (rec.cls !== 'on') continue;
    const [cmd, path, event, script] = rec.argv;
    if (cmd !== 'ui::on' || !path || !event || script === undefined) continue;
    add(path, event, script);
  }
  return { defs, byPath };
}

/** 布局选项 → 内联样式（weight/gap/pad/width/height/justify/items）。
 *  设计器运行时按 layoutopts 解释这些选项；导出包此前只认 weight，
 *  导致 topbar 一类 `-gap 6` 紧凑条在导出后溢出。 */
function layoutStyle(w: WidgetNode): string {
  const parts: string[] = [];
  const size = (v: string | undefined): string | undefined => {
    if (v === undefined || v === '') return undefined;
    return Number.isFinite(Number(v)) ? `${Number(v)}px` : v;
  };
  const wgt = w.props.weight;
  if (wgt !== undefined && wgt !== '') parts.push(`flex: '${Number(wgt)} 1 auto'`);
  const gap = size(w.props.gap);
  if (gap) parts.push(`gap: '${gap}'`);
  const pad = size(w.props.pad);
  if (pad) parts.push(`padding: '${pad}'`);
  const width = size(w.props.width);
  if (width) parts.push(`width: '${width}'`);
  const height = size(w.props.height);
  if (height) parts.push(`height: '${height}'`);
  if (w.props.justify) parts.push(`justifyContent: '${w.props.justify}'`);
  if (w.props.items) parts.push(`alignItems: '${w.props.items}'`);
  return parts.length ? ` style={{ ${parts.join(', ')} }}` : '';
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
  const ws = layoutStyle(w);
  const keysFor = (event: string): string[] =>
    (interactions.get(w.path) ?? []).filter((d) => d.event === event).map((d) => d.key);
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
      const cls = `text${variant ? ' text-' + variant : ''}`;
      // 活绑定：-path → model 标量实时文本（-text 作缺省）
      if (w.props.path) {
        const live = `String(resolvePath(data, ${JSON.stringify(w.props.path)}) ?? ${JSON.stringify(text)})`;
        return `${pad}<${tag} className="${cls}"${ws}>{${live}}</${tag}>`;
      }
      return `${pad}<${tag} className="${cls}"${ws}>{${jsxText(text)}}</${tag}>`;
    }
    case 'Button': {
      const clicks = keysFor('click');
      const onClick = clicks.length
        ? ` onClick={() => runAll(${JSON.stringify(clicks)}, { path: ${jsxText(w.path)}, event: 'click' })}`
        : '';
      return `${pad}<Button${variant === 'primary' ? ' variant="primary"' : ''}${ws}${onClick}>{${jsxText(text)}}</Button>`;
    }
    case 'Field':
      return `${pad}<label className="field"${ws}><span>${esc(w.props.label ?? '')}</span><Input defaultValue={String(${dataExpr(data, w.props.path)} ?? '')} /></label>`;
    case 'Checkbox':
      return `${pad}<label className="check"${ws}><Checkbox defaultChecked={${dataExpr(data, w.props.path)} === true} /> ${esc(w.props.label ?? '')}</label>`;
    case 'Slider':
      return `${pad}<Slider defaultValue={Number(${dataExpr(data, w.props.path)} ?? 0)}${ws} />`;
    case 'Choice':
      return `${pad}<Select${ws}><option>（选择）</option></Select>`;
    case 'Table': {
      const cols = String(w.props.columns ?? '').split(/\s+/).filter(Boolean);
      const rows = dataExpr(data, w.props.path);
      // 行动作：-rowactions {open {…} del {…}} → rowopen/rowdel 命令键
      const acts: { name: string; keys: string[] }[] = [];
      if (w.props.rowactions) {
        const parts = splitTclList(w.props.rowactions);
        for (let i = 0; i + 1 < parts.length; i += 2) {
          acts.push({ name: parts[i], keys: keysFor(`row${parts[i]}`) });
        }
      }
      const clickKeys = keysFor('rowclick');
      const head = cols.map((c) => `<th>${esc(c)}</th>`).join('') + (acts.length ? '<th></th>' : '');
      const actionCell = acts.length
        ? `<td className="table-actions">${acts
            .map(
              (a) =>
                `<button className="row-action" onClick={() => runAll(${JSON.stringify(a.keys)}, { path: ${jsxText(w.path)}, event: 'row${a.name}', detail: i })}>${esc(a.name)}</button>`,
            )
            .join('')}</td>`
        : '';
      const onRow = clickKeys.length
        ? ` onClick={() => runAll(${JSON.stringify(clickKeys)}, { path: ${jsxText(w.path)}, event: 'rowclick', detail: i })}`
        : '';
      const body = `{asRows(${rows}).map((r, i) => (
${pad}  <tr key={i}${onRow}>{${JSON.stringify(cols)}.map((c) => <td key={c}>{String(r?.[c] ?? '')}</td>)}${actionCell}</tr>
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
    case 'Tree':
      return `${pad}<TreeView value={${dataExpr(data, w.props.path)}}${ws} />`;
    case 'Chart':
      return `${pad}<ChartView spec={${jsonExpr(w.props.vegalite)}} data={data}${ws} />`;
    case 'Trace':
      return `${pad}<TraceView spans={${dataExpr(data, w.props.path)}}${ws} />`;
    case 'Confirm': {
      const ok = keysFor('ok');
      const cancel = keysFor('cancel');
      const onOk = ok.length
        ? ` onConfirm={() => runAll(${JSON.stringify(ok)}, { path: ${jsxText(w.path)}, event: 'ok' })}`
        : '';
      const onCancel = cancel.length
        ? ` onCancel={() => runAll(${JSON.stringify(cancel)}, { path: ${jsxText(w.path)}, event: 'cancel' })}`
        : '';
      const danger = w.props.danger === 'true' || w.props.danger === '1';
      return `${pad}<ConfirmView danger={${danger}} preview={${jsonExpr(w.props.preview)}}${onOk}${onCancel}${ws} />`;
    }
    case 'Form': {
      const commit = keysFor('commit');
      const onSubmit = commit.length
        ? ` onSubmit={() => runAll(${JSON.stringify(commit)}, { path: ${jsxText(w.path)}, event: 'commit' })}`
        : '';
      const initial = w.props.path
        ? ` initial={asRecord(${dataExpr(data, w.props.path)})}`
        : '';
      const onField = w.props.path
        ? ` onFieldChange={(k, v) => setModel(${JSON.stringify(w.props.path)} + "/" + k, v)}`
        : '';
      return `${pad}<FormView schema={${jsonExpr(w.props.schema)}}${initial}${onField}${onSubmit}${ws} />`;
    }
    default:
      return `${pad}{/* TODO(${w.kind}): ${esc(w.props.title ?? w.path)} —— 该组件待映射 */}\n${pad}<div className="placeholder"${ws}>${esc(w.kind)} · ${esc(w.path)}</div>`;
  }
}

/** 生成项目文件清单（path → 内容）。 */
export function exportReactFiles(
  model: Model,
  world?: ExportWorld,
  opts: ExportOpts = {},
): Record<string, string> {
  const selfhost = opts.selfhost === true || model.widgets.some((w) => w.props.command === '@undo');
  if (selfhost) {
    const files = miniDesignerPackage(model, opts.wasmBinary);
    files['src/App.tsx'] = miniAppSource(model);
    files['src/index.css'] = miniCssSource();
    files['src/main.tsx'] = miniMainSource();
    files['src/mini/ui-runtime.d.ts'] = miniRuntimeDts();
    files['src/mini/wasm/rtcl_wasm.d.ts'] = miniWasmDts();
    return files;
  }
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
  // 设计稿声明 @undo/@redo → 导出包启用 model 级历史栈
  const needsHistory = interactions.defs.some((d) => d.key === 'undo' || d.key === 'redo');
  const body = surfaces.map((w) => genNode(w, data, 6, interactions.byPath)).join('\n');
  const used = new Set(model.widgets.map((w) => w.kind));
  const usesCommands = model.widgets.some((w) => {
    const list = interactions.byPath.get(w.path) ?? [];
    if (!list.length) return false;
    if (w.kind === 'Button') return list.some((d) => d.event === 'click');
    if (w.kind === 'Form') return list.some((d) => d.event === 'commit');
    if (w.kind === 'Confirm') return list.some((d) => d.event === 'ok' || d.event === 'cancel');
    if (w.kind === 'Table') return list.some((d) => d.event === 'rowclick' || d.event.startsWith('row'));
    return false;
  });
  const imports: string[] = [];
  if (used.has('Button')) imports.push('Button');
  if (used.has('Field')) imports.push('Input');
  if (used.has('Checkbox')) imports.push('Checkbox');
  if (used.has('Slider')) imports.push('Slider');
  if (used.has('Choice')) imports.push('Select');
  if (used.has('Tree')) imports.push('TreeView');
  if (used.has('Chart')) imports.push('ChartView');
  if (used.has('Trace')) imports.push('TraceView');
  if (used.has('Confirm')) imports.push('ConfirmView');
  if (used.has('Form')) imports.push('FormView');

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
  const dataNames = ['useData', 'resolvePath', 'setModel', 'asLines', 'asRecord', 'asRows'];
  if (needsHistory) dataNames.push('undo', 'redo');
  const dataImport = `import { ${dataNames.join(', ')} } from './data';\n`;
  const cmdImport = usesCommands ? `import { runAll } from './commands';\n` : '';

  files['src/App.tsx'] =
    mode === 'canvas'
      ? `// 由 rtcl 设计器导出：画布模式（窗口绝对布局 + wm 运行时）
// 拖动标题 / 双击最小化 / 双击图标还原 / 右下角缩放 / 点击置顶。
// 交互脚本 → src/commands.ts（TS 侧实现，与 rtcl/ui 解耦）。
${uiImport}${dataImport}
${cmdImport}import { Desktop, Window } from './wm';

export default function App() {
  const data = useData();
  return (
    ${desktopOpen}
${winBlocks}
    </Desktop>
  );
}
`
      : `// 由 rtcl 设计器导出（docs/UI-DESIGNER-REACT.md R5）
// 交互脚本 → src/commands.ts（TS 侧实现，与 rtcl/ui 解耦）。
${uiImport}${dataImport}
${cmdImport}
export default function App() {
  const data = useData();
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
  // 内置命令：设计稿声明 -command @undo/@redo 即获得 model 级历史栈
  const builtIn: Record<string, string> = {
    undo: '    undo();',
    redo: '    redo();',
  };
  const handlerEntries = interactions.defs
    .map((d) => {
      const body = builtIn[d.key]
        ?? `    // 原脚本 ${JSON.stringify(d.script)}（${d.path} ${d.event}）\n    // TODO: 在此实现真实业务（fetch 后端 / 更新本地状态）。\n    console.info('[command] ${d.key}', ctx);`;
      return `  ${JSON.stringify(d.key)}: (ctx) => {
${body}
  },`;
    })
    .join('\n');

  // 交互命令注册表：Tcl 脚本留在注释里对照，TS 侧实现与 rtcl/ui 解耦
  files['src/commands.ts'] = `// 由 rtcl 设计器导出：交互命令注册表（TS 侧，与 rtcl/ui 解耦）
// 设计稿 -command / ui::on 的脚本登记为键（@name 或自动 cmdN）；
// 组件只负责 runAll(['key'], ctx)，业务写在 commands 里。
//
// 数据更新（响应式 model）：
//   import { setModel } from './data';
//   setModel('/pods/0', { name: 'api', status: 'Running' });
// 写后所有 useData() 订阅（Table/Kv/Log/Chart/Tree/Trace/表单）自动重渲染。
${needsHistory ? "import { undo, redo } from './data';" : '// （本稿未声明 @undo/@redo，无历史栈导入）'}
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

  files['src/data.ts'] = `// 由 ui::model 记录导出的初始数据（/info/cluster → data.info.cluster）
// 可变 + 响应式：命令/表单调用 setModel 后，useData 订阅者自动重渲染。
import { useSyncExternalStore } from 'react';

export const data = ${JSON.stringify(data, null, 2)} as Record<string, unknown>;

let version = 0;
const listeners = new Set<() => void>();
const emit = () => {
  version += 1;
  listeners.forEach((l) => l());
};
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
};

/** 组件订阅数据版本（setModel 后自动重渲染）。 */
export function useData(): Record<string, unknown> {
  useSyncExternalStore(subscribe, () => version);
  return data;
}

// ── 历史栈（对齐设计器 undo/redo：整份 model 快照，≤50 步）──
const HISTORY_CAP = 50;
const undoStack: string[] = [];
const redoStack: string[] = [];
let lastSnapshot = JSON.stringify(data);

function restoreSnapshot(snap: string): void {
  const next = JSON.parse(snap) as Record<string, unknown>;
  for (const k of Object.keys(data)) delete data[k];
  Object.assign(data, next);
  emit();
}

/** 按 /a/b 路径写入数据（写入前压历史栈；undo/redo 可回滚）。 */
export function setModel(path: string, value: unknown): void {
  const segs = path.split('/').filter(Boolean);
  if (!segs.length) return;
  undoStack.push(lastSnapshot);
  if (undoStack.length > HISTORY_CAP) undoStack.shift();
  redoStack.length = 0;
  let cur: Record<string, unknown> = data;
  for (let i = 0; i < segs.length - 1; i++) {
    const k = segs[i];
    if (typeof cur[k] !== 'object' || cur[k] === null) cur[k] = {};
    cur = cur[k] as Record<string, unknown>;
  }
  cur[segs[segs.length - 1]] = value;
  lastSnapshot = JSON.stringify(data);
  emit();
}

/** 整体替换数据（同样入历史栈）。 */
export function replaceData(next: Record<string, unknown>): void {
  undoStack.push(lastSnapshot);
  if (undoStack.length > HISTORY_CAP) undoStack.shift();
  redoStack.length = 0;
  for (const k of Object.keys(data)) delete data[k];
  Object.assign(data, next);
  lastSnapshot = JSON.stringify(data);
  emit();
}

/** 撤销（回滚到上一份 model 快照）。 */
export function undo(): void {
  if (!undoStack.length) return;
  redoStack.push(lastSnapshot);
  lastSnapshot = undoStack.pop()!;
  restoreSnapshot(lastSnapshot);
}

/** 重做。 */
export function redo(): void {
  if (!redoStack.length) return;
  undoStack.push(lastSnapshot);
  lastSnapshot = redoStack.pop()!;
  restoreSnapshot(lastSnapshot);
}

/** 数据路径取值（生成代码用：/info/cluster → resolvePath(data, …)）。 */
export function resolvePath(root: unknown, path?: string): unknown {
  if (!path) return undefined;
  let cur: unknown = root;
  for (const s of path.split('/').filter(Boolean)) {
    if (cur && typeof cur === 'object') cur = (cur as Record<string, unknown>)[s];
    else return undefined;
  }
  return cur;
}

/** 数字键对象/数组 → 行数组（ui::model 的行值可能两种形态）。 */
export const asRows = (v: unknown) =>
  Object.values((v ?? {}) as Record<string, Record<string, unknown>>);
export const asLines = (v: unknown) => Object.values((v ?? {}) as Record<string, unknown>);
export const asRecord = (v: unknown) => (v ?? {}) as Record<string, unknown>;

// 调试口：控制台查看/断言当前数据
if (typeof window !== 'undefined') {
  (window as unknown as { __model?: () => unknown }).__model = () => data;
}
`;

  if (mode === 'canvas') {
    // 窗口运行时：拖拽 / 缩放 / 最小化 / 置顶 / 工作区（纯 React，无 rtcl 依赖）
    files['src/wm.tsx'] = `// 由 rtcl 设计器导出：画布窗口管理器
// 拖动标题 / 双击标题最小化 / 双击图标还原 / 右下角缩放 / 点击置顶。
// 工作区仅在画框出现 ws>0 时显示切换条。
import {
  createContext,
  useContext,
  useEffect,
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
  scale: number;
  resetTick: number;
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
  const [scale, setScale] = useState(1);
  const [resetTick, setResetTick] = useState(0);
  const counter = useRef(1000);
  const raise = (id: string) => {
    counter.current += 1;
    setZs((prev) => ({ ...prev, [id]: counter.current }));
  };
  // 宿主命令通道：rtcl:zoom（factor 缩放）/ rtcl:reset-layout（窗口回设计位）
  useEffect(() => {
    const onZoom = (e: Event) => {
      const factor = (e as CustomEvent<{ factor?: number }>).detail?.factor ?? 1;
      setScale((s) => Math.min(2.5, Math.max(0.4, s * factor)));
    };
    const onReset = () => setResetTick((t) => t + 1);
    window.addEventListener('rtcl:zoom', onZoom);
    window.addEventListener('rtcl:reset-layout', onReset);
    return () => {
      window.removeEventListener('rtcl:zoom', onZoom);
      window.removeEventListener('rtcl:reset-layout', onReset);
    };
  }, []);
  return (
    <WmCtx.Provider value={{ raise, zOf: (id) => zs[id], activeWs, scale, resetTick }}>
      <div className="app-world">
        <div className="world-scale" style={{ transform: 'scale(' + scale + ')' }}>
        {children}
        </div>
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
  const drag = useRef<{ sx: number; sy: number; fx: number; fy: number } | null>(null);
  const resize = useRef<{ px: number; py: number; w: number; h: number } | null>(null);
  // rtcl:reset-layout → 窗口回设计位（跳过首次挂载）
  const firstReset = useRef(true);
  useEffect(() => {
    if (firstReset.current) {
      firstReset.current = false;
      return;
    }
    setFrame({ x, y, w: width, h: height });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wm.resetTick]);

  if (wm.activeWs !== ws) return null;
  const zi = wm.zOf(id) ?? z;

  const startDrag = (e: RPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    wm.raise(id);
    drag.current = { sx: e.clientX, sy: e.clientY, fx: frame.x, fy: frame.y };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onDrag = (e: RPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    setFrame((f) => ({
      ...f,
      x: snap(d.fx + (e.clientX - d.sx) / wm.scale),
      y: snap(d.fy + (e.clientY - d.sy) / wm.scale),
    }));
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
      w: Math.max(120, snap(r.w + (e.clientX - r.px) / wm.scale)),
      h: Math.max(80, snap(r.h + (e.clientY - r.py) / wm.scale)),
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

  files['src/components/ui.tsx'] = `import { useState } from 'react';
import { clsx, type ClassValue } from 'clsx';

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

// ── 数据组件（ui::model 路径 / JSON prop）────────────────────────

const resolvePath = (root: unknown, path?: string): unknown => {
  if (!path) return undefined;
  let cur: unknown = root;
  for (const s of path.split('/').filter(Boolean)) {
    if (cur && typeof cur === 'object') cur = (cur as Record<string, unknown>)[s];
    else return undefined;
  }
  return cur;
};

const asList = (v: unknown): Record<string, unknown>[] =>
  Array.isArray(v)
    ? (v as Record<string, unknown>[])
    : Object.values((v ?? {}) as Record<string, Record<string, unknown>>);

function TreeNode({ name, value, depth }: { name: string; value: unknown; depth: number }) {
  const [open, setOpen] = useState(false);
  const isObj = value !== null && typeof value === 'object';
  if (!isObj) {
    return (
      <div className="tree-row" style={{ paddingLeft: depth * 12 }}>
        <span className="tree-key">{name}</span>
        <span className="tree-val">{String(value)}</span>
      </div>
    );
  }
  const entries = Object.entries(value as Record<string, unknown>);
  const preview = Array.isArray(value)
    ? '[' + entries.length + ' items]'
    : '{…} ' + entries.length + ' keys';
  return (
    <div>
      <button
        type="button"
        className="tree-row tree-toggle"
        style={{ paddingLeft: depth * 12 }}
        onClick={() => setOpen(!open)}
      >
        <span className="tree-arrow">{open ? '▾' : '▸'}</span>
        <span className="tree-key">{name}</span>
        <span className="tree-preview">{preview}</span>
      </button>
      {open
        ? entries.map(([k, v]) => <TreeNode key={k} name={k} value={v} depth={depth + 1} />)
        : null}
    </div>
  );
}

export function TreeView({ value, className }: { value: unknown; className?: string }) {
  return (
    <div className={cn('tree', className)}>
      <TreeNode name="(root)" value={value} depth={0} />
    </div>
  );
}

export function ChartView({
  spec,
  data,
  className,
}: {
  spec?: Record<string, any> | null;
  data: unknown;
  className?: string;
}) {
  const rows = asList(resolvePath(data, spec?.data?.name));
  const xf = spec?.encoding?.x?.field as string | undefined;
  const yf = spec?.encoding?.y?.field as string | undefined;
  const mark = String(spec?.mark ?? 'line');
  const pts: { x: string; y: number }[] = [];
  for (const r of rows) {
    if (!r || typeof r !== 'object') continue;
    const y = Number(yf ? r[yf] : r.v);
    if (!Number.isFinite(y)) continue;
    pts.push({ x: xf && r[xf] !== undefined && r[xf] !== null ? String(r[xf]) : '', y });
  }
  if (!pts.length) {
    return <div className={cn('chart', className)}><div className="chart-empty">无图表数据</div></div>;
  }
  let lo = Math.min(...pts.map((p) => p.y));
  let hi = Math.max(...pts.map((p) => p.y));
  if (lo === hi) {
    lo -= 1;
    hi += 1;
  }
  const pad = (hi - lo) * 0.08;
  lo -= pad;
  hi += pad;
  const yPct = (v: number) => (1 - (v - lo) / (hi - lo)) * 100;
  const xPct = (i: number) => (pts.length === 1 ? 50 : (i / (pts.length - 1)) * 100);
  const fmt = (v: number) => {
    const a = Math.abs(v);
    return String(a >= 1000 ? Math.round(v) : Math.round(v * 100) / 100);
  };
  const ticks = [0, 1, 2, 3, 4].map((k) => {
    const v = lo + ((hi - lo) * k) / 4;
    return { v, top: yPct(v) };
  });
  const step = Math.max(1, Math.ceil(pts.length / 7));
  const xTicks = pts.map((p, i) => ({ ...p, i })).filter((p) => p.i % step === 0);
  return (
    <div className={cn('chart', className)}>
      <div className="chart-plot">
        {ticks.map((t, k) => (
          <div key={k}>
            <div className="chart-grid" style={{ top: t.top + '%' }} />
            <div className="chart-ytick" style={{ top: t.top + '%' }}>{fmt(t.v)}</div>
          </div>
        ))}
        {xTicks.map((p) => (
          <div key={p.i} className="chart-xtick" style={{ left: xPct(p.i) + '%' }}>{p.x}</div>
        ))}
        {mark === 'bar' ? (
          pts.map((p, i) => {
            const band = 100 / pts.length;
            return (
              <div
                key={i}
                className="chart-bar"
                style={{
                  left: i * band + band * 0.12 + '%',
                  width: band * 0.76 + '%',
                  height: 100 - yPct(p.y) + '%',
                }}
              />
            );
          })
        ) : mark === 'point' ? (
          pts.map((p, i) => (
            <div
              key={i}
              className="chart-dot"
              style={{ left: xPct(i) + '%', top: yPct(p.y) + '%' }}
            />
          ))
        ) : (
          <svg className="chart-svg" viewBox="0 0 100 100" preserveAspectRatio="none">
            {mark === 'area' ? (
              <polygon
                points={'0,100 ' + pts.map((p, i) => xPct(i) + ',' + yPct(p.y)).join(' ') + ' 100,100'}
              />
            ) : null}
            <polyline
              points={pts.map((p, i) => xPct(i) + ',' + yPct(p.y)).join(' ')}
              vectorEffect="non-scaling-stroke"
            />
          </svg>
        )}
      </div>
    </div>
  );
}

interface TraceSpan {
  name?: string;
  start_ms?: number;
  dur_ms?: number;
  children?: TraceSpan[];
}

export function TraceView({ spans, className }: { spans: unknown; className?: string }) {
  const roots = Array.isArray(spans)
    ? (spans as TraceSpan[])
    : spans && typeof spans === 'object'
      ? ('start_ms' in (spans as Record<string, unknown>) || 'children' in (spans as Record<string, unknown>))
        ? [spans as TraceSpan]
        : (asList(spans) as unknown as TraceSpan[])
      : [];
  const flat: { name: string; start: number; dur: number; depth: number }[] = [];
  const walk = (arr: TraceSpan[], depth: number) => {
    for (const s of arr) {
      if (typeof s?.start_ms === 'number' && typeof s?.dur_ms === 'number') {
        flat.push({ name: s.name ?? '(span)', start: s.start_ms, dur: s.dur_ms, depth });
      }
      if (Array.isArray(s?.children)) walk(s.children, depth + 1);
    }
  };
  walk(roots, 0);
  if (!flat.length) {
    return <div className={cn('trace', className)}><div className="chart-empty">无 trace 数据</div></div>;
  }
  const min = Math.min(...flat.map((s) => s.start));
  const max = Math.max(...flat.map((s) => s.start + s.dur));
  const total = max - min || 1;
  return (
    <div className={cn('trace', className)}>
      {flat.map((s, i) => (
        <div className="trace-row" key={i}>
          <span className="trace-name" style={{ paddingLeft: s.depth * 10 }}>{s.name}</span>
          <span className="trace-track">
            <span
              className="trace-bar"
              style={{
                left: ((s.start - min) / total) * 100 + '%',
                width: Math.max(1, (s.dur / total) * 100) + '%',
              }}
            />
          </span>
        </div>
      ))}
    </div>
  );
}

export function ConfirmView({
  preview,
  danger = false,
  onConfirm,
  onCancel,
  className,
}: {
  preview?: unknown;
  danger?: boolean;
  onConfirm?: () => void;
  onCancel?: () => void;
  className?: string;
}) {
  const [decided, setDecided] = useState(false);
  const text = typeof preview === 'string' ? preview : preview ? JSON.stringify(preview, null, 2) : '';
  const decide = (fn?: () => void) => {
    if (decided) return;
    setDecided(true);
    fn?.();
  };
  return (
    <div className={cn('confirm', danger && 'danger', className)}>
      <div className="confirm-preview">{text || '确认执行此操作？'}</div>
      <div className="confirm-actions">
        <Button variant={danger ? 'primary' : 'default'} disabled={decided} onClick={() => decide(onConfirm)}>
          确认
        </Button>
        <Button disabled={decided} onClick={() => decide(onCancel)}>取消</Button>
      </div>
    </div>
  );
}

interface SchemaField {
  type?: string;
  title?: string;
  enum?: unknown[];
}

export function FormView({
  schema,
  initial,
  onSubmit,
  onFieldChange,
  className,
}: {
  schema?: {
    type?: string;
    properties?: Record<string, SchemaField>;
    required?: string[];
    [key: string]: unknown;
  } | null;
  initial?: Record<string, unknown>;
  onSubmit?: () => void;
  onFieldChange?: (key: string, value: unknown) => void;
  className?: string;
}) {
  const props = schema?.properties ?? {};
  const required = schema?.required ?? [];
  const [values, setValues] = useState<Record<string, unknown>>(() => {
    const seed: Record<string, unknown> = {};
    for (const k of Object.keys(props)) {
      seed[k] = initial?.[k] ?? (props[k].type === 'boolean' ? false : '');
    }
    return seed;
  });
  const [missing, setMissing] = useState<string[]>([]);
  const set = (k: string, v: unknown) => {
    setValues((prev) => ({ ...prev, [k]: v }));
    onFieldChange?.(k, v);
  };
  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    const miss = required.filter((k) => values[k] === '' || values[k] === undefined || values[k] === null);
    setMissing(miss);
    if (!miss.length) onSubmit?.();
  };
  return (
    <form className={cn('form', className)} onSubmit={submit}>
      <div className="form-grid">
        {Object.entries(props).map(([k, f]) => (
          <label className="form-field" key={k}>
            <span>
              {f.title ?? k}
              {required.includes(k) ? <b className="form-req"> *</b> : null}
            </span>
            {f.type === 'boolean' ? (
              <Checkbox checked={values[k] === true} onChange={(e) => set(k, e.target.checked)} />
            ) : f.enum ? (
              <Select value={String(values[k] ?? '')} onChange={(e) => set(k, e.target.value)}>
                <option value="">（选择）</option>
                {f.enum.map((o) => <option key={String(o)} value={String(o)}>{String(o)}</option>)}
              </Select>
            ) : (
              <Input
                type={f.type === 'number' || f.type === 'integer' ? 'number' : 'text'}
                value={String(values[k] ?? '')}
                onChange={(e) =>
                  set(k, f.type === 'number' || f.type === 'integer' ? Number(e.target.value) : e.target.value)
                }
              />
            )}
          </label>
        ))}
      </div>
      {missing.length ? <div className="form-err">必填：{missing.join('、')}</div> : null}
      <Button variant="primary" type="submit">提交</Button>
    </form>
  );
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
.world-scale { position: absolute; inset: 0; transform-origin: 0 0; }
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
.btn { background: var(--panel); color: var(--text); border: 1px solid var(--border-d); border-radius: 6px; padding: 5px 14px; font: inherit; font-size: 13px; cursor: pointer; align-self: flex-start; white-space: nowrap; }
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
.tree { background: var(--panel); border: 1px solid var(--border); border-radius: 6px; padding: 4px; font-size: 12px; }
.tree-row { display: flex; gap: 6px; align-items: center; width: 100%; border: 0; background: transparent; font: inherit; font-size: 12px; text-align: left; padding: 2px 6px; border-radius: 4px; color: var(--text); }
.tree-toggle { cursor: pointer; }
.tree-toggle:hover { background: #f0f2ef; }
.tree-arrow { width: 10px; color: var(--muted); flex: none; }
.tree-key { color: #2b4a6b; font-family: var(--font-mono); font-size: 11px; }
.tree-val { color: var(--text); font-family: var(--font-mono); font-size: 11px; overflow: hidden; text-overflow: ellipsis; }
.tree-preview { color: var(--muted); font-size: 11px; }
.chart { background: var(--panel); border: 1px solid var(--border); border-radius: 6px; padding: 8px 10px 22px; }
.chart-plot { position: relative; height: 130px; margin: 6px 34px 0 4px; }
.chart-grid { position: absolute; left: 0; right: 0; border-top: 1px solid #e2e5e1; }
.chart-ytick { position: absolute; right: -32px; transform: translateY(-50%); font-size: 10px; color: var(--muted); font-family: var(--font-mono); white-space: nowrap; }
.chart-xtick { position: absolute; bottom: -16px; transform: translateX(-50%); font-size: 10px; color: var(--muted); font-family: var(--font-mono); white-space: nowrap; }
.chart-bar { position: absolute; bottom: 0; background: #2b6cb8; border-radius: 2px 2px 0 0; }
.chart-dot { position: absolute; width: 7px; height: 7px; margin: -3.5px 0 0 -3.5px; border-radius: 50%; background: #2b6cb8; }
.chart-svg { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; }
.chart-svg polyline { fill: none; stroke: #2b6cb8; stroke-width: 2; }
.chart-svg polygon { fill: rgba(43,108,184,0.16); }
.chart-empty { color: var(--muted); font-size: 11px; text-align: center; padding: 20px; }
.trace { display: flex; flex-direction: column; gap: 3px; background: var(--panel); border: 1px solid var(--border); border-radius: 6px; padding: 8px; }
.trace-row { display: flex; align-items: center; gap: 8px; font-size: 11px; }
.trace-name { flex: 0 0 34%; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); color: var(--text); }
.trace-track { position: relative; flex: 1; height: 14px; background: #eef0ed; border-radius: 3px; overflow: hidden; }
.trace-bar { position: absolute; top: 2px; height: 10px; background: #7aa7d8; border-radius: 2px; }
.confirm { border: 1px solid var(--border-d); border-radius: 8px; background: #fff; padding: 12px; display: flex; flex-direction: column; gap: 10px; }
.confirm.danger { border-color: #a3342d; background: #fdf3f2; }
.confirm-preview { font-size: 12px; color: var(--text); white-space: pre-wrap; font-family: var(--font-mono); }
.confirm-actions { display: flex; gap: 8px; }
.confirm-actions .btn { align-self: auto; }
.form { display: flex; flex-direction: column; gap: 10px; }
.form-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 10px; }
.form-field { display: flex; flex-direction: column; gap: 4px; font-size: 12px; color: var(--muted); }
.form-req { color: #a3342d; }
.form-err { color: #a3342d; font-size: 12px; }
.form .btn { align-self: flex-start; }
.table-actions { white-space: nowrap; }
.row-action { border: 1px solid var(--border-d); background: var(--panel); color: var(--text); border-radius: 5px; font: inherit; font-size: 11px; padding: 2px 8px; margin-right: 4px; cursor: pointer; }
.row-action:hover { background: #f0f2ef; }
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
- \`src/data.ts\`：ui::model 初始数据 + 响应式 \`useData()/setModel()\`
- \`src/commands.ts\`：交互命令注册表（-command / ui::on 的 TS 实现）
- \`src/wm.tsx\`：画布窗口管理器（拖动/缩放/最小化/置顶/工作区）
- \`src/components/ui.tsx\`：shadcn 风格原语 + Tree/Chart/Trace/Confirm/Form

## 数据

数据路径与设计稿 \`ui::model\` 完全同形（\`/pods/0\` 等）。组件订阅
\`useData()\`，命令里调用 \`setModel\` 即自动重渲染：

\`\`\`ts
import { setModel } from './data';

setModel('/pods/0', { name: 'api-7f9', status: 'Running' });
\`\`\`

控制台 \`window.__model()\` 可查看当前数据。

## 交互

\`src/commands.ts\` 的 \`commands\` 注册表按设计稿脚本键实现；Button
click、Form commit、Confirm ok/cancel、Table \`row<action>/rowclick\`
（ctx.detail = 行号）都走同一 \`runAll\`：

\`\`\`ts
export const commands = {
  refresh: () => setModel('/info/updatedAt', Date.now()),
};
\`\`\`
`;

  return files;
}

/** 导出为 zip 字节（浏览器下载用）。 */
export function exportReactZip(
  model: Model,
  world?: ExportWorld,
  opts: ExportOpts = {},
): Uint8Array {
  const files = exportReactFiles(model, world, opts);
  const entries: Record<string, Uint8Array> = {};
  for (const [p, c] of Object.entries(files)) entries[p] = strToU8(c);
  if (opts.wasmBinary) entries['src/mini/wasm/rtcl_wasm_bg.wasm'] = opts.wasmBinary;
  return zipSync(entries, { level: 6 });
}
