// core/export-react.ts —— R5：Model → 独立 React + Tailwind（shadcn 风格）项目
//
// 映射原则：组件结构 1:1（Surface/Row/Column/Card/Text/Button/Field/
// Table/Kv/Log…），数据来自 ui::model 记录（data.ts），样式走 studio
// token（index.css）。交互（-command / 事件边）以 TODO 注释标出，
// 后续按 catalog events 生成 handler 骨架。

import { zipSync, strToU8 } from 'fflate';
import type { Model } from './model';
import type { IRRecord, WidgetNode } from './types';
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

function weightStyle(w: WidgetNode): string {
  const wgt = w.props.weight;
  if (wgt === undefined || wgt === '') return '';
  return ` style={{ flex: '${Number(wgt)} 1 auto' }}`;
}

function genNode(w: WidgetNode, data: Record<string, unknown>, indent: number): string {
  const pad = ' '.repeat(indent);
  const kids = w.children.map((c) => genNode(c, data, indent + 2)).join('\n');
  const text = w.props.text ?? '';
  const title = w.props.title ?? '';
  const variant = w.props.variant ?? '';
  const ws = weightStyle(w);
  switch (w.kind) {
    case 'Surface':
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
    case 'Button':
      return `${pad}<Button${variant === 'primary' ? ' variant="primary"' : ''}${ws}>{${jsxText(text)}}</Button>`;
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
  const body = surfaces.map((w) => genNode(w, data, 6)).join('\n');
  const used = new Set(model.widgets.map((w) => w.kind));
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
      const title = w.props.title ? esc(w.props.title) : '';
      const pad = '        ';
      const titleLine = title ? `${pad}  <div className="win-title">${title}</div>` : '';
      if (f.collapsed) {
        const icLabel = esc(w.props.title || w.path);
        return `${pad}<button className="win-icon" style={{ left: ${f.x}, top: ${f.y}, zIndex: ${f.z ?? 0} }}>${icLabel}</button>`;
      }
      return `${pad}<section className="win" style={{ left: ${f.x}, top: ${f.y}, width: ${f.w}, height: ${f.h}, zIndex: ${f.z ?? 0} }}>
${titleLine}
${pad}  <div className="win-body">
${genNode(w, data, 10)}
${pad}  </div>
    </section>`;
    })
    .filter(Boolean)
    .join('\n');
  const layoutJson = JSON.stringify({ mode, bg, frames: liveFrames }, null, 2);

  files['src/App.tsx'] =
    mode === 'canvas'
      ? `// 由 rtcl 设计器导出：画布模式（窗口绝对布局，CDE 风格）
import { ${imports.join(', ')} } from './components/ui';
import { asLines, asRecord, asRows } from './data';

export default function App() {
  return (
    <div className="app-world">
${winBlocks}
    </div>
  );
}
`
      : `// 由 rtcl 设计器导出（docs/UI-DESIGNER-REACT.md R5）
// 交互（-command / 事件边）以 TODO 注释保留，待按 catalog events 生成。
import { ${imports.join(', ')} } from './components/ui';
import { asLines, asRecord, asRows } from './data';

export default function App() {
  return (
    <div className="board">
${body}
    </div>
  );
}
`;

  if (mode === 'canvas') {
    files['src/layout.ts'] = `// 画框布局（设计数据；后续 rtcl-wm 运行时使用）
export const layout = ${layoutJson} as const;
`;
  }

  files['src/data.ts'] = `// 由 ui::model 记录导出的数据（/info/cluster → data.info.cluster）
export const data = ${JSON.stringify(data, null, 2)} as const;

/** 数字键对象/数组 → 行数组（ui::model 的行值可能两种形态）。 */
export const asRows = (v: unknown) =>
  Object.values((v ?? {}) as Record<string, Record<string, unknown>>);
export const asLines = (v: unknown) => Object.values((v ?? {}) as Record<string, unknown>);
export const asRecord = (v: unknown) => (v ?? {}) as Record<string, unknown>;
`;

  if (mode === 'canvas') {
    files['src/index.css'] += `\n:root { --world-bg: ${JSON.stringify(bg)}; }\n`;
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
.win { position: absolute; background: #fff; border: 1px solid var(--border-d); border-radius: 8px; overflow: hidden; display: flex; flex-direction: column; }
.win-title { padding: 6px 10px; background: #494c47; color: #e8eae6; font-size: 12px; flex: none; }
.win-title:empty { display: none; }
.win-body { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 10px; padding: 12px; overflow: auto; }
.win-icon { position: absolute; width: 64px; height: 64px; border-radius: 8px; background: #fff; border: 1px solid var(--border-d); display: grid; place-items: center; font-size: 10px; color: #5d615c; }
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

  files['README.md'] = `# rtcl 导出界面

由 rtcl 设计器导出的 React + Tailwind 项目（shadcn 风格组件）。

\`\`\`bash
npm install
npm run dev
\`\`\`

- \`src/App.tsx\`：设计稿映射（交互以 TODO 注释保留）
- \`src/data.ts\`：ui::model 数据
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
