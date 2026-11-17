// store/designer-store.ts —— Model → React 投影（CQRS 读侧桥）
//
// 权威状态在 core/model.ts（写侧由 CommandBus 独占）；本文件是
// useSyncExternalStore 适配层 + 命令分发入口。视图只读 state + dispatch。

import { useSyncExternalStore } from 'react';
import { catalogJson, designLoad, exec as execTcl, initBridge } from '@/core/bridge';
import { CommandBus, type Projection } from '@/core/commands';
import { Model } from '@/core/model';
import { exportReactFiles, exportReactZip } from '@/core/export-react';
import { buildAgentPrompt } from '@/core/prompt';
import type { ModelView } from '@/core/model';
import type { Catalog } from '@/core/types';

export const DEMO_SCRIPT = `# 设计器（React 版）演示：运维看板（组件函数模型）
proc statCard {path label value} {
  ui::card $path -weight 1
  ui::text $path.label -text $label -variant caption
  ui::text $path.value -text $value -variant h2
}

proc dashboard {} {
  ui::surface .s -title 运维看板
  ui::row .s.head
  ui::text .s.head.title -text 集群概览 -variant h3 -weight 1
  ui::button .s.head.refresh -text "⟳ 刷新"
  ui::row .s.stats -gap 10
  statCard .s.stats.cpu CPU 62%
  statCard .s.stats.mem MEM 48%
  ui::row .s.body
  ui::kv .s.body.info -path /info -keys {cluster nodes version} -weight 1
  ui::table .s.body.pods -path /pods -columns {name status age} -weight 1
}

dashboard

ui::model set /info/cluster prod-east
ui::model set /info/nodes 12
ui::model set /info/version v1.4.2
ui::model set /pods/0 {{"name":"api-7f9","status":"Running","age":"3h"}}
ui::model set /pods/1 {{"name":"db-1x2","status":"Pending","age":"12m"}}
`;

/** 本地存档键：刷新后恢复用户脚本（设计器不是一次性 demo）。 */
const STORAGE_KEY = 'rtcl.designer.script.v1';

