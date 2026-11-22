// core/export-mini.ts —— 自举导出：迷你设计器包
// 内嵌真实 rtcl 解释器 worker + ui-runtime 画布；组合稿即活界面。
// 画布可点选/改属性（ui::configure 实时生效），代码窗改源码重投影，
// undo/redo 为源码快照回滚。
import workerSourceRaw from '../workers/rtcl-worker.ts?raw';
import uiRuntimeRaw from '../../../../crates/rtcl-wasm/www/ui-runtime.js?raw';
import regexpModRaw from '../../../../crates/rtcl-wasm/www/regexpmod.js?raw';
import wasmGlueRaw from '../../../../crates/rtcl-wasm/pkg/rtcl_wasm.js?raw';
import type { Model } from './model';

export interface MiniOpts {
  /** wasm 二进制（rtcl_wasm_bg.wasm 字节；自举导出必需） */
  wasmBinary?: Uint8Array;
}

/** 生成自举迷你设计器包文件清单。 */
export function miniDesignerPackage(model: Model, wasmBinary?: Uint8Array): Record<string, string> {
  const source = model.serialize();
  const sourceLiteral = JSON.stringify(source);
  const workerTs = String(workerSourceRaw)
    .replace("from '@rtcl/wasm'", "from './wasm/rtcl_wasm.js'")
    .replace("from '@rtcl/regexpmod'", "from './regexpmod.js'");

  const files: Record<string, string> = {};

  files['package.json'] = JSON.stringify({
    name: 'rtcl-selfhost-designer',
    private: true,
    version: '0.1.0',
    type: 'module',
    scripts: { dev: 'vite', build: 'tsc --noEmit && vite build', preview: 'vite preview' },
    dependencies: { react: '^18.3.1', 'react-dom': '^18.3.1' },
    devDependencies: {
      '@types/react': '^18.3.18',
      '@types/react-dom': '^18.3.5',
      '@vitejs/plugin-react': '^4.3.4',
      typescript: '~5.7.2',
      vite: '^6.0.7',
    },
  }, null, 2);

  files['vite.config.ts'] = `import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({ plugins: [react()] });
`;

  files['tsconfig.json'] = JSON.stringify({
    compilerOptions: {
      target: 'ES2022',
      lib: ['ES2022', 'DOM', 'DOM.Iterable', 'WebWorker'],
      module: 'ESNext',
      moduleResolution: 'bundler',
      jsx: 'react-jsx',
      strict: true,
      skipLibCheck: true,
      noEmit: true,
      types: ['vite/client'],
    },
    include: ['src'],
  }, null, 2);

  files['index.html'] = `<!DOCTYPE html>
<html lang="zh-CN">
  <head><meta charset="UTF-8" /><meta name="viewport" content="width=device-width, initial-scale=1.0" /><title>rtcl 自举设计器</title></head>
  <body><div id="root"></div><script type="module" src="/src/main.tsx"></script></body>
</html>
`;

  files['src/main.tsx'] = `import { createRoot } from 'react-dom/client';
import App from './App';
import './index.css';

createRoot(document.getElementById('root')!).render(<App />);
`;

  files['src/source.ts'] = `// 设计稿源码（rtcl Tcl；源码编辑器可改，应用后经 project.load 重投影）
export const DESIGN_SOURCE = ${sourceLiteral} as string;
`;

  files['src/mini/wasm/rtcl_wasm.js'] = String(wasmGlueRaw);
  files['src/mini/regexpmod.js'] = String(regexpModRaw);
  files['src/mini/regexpmod.d.ts'] = "declare function makeRegexpMod(): unknown;\nexport { makeRegexpMod };";
  files['src/mini/ui-runtime.js'] = String(uiRuntimeRaw);
  files['src/mini/worker.ts'] = workerTs;


  files['src/mini/bridge.ts'] = `// 迷你设计器桥：worker 内 rtcl 解释器；_ui ops 回流画布。
type Pending = { resolve: (v: string) => void; reject: (e: Error) => void };
let worker: Worker | null = null;
let ready = false;
let initPromise: Promise<void> | null = null;
let initWaiter: { resolve(): void; reject(e: Error): void } | null = null;
let initTimer: ReturnType<typeof setTimeout> | null = null;
let nextId = 1;
const pending = new Map<number, Pending>();
let onOps: ((ops: unknown[]) => void) | null = null;
let onOutput: ((text: string) => void) | null = null;

export function setOpsHandler(fn: (ops: unknown[]) => void): void {
  onOps = fn;
}

export function setOutputHandler(fn: (text: string) => void): void {
  onOutput = fn;
}

function handle(msg: { kind: string; id?: number; ok?: boolean; value?: string; error?: string; ops?: unknown[]; text?: string }): void {
  switch (msg.kind) {
    case 'ready':
      ready = true;
      initWaiter?.resolve();
      break;
    case 'init_error':
      ready = false;
      initWaiter?.reject(new Error(msg.error ?? 'worker 初始化失败'));
      break;
    case 'ops':
      onOps?.(Array.isArray(msg.ops) ? msg.ops : []);
      break;
    case 'output':
      onOutput?.(String(msg.text ?? ''));
      break;
    case 'result': {
      const p = msg.id !== undefined ? pending.get(msg.id!) : undefined;
      if (!p) break;
      pending.delete(msg.id!);
      if (msg.ok) p.resolve(msg.value ?? '');
      else p.reject(new Error(msg.error ?? 'rtcl 调用失败'));
      break;
    }
    default:
      break;
  }
}

export async function init(): Promise<void> {
  if (ready) return;
  if (initPromise) return initPromise;
  initPromise = (async () => {
    worker = new Worker(new URL('./worker.ts', import.meta.url), { type: 'module', name: 'rtcl-mini' });
    worker.onmessage = (e) => handle(e.data);
    worker.onerror = (e) => {
      ready = false;
      initWaiter?.reject(new Error(e.message || 'rtcl worker 异常'));
    };
    await new Promise<void>((resolve, reject) => {
      initWaiter = { resolve, reject };
      initTimer = setTimeout(() => {
        initWaiter?.reject(new Error('rtcl worker 初始化超时（30s）'));
      }, 30000);
      worker!.postMessage({ kind: 'init' });
    });
    ready = true;
  })().catch((e) => {
    initPromise = null;
    worker?.terminate();
    worker = null;
    throw e;
  });
  return initPromise;
}

function call(op: 'exec' | 'design_load', script: string): Promise<string> {
  if (!worker || !ready) return Promise.reject(new Error('rtcl 尚未就绪'));
  const id = nextId++;
  return new Promise<string>((resolve, reject) => {
    pending.set(id, { resolve, reject });
    worker!.postMessage({ kind: 'call', id, op, script });
  });
}

export async function execTcl(script: string): Promise<string> {
  return call('exec', script);
}

export async function loadDesign(script: string): Promise<string> {
  return call('design_load', script);
}

export function isReady(): boolean {
  return ready;
}
`;

  files['src/mini/quote.ts'] = `/** Tcl 双引号词转义（无损四替换）。 */
export function quoteWord(s: string): string {
  const v = String(s);
  if (v !== '' && /^[A-Za-z0-9_.:/%+-]+$/.test(v)) return v;
  return '"' + v.replace(/\\\\/g, '\\\\\\\\').replace(/"/g, '\\\\"').replace(/\\$/g, '\\\\$').replace(/\\[/g, '\\\\[') + '"';
}
`;

  files['README.md'] = `# rtcl 自举设计器（迷你）

由 rtcl 设计器导出的**可编辑自举包**：内嵌真实 rtcl 解释器 worker +
ui-runtime 画布，设计稿经命令通道活渲染。

\`\`\`bash
npm install
npm run dev
\`\`\`

- \`src/source.ts\`：设计稿源码（rtcl Tcl）
- \`src/mini/\`：解释器 worker / 桥 / 画布 / 属性监视器 / 源码编辑器
- 交互：画布点选组件 → 右侧监视器改属性（实时 \`ui::configure\`）；
  左侧源码编辑 → 应用（Ctrl+Enter）重投影；工具栏 undo/redo 为
  源码快照回滚；「载入初始」恢复导出时源码。
- \`src/mini/wasm/rtcl_wasm_bg.wasm\` 由导出时打包（自举必需）。
`;

  return files;
}