function readSavedScript(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

function writeSavedScript(script: string) {
  try {
    localStorage.setItem(STORAGE_KEY, script);
  } catch {
    /* 隐私模式/配额满：忽略 */
  }
}

export interface DesignerState {
  status: 'loading' | 'ready' | 'error';
  error?: string;
  /** 变更版本号（useSyncExternalStore 的变更信号） */
  version: number;
  script: string;
  ir: ModelView | null;
  catalog: Catalog | null;
  selected: string | null;
  meta: string;
  /** 设计模式（画布点击只选中，不触发组件事件） */
  designMode: boolean;
  /** 插入模式：待插入的 kind（null = 未激活） */
  insertKind: string | null;
}

const model = new Model();
let bus: CommandBus | null = null;

// 投影占位：Canvas 挂载前 op 丢弃（挂载后 rebuildCanvas 全量重放）
let projection: Projection = { reset() {}, exec() {} };

let state: DesignerState = {
  status: 'loading',
  version: 0,
  script: DEMO_SCRIPT,
  ir: null,
  catalog: null,
  selected: null,
  meta: '',
  designMode: true,
  insertKind: null,
};

const listeners = new Set<() => void>();

function bump(patch: Partial<DesignerState> = {}) {
  state = {
    ...state,
    ...patch,
    version: state.version + 1,
    ir: model.view(),
    selected: model.selected,
  };
  listeners.forEach((l) => l());
}

export function getState(): DesignerState {
  return state;
}

export function getModel(): Model {
  return model;
}

export function subscribe(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function useDesigner<T>(sel: (s: DesignerState) => T): T {
  return useSyncExternalStore(subscribe, () => sel(state));
}

/** 命令分发（UI 唯一写入口）。 */
export function dispatch(name: string, args: Record<string, unknown> = {}) {
  if (!bus) return { ok: false, error: 'wasm 尚未就绪' };
  const r = bus.dispatch(name, args);
  bump();
  return r;
}

/** Canvas 挂载后注入活体投影，并全量重放当前模型。 */
export function attachProjection(p: Projection): void {
  projection = p;
  if (model.records.length) {
    // 挂载即全量重放：Tcl 重放脚本（dict/画布同步），行表已就绪
    projection.reset();
    projection.exec(model.serialize());
  }
}

export function detachProjection(): void {
  projection = { reset() {}, exec() {} };
}

export function selectPath(path: string | null) {
  dispatch('selection.set', { path });
}

export function setScript(script: string) {
  state = { ...state, script };
  listeners.forEach((l) => l());
}

// ── R3 动作层（UI 调这里；内部一律 dispatch 命令） ────────────────

let flashTimer: ReturnType<typeof setTimeout> | null = null;
export function flash(msg: string) {
  state = { ...state, meta: msg };
  listeners.forEach((l) => l());
  if (flashTimer) clearTimeout(flashTimer);
  flashTimer = setTimeout(() => {
    state = { ...state, meta: '' };
    listeners.forEach((l) => l());
  }, 2500);
}

export function toggleDesignMode() {
  state = { ...state, designMode: !state.designMode };
  listeners.forEach((l) => l());
}

export function beginInsert(kind: string) {
  state = { ...state, insertKind: kind };
  listeners.forEach((l) => l());
  flash(`插入 ${kind}：点画布容器或对象树容器行（Esc 取消）`);
}

export function cancelInsert() {
  if (!state.insertKind) return;
  state = { ...state, insertKind: null };
  listeners.forEach((l) => l());
}

/** 插入落点：父容器路径（画布/树命中后调）。 */
export function insertAt(parent: string) {
  const kind = state.insertKind;
  if (!kind) return;
  cancelInsert();
  const r = dispatch('widget.create', { parent, kind });
  flash(r.ok ? `已插入 ${r.result}` : `插入失败：${r.error}`);
}

export function createSurface(width?: string, height?: string) {
  const r = dispatch('surface.create', width || height ? { width, height } : {});
  flash(r.ok ? `已新建窗体 ${r.result}` : `失败：${r.error}`);
}

/** 容器对齐（主轴 justify / 交叉轴 items）。 */
export function alignContainer(opts: { justify?: string; items?: string }) {
  const p = state.selected;
  if (!p) return;
  const r = dispatch('layout.align', { path: p, ...opts });
  if (!r.ok) flash(`对齐失败：${r.error}`);
}

export function editProp(path: string, opt: string, value: string) {
  const r = dispatch('widget.setProp', { path, opt, value });
  if (!r.ok) flash(`修改失败：${r.error}`);
}

export function deleteSelected() {
  const p = state.selected;
  if (!p) return;
  const r = dispatch('widget.delete', { path: p });
  flash(r.ok ? `已删除 ${p}` : `删除失败：${r.error}`);
}

export function moveSelected(dir: 'up' | 'down') {
  const p = state.selected;
  if (!p) return;
  const r = dispatch('widget.move', { path: p, dir });
  if (!r.ok) flash(`重排失败：${r.error}`);
}

export function treeDrop(path: string, parent: string, before: string | null) {
  const r = dispatch('widget.reparent', { path, parent, before });
  if (r.ok) flash(`已移动 → ${(r.result as { path: string })?.path ?? path}`);
  else flash(`移动失败：${r.error}`);
}

export function addWire(path: string, event: string, handler: string) {
  const r = dispatch('wire.add', { path, event, handler });
  flash(r.ok ? `已加边 ${path} · ${event} → ${handler}` : `加边失败：${r.error}`);
}

export function undo() { dispatch('history.undo'); }
export function redo() { dispatch('history.redo'); }

/** 下载 React+Tailwind 项目 zip（R5）。 */
export function downloadReactProject(): void {
  const bytes = exportReactZip(model);
  const blob = new Blob([bytes as BlobPart], { type: 'application/zip' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'rtcl-ui-react.zip';
  a.click();
  URL.revokeObjectURL(a.href);
  flash(`已导出 React 项目（${(bytes.length / 1024).toFixed(1)} KiB）`);
}

/** 导出文件清单（Agent 用：直接取文件内容）。 */
export function exportReactProject(): Record<string, string> {
  return exportReactFiles(model);
}

export function exportProject(): string {
  const r = dispatch('project.serialize');
  return r.ok ? String(r.result ?? '') : '';
}

/** 载入脚本（命令通道）。 */
export function loadScript(script: string) {
  return dispatch('project.load', { script });
}

/** 重置为演示脚本（清空本地存档）。 */
export function resetToDemo() {
  try {
    localStorage.removeItem(STORAGE_KEY);
  } catch {
    /* ignore */
  }
  return dispatch('project.load', { script: DEMO_SCRIPT });
}

export async function boot(): Promise<void> {
  try {
    await initBridge();
    const catalog = catalogJson();
    bus = new CommandBus(model, {
      reset: () => projection.reset(),
      exec: (tcl) => projection.exec(tcl),
    }, {
      flash: (m) => { state = { ...state, meta: m }; },
      onChange: () => {
        bump();
        // 每次成功变更后落本地存档（刷新/重开不丢工作）
        writeSavedScript(model.serialize());
      },
      loadIR: (s) => designLoad(s),
    });
    bump({ catalog, status: 'ready' });
    // 优先恢复本地存档；存档损坏/载入失败时回退演示脚本
    const saved = readSavedScript();
    const first = saved && saved.trim() ? saved : DEMO_SCRIPT;
    let r = dispatch('project.load', { script: first });
    if (!r.ok && first !== DEMO_SCRIPT) {
      r = dispatch('project.load', { script: DEMO_SCRIPT });
    }
    installDesignerApi();
  } catch (e) {
    bump({ status: 'error', error: String((e as Error)?.message ?? e) });
  }
}

// ── R4：对外 API（AI Agent 面）──────────────────────────────────
// Agent 经浏览器自动化 / MCP 调用 window.designer.invoke(name, args)；
// catalog() 返回命令目录（分组 + JSON Schema），供生成 prompt/校验。
export interface DesignerApi {
  invoke(name: string, args?: Record<string, unknown>): { ok: boolean; result?: unknown; error?: string };
  catalog(): ReturnType<CommandBus['catalog']>;
  state(): DesignerState;
  /** Tcl 面等价入口（designer.tcl 桥）：JSON 命令串 → dispatch */
  tcl(commandJson: string): { ok: boolean; result?: unknown; error?: string };
  /** LLM prompt 片段（命令目录 + 组件词表） */
  prompt(): string;
  /** 命令目录 JSON（外部工具消费） */
  catalogJson(): string;
  /** R5：导出 React+Tailwind 项目文件清单 */
  exportReact(): Record<string, string>;
  /** Tcl 直执行（Agent 探查/脚本扩展用） */
  eval(tcl: string): string;
}

export function installDesignerApi(): void {
  if (typeof window === 'undefined') return;
  const api: DesignerApi = {
    invoke: (name, args = {}) => dispatch(name, args),
    catalog: () => (bus ? bus.catalog() : []),
    state: () => state,
    tcl: (commandJson) => {
      try {
        const { name, args } = JSON.parse(commandJson) as { name: string; args?: Record<string, unknown> };
        return dispatch(name, args ?? {});
      } catch (e) {
        return { ok: false, error: `bad command json: ${String(e)}` };
      }
    },
    prompt: () => buildAgentPrompt(bus ? bus.catalog() : [], state.catalog),
    catalogJson: () => JSON.stringify(bus ? bus.catalog() : [], null, 2),
    exportReact: () => exportReactFiles(model),
    eval: (tcl) => execTcl(tcl),
  };
  (window as unknown as { designer: DesignerApi }).designer = api;
}
