// store/designer-store.ts —— Model → React 投影（CQRS 读侧桥）
//
// 权威状态在 core/model.ts（写侧由 CommandBus 独占）；本文件是
// useSyncExternalStore 适配层 + 命令分发入口。视图只读 state + dispatch。

import { useSyncExternalStore } from 'react';
import { catalogJson, designLoad, exec as execTcl, initBridge, pushHostState, registerHostHandler, registerHostQuery, restartBridge } from '@/core/bridge';
import { CommandBus, type Projection } from '@/core/commands';
import { Model } from '@/core/model';
import { exportReactFiles, exportReactZip, type ExportOpts } from '@/core/export-react';
import { buildAgentPrompt } from '@/core/prompt';
import { parentPath } from '@/core/ir-parse';
import {
  DEFAULT_CHROME,
  MIN_FRAME,
  MIN_TOOL_H,
  MIN_TOOL_W,
  TOOL_ICON,
  clampZoom,
  contentBounds,
  defaultChrome,
  defaultWorld,
  normalizeFrame,
  parseBundle,
  pruneFrames,
  reconcileFrames,
  serializeBundle,
  zoomAt,
  type Bundle,
  type Camera,
  type ChromeState,
  type SurfaceFrame,
  type ToolKey,
  type ToolWindowState,
  type WorldLayout,
  type WorldState,
} from '@/core/world';
import { quoteWord } from '@/core/model';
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

/** 本地存档：bundle.json（脚本 + world 画板 + chrome 布局）单文件。 */
const BUNDLE_KEY = 'rtcl.designer.bundle.v1';
/** 旧版只存裸脚本的键（一次性迁移）。 */
const LEGACY_SCRIPT_KEY = 'rtcl.designer.script.v1';
/** 重置为演示后整页重载的标记（重载后提示一次）。 */
const RESET_FLAG_KEY = 'rtcl.designer.reset';
/** wasm 异常后用新解释器重载并载入的脚本（模板/代码恢复）。 */
const PENDING_SCRIPT_KEY = 'rtcl.designer.pending';

function readSavedBundleRaw(): string | null {
  try {
    const raw = localStorage.getItem(BUNDLE_KEY);
    if (raw) return raw;
    const legacy = localStorage.getItem(LEGACY_SCRIPT_KEY);
    // parseBundle 接受裸脚本字符串（JSON 编码后）
    return legacy ? JSON.stringify(legacy) : null;
  } catch {
    return null;
  }
}

function writeSavedBundle(b: Bundle) {
  try {
    localStorage.setItem(BUNDLE_KEY, serializeBundle(b));
  } catch {
    /* 隐私模式/配额满：忽略 */
  }
}

function clearSavedBundle() {
  try {
    localStorage.removeItem(BUNDLE_KEY);
    localStorage.removeItem(LEGACY_SCRIPT_KEY);
  } catch {
    /* ignore */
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
  /** bundle：无限画布状态（相机/画框/网格） */
  world: WorldState;
  /** bundle：壳层面板布局 */
  chrome: ChromeState;
  /** 项目名（bundle.meta.name） */
  projectName: string;
  /** 画布视口尺寸（屏幕 px；minimap/键盘平移用，不持久化） */
  viewport: { w: number; h: number };
}

const model = new Model();
let bus: CommandBus | null = null;

// bundle 内存态（world/chrome 由视图动作更新，随命令变更一起落盘）
let world: WorldState = defaultWorld();
let chrome: ChromeState = {
  left: { ...DEFAULT_CHROME.left },
  minimap: { ...DEFAULT_CHROME.minimap },
  inspector: { ...DEFAULT_CHROME.inspector },
  bottom: { ...DEFAULT_CHROME.bottom },
  opacity: DEFAULT_CHROME.opacity,
};
let projectName = '未命名';
let viewport = { w: 0, h: 0 };
/** 本次 boot 是否恢复了存档（决定画布是否自动 zoom-to-fit） */
let restoredFromBundle = false;

export function hasSavedBundle(): boolean {
  return restoredFromBundle;
}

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
  world,
  chrome,
  projectName,
  viewport,
};

const listeners = new Set<() => void>();

function bump(patch: Partial<DesignerState> = {}) {
  state = {
    ...state,
    ...patch,
    version: state.version + 1,
    ir: model.view(),
    selected: model.selected,
    world,
    chrome,
    projectName,
    viewport,
  };
  listeners.forEach((l) => l());
}

/** 顶层 surface 路径（画框只跟顶层 surface 走）。 */
function surfacePaths(): string[] {
  return model.widgets
    .filter((w) => w.kind === 'Surface' && parentPath(w.path) === '')
    .map((w) => w.path);
}

/** 画框对账：为新增 surface 补默认画框（保留旧画框，undo 位置不丢）。 */
/** 脚本 -width/-height（px）优先于画框尺寸。 */
function pxProp(v: string | undefined): number | null {
  if (!v) return null;
  const m = /^(\d+(?:\.\d+)?)(?:px)?$/.exec(String(v).trim());
  return m ? Number(m[1]) : null;
}

function withExplicitSizes(frames: Record<string, SurfaceFrame>): Record<string, SurfaceFrame> {
  let changed = false;
  const out = { ...frames };
  for (const [path, f] of Object.entries(out)) {
    const w = model.byPath.get(path);
    if (!w) continue;
    const px = pxProp(w.props.x);
    const py = pxProp(w.props.y);
    const pw = pxProp(w.props.width);
    const ph = pxProp(w.props.height);
    const ic = w.props.iconified === '1' || w.props.iconified === 'true';
    if (px !== null && Math.round(px) !== f.x) {
      out[path] = { ...out[path], x: Math.round(px) };
      changed = true;
    }
    if (py !== null && Math.round(py) !== f.y) {
      out[path] = { ...out[path], y: Math.round(py) };
      changed = true;
    }
    if (pw !== null && Math.round(pw) !== f.w) {
      out[path] = { ...out[path], w: Math.max(MIN_FRAME, Math.round(pw)) };
      changed = true;
    }
    if (ph !== null && Math.round(ph) !== f.h) {
      out[path] = { ...out[path], h: Math.max(MIN_FRAME, Math.round(ph)) };
      changed = true;
    }
    if (ic !== f.collapsed) {
      out[path] = { ...out[path], collapsed: ic };
      changed = true;
    }
  }
  return changed ? out : frames;
}

/** 脚本 -z 选项 → 画框堆叠值（遵从 HTML z-index 语义：大者在上）。 */
function withZFromArgv(frames: Record<string, SurfaceFrame>): Record<string, SurfaceFrame> {
  let changed = false;
  const out = { ...frames };
  for (const [path, f] of Object.entries(out)) {
    const w = model.byPath.get(path);
    if (!w) continue;
    const zv = Number(w.props.z);
    if (Number.isFinite(zv) && zv !== f.z) {
      out[path] = { ...out[path], z: zv };
      changed = true;
    }
  }
  return changed ? out : frames;
}

function syncWorld() {
  // 先收敛到当前根 surface：删除的 surface/历史脚本不得留下 stale 画框
  //（否则 fitContent 会把这些画框算进包围盒，相机越缩越小）。
  const paths = surfacePaths();
  const surfaces = withZFromArgv(
    withExplicitSizes(
      reconcileFrames(paths, pruneFrames(paths, world.surfaces), world.grid, world.activeWorkspace),
    ),
  );
  if (surfaces !== world.surfaces) world = { ...world, surfaces };
}

let persistTimer: ReturnType<typeof setTimeout> | null = null;
/** 重置为演示时抑制卸载持久化（否则 beforeunload 会把旧布局写回）。 */
let suppressPersist = false;

function currentBundle(): Bundle {
  const script = model.records.length ? model.serialize() : state.script;
  return {
    version: 1,
    meta: { name: projectName, updatedAt: new Date().toISOString() },
    script,
    world,
    chrome,
  };
}

function schedulePersist() {
  if (persistTimer) clearTimeout(persistTimer);
  persistTimer = setTimeout(() => {
    persistTimer = null;
    writeSavedBundle(currentBundle());
  }, 300);
}

function persistNow() {
  if (suppressPersist) return;
  if (persistTimer) {
    clearTimeout(persistTimer);
    persistTimer = null;
  }
  writeSavedBundle(currentBundle());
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

/** 命令分发（UI 唯一写入口；worker 化后为异步）。
 *  串行队列：命令内部多次 exec/loadIR 之间不能被其它命令插队
 *  （reset→load 序列尤其致命）。 */
let dispatchChain: Promise<unknown> = Promise.resolve();

export function dispatch(name: string, args: Record<string, unknown> = {}) {
  const run = dispatchChain.then(
    () => dispatchNow(name, args),
    () => dispatchNow(name, args),
  );
  dispatchChain = run.catch(() => undefined);
  return run;
}

async function dispatchNow(name: string, args: Record<string, unknown>) {
  if (!bus) return { ok: false, error: 'wasm 尚未就绪' };
  const r = await bus.dispatch(name, args);
  // state.script 跟随当前行表（Agent 读 state() 不应拿到初始 demo 串）
  if (r.ok && model.records.length) state = { ...state, script: model.serialize() };
  syncWorld();
  bump();
  if (r.ok) {
    schedulePersist();
    pushHostState(
      Object.entries(world.surfaces).map(([path, f]) => ({ path, ...f })),
      { ...viewport },
    );
    scheduleDesignSync();
  }
  return r;
}

/** Canvas 挂载后注入活体投影，并全量重放当前模型。 */
export function attachProjection(p: Projection): void {
  projection = p;
  if (model.records.length) {
    // 挂载即全量重放：Tcl 重放脚本（dict/画布同步），行表已就绪
    void (async () => {
      await projection.reset();
      await projection.exec(model.serialize());
    })().catch((e) => console.error('[projection] replay', e));
  }
}

export function detachProjection(): void {
  projection = { reset() {}, exec() {} };
}

export function selectPath(path: string | null) {
  void dispatch('selection.set', { path });
  scheduleDesignSync();
}

export function setScript(script: string) {
  state = { ...state, script };
  listeners.forEach((l) => l());
}

// ── bundle/world 动作（视图态，随命令变更一起落盘）────────────────

export function setCamera(patch: Partial<Camera>) {
  const camera = {
    x: patch.x ?? world.camera.x,
    y: patch.y ?? world.camera.y,
    zoom: clampZoom(patch.zoom ?? world.camera.zoom),
  };
  world = {
    ...world,
    camera,
    // 相机写回当前工作区（切换工作区时恢复各自视角）
    workspaces: world.workspaces.map((w, i) =>
      i === world.activeWorkspace ? { ...w, camera: { ...camera } } : w,
    ),
  };
  bump();
  schedulePersist();
  scheduleDesignSync();
}

/** 导出/画布布局模式（auto/画布/流式）。 */
export function setWorldLayout(layout: WorldLayout) {
  world = { ...world, layout };
  bump();
  schedulePersist();
}

/** 画布背景色（世界层，存 bundle.world.bg）。 */
export function setWorldBg(color: string) {
  if (!/^#[0-9a-f]{6}$/i.test(color)) return;
  world = { ...world, bg: color };
  bump();
  schedulePersist();
}

/** 以视口中心缩放（Topbar 缩放条）。 */
export function zoomBy(factor: number) {
  const vp = viewport;
  if (!vp.w || !vp.h) return;
  const c = world.camera;
  setCamera(zoomAt(c, vp.w / 2, vp.h / 2, c.zoom * factor));
}

/** 回到 100%。 */
export function resetZoom() {
  const vp = viewport;
  if (!vp.w || !vp.h) return;
  const c = world.camera;
  setCamera(zoomAt(c, vp.w / 2, vp.h / 2, 1));
}

/** 适配当前工作区内容。 */
export function fitContent() {
  const vp = viewport;
  if (!vp.w || !vp.h) return;
  const frames = Object.fromEntries(
    Object.entries(world.surfaces).filter(([, f]) => (f.ws ?? 0) === world.activeWorkspace),
  );
  const b = contentBounds(frames);
  if (!b) return;
  const z = clampZoom(Math.min((vp.w - 96) / Math.max(b.w, 1), (vp.h - 96) / Math.max(b.h, 1)));
  setCamera({ zoom: z, x: vp.w / 2 - (b.x + b.w / 2) * z, y: vp.h / 2 - (b.y + b.h / 2) * z });
}

/** 新设计默认视角：100% 缩放并把内容居中（不缩放适配）。 */
export function focusContentAt100() {
  const vp = viewport;
  if (!vp.w || !vp.h) return;
  const frames = Object.fromEntries(
    Object.entries(world.surfaces).filter(([, f]) => (f.ws ?? 0) === world.activeWorkspace),
  );
  const b = contentBounds(frames);
  if (!b) return;
  setCamera({ zoom: 1, x: vp.w / 2 - (b.x + b.w / 2), y: vp.h / 2 - (b.y + b.h / 2) });
}

/** CDE 虚拟工作区切换（各自独立相机）。 */
export function setActiveWorkspace(id: number) {
  const n = Math.min(world.workspaces.length - 1, Math.max(0, Math.round(id)));
  if (n === world.activeWorkspace) return;
  const workspaces = world.workspaces.map((w, i) =>
    i === world.activeWorkspace ? { ...w, camera: { ...world.camera } } : w,
  );
  world = { ...world, workspaces, activeWorkspace: n, camera: { ...workspaces[n].camera } };
  // 选中项不在当前工作区 → 清选
  const top = state.selected?.match(/^\.[^.]+/)?.[0];
  if (top) {
    const f = world.surfaces[top];
    if (f && (f.ws ?? 0) !== n) model.select(null);
  }
  bump();
  schedulePersist();
}

/** surface 归属工作区（CDE 窗口移到虚拟桌面）。 */
export function setSurfaceWorkspace(path: string, ws: number) {
  setFrame(path, { ws });
  const top = path.match(/^\.[^.]+/)?.[0] ?? path;
  if ((world.surfaces[top]?.ws ?? 0) !== world.activeWorkspace) {
    if (state.selected?.startsWith(top)) model.select(null);
    bump();
  }
}

/** CDE 窗口最小化/恢复（surface ↔ 64×64 桌面图标）。 */
export function setSurfaceCollapsed(path: string, collapsed: boolean) {
  setFrame(path, { collapsed });
}

/** 工作区重命名（CDE 桌面标签）。 */
export function renameWorkspace(id: number, name: string) {
  const n = name.trim();
  if (!n) return;
  world = {
    ...world,
    workspaces: world.workspaces.map((ws) => (ws.id === id ? { ...ws, name: n } : ws)),
  };
  bump();
  schedulePersist();
}

/** 聚焦窗口：相机缩放到该 surface（CDE window menu「Maximize」的视图侧）。 */
export function focusSurface(path: string) {
  const top = path.match(/^\.[^.]+/)?.[0];
  if (!top) return;
  const f = world.surfaces[top];
  if (!f) return;
  const ws = f.ws ?? 0;
  if (ws !== world.activeWorkspace) setActiveWorkspace(ws);
  const vp = viewport;
  if (!vp.w || !vp.h) return;
  const z = clampZoom(Math.min((vp.w - 96) / Math.max(f.w, 1), (vp.h - 96) / Math.max(f.h, 1)));
  setCamera({
    zoom: z,
    x: vp.w / 2 - (f.x + f.w / 2) * z,
    y: vp.h / 2 - (f.y + f.h / 2) * z,
  });
}

/** 删除任意组件/surface（窗口菜单「关闭」）。 */
export async function deletePath(path: string) {
  const r = await dispatch('widget.delete', { path });
  flash(r.ok ? `已关闭 ${path}` : `关闭失败：${r.error}`);
}

/** CDE 桌面图标自动排列：当前工作区最小化窗口按网格排到可视区左上。 */
export function arrangeSurfaceIcons() {
  const active = world.activeWorkspace;
  const collapsed = Object.entries(world.surfaces).filter(
    ([, f]) => (f.ws ?? 0) === active && f.collapsed,
  );
  if (!collapsed.length) {
    flash('当前工作区没有最小化窗口');
    return;
  }
  const leftTool = chrome.left;
  const left = leftTool.collapsed ? leftTool.iconX + TOOL_ICON : leftTool.x + leftTool.w;
  const origin = {
    x: (left + 24 - world.camera.x) / world.camera.zoom,
    y: (48 + 24 - world.camera.y) / world.camera.zoom,
  };
  // 图标是屏幕恒定 96px：网格步长按当前缩放换算，保证 120px 屏幕间距
  const cell = 120 / world.camera.zoom;
  const cols = Math.max(1, Math.floor((viewport.w - left - 48) / 120));
  const surfaces = { ...world.surfaces };
  collapsed.forEach(([p, f], i) => {
    surfaces[p] = normalizeFrame(
      {
        ...f,
        x: origin.x + (i % cols) * cell,
        y: origin.y + Math.floor(i / cols) * cell,
      },
      world.grid,
    );
  });
  world = { ...world, surfaces };
  bump();
  schedulePersist();
  flash(`已排列 ${collapsed.length} 个窗口图标`);
}

export function setFrame(path: string, patch: Partial<SurfaceFrame>) {
  const cur = world.surfaces[path] ?? { x: 0, y: 0, w: 480, h: 480 };
  world = {
    ...world,
    surfaces: { ...world.surfaces, [path]: normalizeFrame({ ...cur, ...patch }, world.grid) },
  };
  bump();
  schedulePersist();
}

export function setFrames(next: Record<string, SurfaceFrame>) {
  world = { ...world, surfaces: next };
  bump();
  schedulePersist();
}

const clampNum = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** 工具窗口几何（拖动/缩放）：clamp 保证至少 64px 可见。 */
export function setToolRect(
  tool: ToolKey,
  patch: Partial<Pick<ToolWindowState, 'x' | 'y' | 'w' | 'h'>>,
) {
  const t = chrome[tool] as ToolWindowState;
  const vw = viewport.w || 1280;
  const vh = viewport.h || 720;
  let w = clampNum(Math.round(patch.w ?? t.w), MIN_TOOL_W, 1600);
  let h = clampNum(Math.round(patch.h ?? t.h), MIN_TOOL_H, 1200);
  const x = clampNum(Math.round(patch.x ?? t.x), -(w - TOOL_ICON), vw - TOOL_ICON);
  const y = clampNum(Math.round(patch.y ?? t.y), 48, vh - 32);
  // 窗口不超出视口右下（拖到边缘时收缩）
  w = Math.min(w, Math.max(MIN_TOOL_W, vw - Math.max(0, x) - 8));
  h = Math.min(h, Math.max(MIN_TOOL_H, vh - Math.max(48, y) - 8));
  chrome = { ...chrome, [tool]: { ...t, x, y, w, h } } as ChromeState;
  bump();
  schedulePersist();
}

/** 工具折叠/展开：折叠图标落在窗口左上，展开回到图标位置。 */
export function setToolCollapsed(tool: ToolKey, collapsed: boolean) {
  const t = chrome[tool] as ToolWindowState;
  const vw = viewport.w || 1280;
  const vh = viewport.h || 720;
  const next: ToolWindowState = collapsed
    ? { ...t, collapsed: true, iconX: clampNum(t.x, 0, vw - TOOL_ICON), iconY: clampNum(t.y, 48, vh - TOOL_ICON) }
    : {
        ...t,
        collapsed: false,
        x: clampNum(t.iconX, -(t.w - TOOL_ICON), vw - TOOL_ICON),
        y: clampNum(t.iconY, 48, vh - 32),
      };
  chrome = { ...chrome, [tool]: next } as ChromeState;
  bump();
  schedulePersist();
}

/** 拖动折叠图标（CDE 桌面图标自由摆放）。 */
export function moveToolIcon(tool: ToolKey, x: number, y: number) {
  const t = chrome[tool] as ToolWindowState;
  const vw = viewport.w || 1280;
  const vh = viewport.h || 720;
  chrome = {
    ...chrome,
    [tool]: {
      ...t,
      iconX: clampNum(Math.round(x), 0, vw - TOOL_ICON),
      iconY: clampNum(Math.round(y), 48, vh - TOOL_ICON),
    },
  } as ChromeState;
  bump();
  schedulePersist();
}

/** 点击工具窗口置顶（CDE 窗口 raise）。 */
export function raiseTool(tool: ToolKey) {
  const keys: ToolKey[] = ['left', 'minimap', 'inspector', 'bottom'];
  const max = Math.max(...keys.map((k) => chrome[k].z));
  const t = chrome[tool] as ToolWindowState;
  if (t.z >= max) return;
  chrome = { ...chrome, [tool]: { ...t, z: max + 1 } } as ChromeState;
  bump();
  schedulePersist();
}

export function toggleChromeCollapsed(which: 'left' | 'bottom') {
  toggleToolCollapsed(which);
}

export function setChromeTab(which: 'left' | 'bottom', tab: string) {
  if (which === 'left') chrome = { ...chrome, left: { ...chrome.left, activeTab: tab } };
  else chrome = { ...chrome, bottom: { ...chrome.bottom, activeTab: tab } };
  bump();
  schedulePersist();
}

/** 工具面板背景不透明度（0.5–1）。 */
export function setChromeOpacity(v: number) {
  chrome = { ...chrome, opacity: Math.min(1, Math.max(0.5, v)) };
  bump();
  schedulePersist();
}

/** 工具折叠切换（鸟瞰图/属性监视器/左/底通用）。 */
export function toggleToolCollapsed(tool: ToolKey) {
  setToolCollapsed(tool, !chrome[tool].collapsed);
}

/** 重置工具布局到当前视口（CDE 默认排布）。 */
export function resetLayout(w?: number, h?: number) {
  const vw = w || viewport.w || 1280;
  const vh = h || viewport.h || 720;
  if (w && h) viewport = { w, h }; // 以调用时的真实页面尺寸为准
  chrome = defaultChrome(vw, vh);
  bump();
  schedulePersist();
}

/** 把工具窗口/图标收敛进视口（浏览器变小 / 恢复超大存档时调用）。 */
export function clampToolsToViewport(w = viewport.w || 1280, h = viewport.h || 720) {
  const keys: ToolKey[] = ['left', 'minimap', 'inspector', 'bottom'];
  let changed = false;
  const next = { ...chrome };
  for (const k of keys) {
    const t = chrome[k] as ToolWindowState;
    const nx = clampNum(t.x, -(t.w - TOOL_ICON), Math.max(0, w - TOOL_ICON));
    const ny = clampNum(t.y, 48, Math.max(48, h - 32));
    const nw = Math.min(t.w, Math.max(MIN_TOOL_W, w - Math.max(0, nx) - 8));
    const nh = Math.min(t.h, Math.max(MIN_TOOL_H, h - Math.max(48, ny) - 8));
    const nix = clampNum(t.iconX, 0, Math.max(0, w - TOOL_ICON));
    const niy = clampNum(t.iconY, 48, Math.max(48, h - TOOL_ICON));
    if (nw !== t.w || nh !== t.h || nx !== t.x || ny !== t.y || nix !== t.iconX || niy !== t.iconY) {
      (next as Record<string, unknown>)[k] = { ...t, w: nw, h: nh, x: nx, y: ny, iconX: nix, iconY: niy };
      changed = true;
    }
  }
  if (changed) chrome = next as ChromeState;
  bump();
}

/** 画布视口尺寸（minimap 视图框 / 键盘平移 / 工具窗口收敛；不持久化）。 */
export function setViewport(w: number, h: number) {
  if (viewport.w === w && viewport.h === h) return;
  viewport = { w, h };
  clampToolsToViewport(w, h);
  pushHostState(
    Object.entries(world.surfaces).map(([path, f]) => ({ path, ...f })),
    { ...viewport },
  );
}

export function setProjectName(name: string) {
  projectName = name;
  bump();
  schedulePersist();
}

/** 当前 bundle（Agent/调试面）。 */
export function getBundle(): Bundle {
  return currentBundle();
}

/** 载入 bundle.json（脚本 + 画板 + 布局）。 */
export async function loadBundleJson(raw: string): Promise<{ ok: boolean; error?: string }> {
  const b = parseBundle(raw);
  world = b.world;
  chrome = b.chrome;
  projectName = b.meta.name;
  const script = b.script.trim() ? b.script : DEMO_SCRIPT;
  const r = await dispatch('project.load', { script });
  if (!r.ok) return { ok: false, error: r.error };
  syncWorld();
  clampToolsToViewport();
  bump();
  persistNow();
  return { ok: true };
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
export async function insertAt(parent: string) {
  const kind = state.insertKind;
  if (!kind) return;
  cancelInsert();
  const r = await dispatch('widget.create', { parent, kind });
  flash(r.ok ? `已插入 ${r.result}` : `插入失败：${r.error}`);
}

export async function createSurface(width?: string, height?: string) {
  const r = await dispatch('surface.create', width || height ? { width, height } : {});
  if (r.ok) {
    flash(`已新建窗体 ${r.result}`);
    return;
  }
  if (isWasmTrap(r.error) && (await recoverFromWasmTrap())) {
    flash('解释器异常，已重建 worker 恢复（请重试）');
    return;
  }
  flash(`失败：${r.error}`);
}

/** 容器对齐（主轴 justify / 交叉轴 items）。 */
export async function alignContainer(opts: { justify?: string; items?: string }) {
  const p = state.selected;
  if (!p) return;
  const r = await dispatch('layout.align', { path: p, ...opts });
  if (!r.ok) flash(`对齐失败：${r.error}`);
}

export async function editProp(path: string, opt: string, value: string) {
  const r = await dispatch('widget.setProp', { path, opt, value });
  if (!r.ok) flash(`修改失败：${r.error}`);
}

export async function deleteSelected() {
  const p = state.selected;
  if (!p) return;
  const r = await dispatch('widget.delete', { path: p });
  flash(r.ok ? `已删除 ${p}` : `删除失败：${r.error}`);
}

export async function moveSelected(dir: 'up' | 'down') {
  const p = state.selected;
  if (!p) return;
  const r = await dispatch('widget.move', { path: p, dir });
  if (!r.ok) flash(`重排失败：${r.error}`);
}

export async function treeDrop(path: string, parent: string, before: string | null) {
  const r = await dispatch('widget.reparent', { path, parent, before });
  if (r.ok) flash(`已移动 → ${(r.result as { path: string })?.path ?? path}`);
  else flash(`移动失败：${r.error}`);
}

export async function addWire(path: string, event: string, handler: string) {
  const r = await dispatch('wire.add', { path, event, handler });
  flash(r.ok ? `已加边 ${path} · ${event} → ${handler}` : `加边失败：${r.error}`);
}

export function undo(): void { void dispatch('history.undo'); }
export function redo(): void { void dispatch('history.redo'); }

let wasmBinaryCache: Uint8Array | null = null;

/** 自举导出所需 wasm 二进制（boot 时预热缓存；失败返回 null 走静态导出）。 */
async function wasmBinaryBytes(): Promise<Uint8Array | null> {
  if (wasmBinaryCache) return wasmBinaryCache;
  try {
    const resp = await fetch('/pkg/rtcl_wasm_bg.wasm');
    if (!resp.ok) return null;
    wasmBinaryCache = new Uint8Array(await resp.arrayBuffer());
  } catch {
    return null;
  }
  return wasmBinaryCache;
}

function isSelfhostDesign(): boolean {
  return model.widgets.some((w) => w.props.command === '@undo');
}

/** 下载 React+Tailwind 项目 zip（R5；自举稿导出迷你设计器包）。 */
export async function downloadReactProject(): Promise<void> {
  const opts: ExportOpts = {};
  if (isSelfhostDesign()) opts.wasmBinary = (await wasmBinaryBytes()) ?? undefined;
  const bytes = exportReactZip(model, world, opts);
  const blob = new Blob([bytes as BlobPart], { type: 'application/zip' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'rtcl-ui-react.zip';
  a.click();
  URL.revokeObjectURL(a.href);
  flash(`已导出 React 项目（${(bytes.length / 1024).toFixed(1)} KiB）`);
}

/** 导出文件清单（自举稿自动带 mini 包；wasm 二进制需缓存/可 fetch）。 */
export async function exportReactProjectAsync(): Promise<Record<string, string>> {
  const opts: ExportOpts = {};
  if (isSelfhostDesign()) opts.wasmBinary = (await wasmBinaryBytes()) ?? undefined;
  return exportReactFiles(model, world, opts);
}

/** 导出文件清单（Agent 用：直接取文件内容；自举稿时若二进制未就绪则缺 wasm）。 */
export function exportReactProject(): Record<string, string> {
  return exportReactFiles(model, world, { selfhost: isSelfhostDesign(), wasmBinary: wasmBinaryCache ?? undefined });
}

export async function exportProject(): Promise<string> {
  const r = await dispatch('project.serialize');
  return r.ok ? String(r.result ?? '') : '';
}

/** 载入脚本（命令通道；worker 化后为异步）。 */
export async function loadScript(script: string, opts: { freshBoard?: boolean } = {}) {
  let r = await dispatch('project.load', { script });
  if (!r.ok && isWasmTrap(r.error) && (await recoverFromWasmTrap())) {
    r = await dispatch('project.load', { script });
  }
  if (r.ok && opts.freshBoard) {
    // 新项目/模板：丢弃旧画框（含已删除 surface 的 stale 画框），
    // 新 surface 重新排布并适配视口
    // 从空重建后再套用脚本携带的 -x/-y/-width/-height/-z（保持脚本真相）
    world = {
      ...world,
      surfaces: withZFromArgv(
        withExplicitSizes(
          reconcileFrames(surfacePaths(), {}, world.grid, world.activeWorkspace),
        ),
      ),
    };
    bump();
    focusContentAt100();
    schedulePersist();
  }
  return r;
}

/** 置顶/下移（写回脚本 -z，遵从 HTML：大者在上）。 */
export function raiseSurface(path: string) {
  const f = world.surfaces[path];
  if (!f) return;
  const zs = Object.entries(world.surfaces)
    .filter(([p, fr]) => (fr.ws ?? 0) === (f.ws ?? 0) && p !== path)
    .map(([, fr]) => fr.z ?? 0);
  void editProp(path, 'z', String((zs.length ? Math.max(...zs) : 0) + 1));
}

export function lowerSurface(path: string) {
  const f = world.surfaces[path];
  if (!f) return;
  const zs = Object.entries(world.surfaces)
    .filter(([p, fr]) => (fr.ws ?? 0) === (f.ws ?? 0) && p !== path)
    .map(([, fr]) => fr.z ?? 0);
  void editProp(path, 'z', String((zs.length ? Math.min(...zs, 0) : 0) - 1));
}

export function isWasmTrap(error: unknown): boolean {
  return /unreachable|recursive use|panicked/i.test(String(error));
}

const RECOVER_FLAG_KEY = 'rtcl.designer.recovered';

/** wasm 陷阱恢复：terminate + 重建 worker（fresh 解释器），重放当前项目。
 *  5s 内只自动恢复一次，防循环；失败时退回 pending + 整页 reload。 */
export async function recoverFromWasmTrap(script?: string): Promise<boolean> {
  try {
    const last = Number(sessionStorage.getItem(RECOVER_FLAG_KEY) || 0);
    if (Date.now() - last < 5000) return false;
    sessionStorage.setItem(RECOVER_FLAG_KEY, String(Date.now()));
  } catch {
    /* ignore */
  }
  const pendingScript = script ?? model.serialize();
  try {
    sessionStorage.setItem(PENDING_SCRIPT_KEY, pendingScript);
  } catch {
    /* ignore */
  }
  try {
    await restartBridge();
  } catch (e) {
    console.error('[recover] worker restart failed', e);
    queueReload(pendingScript);
    return false;
  }
  const r = await dispatch('project.load', { script: pendingScript });
  if (r.ok) {
    try {
      sessionStorage.removeItem(PENDING_SCRIPT_KEY);
    } catch {
      /* ignore */
    }
    flash('解释器已重建（worker），项目已恢复');
    return true;
  }
  queueReload(pendingScript);
  return false;
}

function queueReload(script: string): void {
  try {
    sessionStorage.setItem(PENDING_SCRIPT_KEY, script);
  } catch {
    /* ignore */
  }
  try {
    window.location.reload();
  } catch {
    /* ignore */
  }
}

/** wasm 异常恢复：优先原地重建 worker；失败再排队 + 整页重载。 */
export async function queueScriptAfterReload(script: string, opts: { freshBoard?: boolean } = {}) {
  try {
    await restartBridge();
    const r = await loadScript(script, opts);
    if (r.ok) {
      flash('解释器已重建（worker），脚本已恢复');
      return;
    }
  } catch (e) {
    console.error('[recover] worker restart failed', e);
  }
  queueReload(script);
}

/** 重置为演示脚本（清空 bundle 存档与画板/布局）。 */
export function resetToDemo() {
  // 先抑制卸载持久化，否则 beforeunload 会把旧布局/脚本写回
  suppressPersist = true;
  if (persistTimer) {
    clearTimeout(persistTimer);
    persistTimer = null;
  }
  clearSavedBundle();
  try {
    sessionStorage.setItem(RESET_FLAG_KEY, '1');
  } catch {
    /* ignore */
  }
  // 不再经过 wasm（避免已中毒/重入的解释器报 recursive use）：
  // 清空存档后整页重载，boot 会得到全新解释器 + 演示脚本。
  try {
    window.location.reload();
  } catch {
    /* 非浏览器环境 */
  }
  return { ok: true };
}

export async function boot(): Promise<void> {
  try {
    await initBridge();
    const catalog = await catalogJson();
    bus = new CommandBus(model, {
      reset: () => projection.reset(),
      exec: (tcl) => projection.exec(tcl),
    }, {
      flash: (m) => { state = { ...state, meta: m }; },
      // bump/落盘由 dispatch 统一负责（onChange 只做侧效占位）
      onChange: () => undefined,
      loadIR: (s) => designLoad(s),
    });
    // 恢复 bundle（脚本 + world 画板 + chrome 布局）；旧裸脚本自动迁移
    // 重置请求：即便旧标签的 beforeunload 写回了存档，也在 boot 再清一次
    let pending: string | null = null;
    try {
      if (sessionStorage.getItem(RESET_FLAG_KEY) === '1') clearSavedBundle();
      pending = sessionStorage.getItem(PENDING_SCRIPT_KEY);
      if (pending) sessionStorage.removeItem(PENDING_SCRIPT_KEY);
    } catch {
      /* ignore */
    }
    const raw = pending ? null : readSavedBundleRaw();
    const hasSaved = raw !== null;
    restoredFromBundle = hasSaved;
    const bundle = parseBundle(raw);
    world = pending ? defaultWorld() : bundle.world;
    // 无存档/重置/pending：chrome 交给 CanvasView 按真实视口初始化，避免
    // 被 1280×720 默认布局覆盖（boot 与 CanvasView 挂载存在竞态）
    if (hasSaved) chrome = bundle.chrome;
    projectName = pending ? '未命名' : bundle.meta.name;
    bump({ catalog, status: 'ready' });
    const first = pending ?? (bundle.script.trim() ? bundle.script : DEMO_SCRIPT);
    let r = await dispatch('project.load', { script: first });
    if (!r.ok && first !== DEMO_SCRIPT) {
      world = defaultWorld();
      projectName = '未命名';
      r = await dispatch('project.load', { script: DEMO_SCRIPT });
    }
    syncWorld();
    clampToolsToViewport();
    bump();
    persistNow();
    // 只在卸载时落盘：后台标签页的 visibilitychange 会用旧状态覆盖新存档
    window.addEventListener('beforeunload', persistNow);
    installHostHandlers();
    installDesignerApi();
    // 重置为演示触发的整页重载：重载后提示一次
    try {
      if (sessionStorage.getItem(RESET_FLAG_KEY)) {
        sessionStorage.removeItem(RESET_FLAG_KEY);
        flash('已重置为演示脚本（本地存档已清空）');
      }
    } catch {
      /* ignore */
    }
  } catch (e) {
    bump({ status: 'error', error: String((e as Error)?.message ?? e) });
  }
}

// ── R4：对外 API（AI Agent 面）──────────────────────────────────
// Agent 经浏览器自动化 / MCP 调用 window.designer.invoke(name, args)；
// catalog() 返回命令目录（分组 + JSON Schema），供生成 prompt/校验。
export interface DesignerApi {
  invoke(name: string, args?: Record<string, unknown>): Promise<{ ok: boolean; result?: unknown; error?: string }>;
  catalog(): ReturnType<CommandBus['catalog']>;
  state(): DesignerState;
  /** Tcl 面等价入口（designer.tcl 桥）：JSON 命令串 → dispatch */
  tcl(commandJson: string): Promise<{ ok: boolean; result?: unknown; error?: string }>;
  /** LLM prompt 片段（命令目录 + 组件词表） */
  prompt(): string;
  /** 命令目录 JSON（外部工具消费） */
  catalogJson(): string;
  /** R5：导出 React+Tailwind 项目文件清单 */
  exportReact(): Record<string, string>;
  /** Tcl 直执行（Agent 探查/脚本扩展用） */
  eval(tcl: string): Promise<string>;
  /** 当前 bundle.json（脚本 + world + chrome） */
  bundle(): Bundle;
  /** 载入 bundle.json（Agent/存档恢复） */
  loadBundle(raw: string): Promise<{ ok: boolean; error?: string }>;
  /** 重建解释器 worker（fresh wasm）并重放当前项目。 */
  restart(): Promise<{ ok: boolean; error?: string }>;
}

// ── 设计态同步：把 designer 实时状态写入模型区，组合稿的
// Tree/Kv/Text（-path 活绑定）随之变成“活面板”──
let designSyncTimer: ReturnType<typeof setTimeout> | null = null;

function scheduleDesignSync(): void {
  if (designSyncTimer) clearTimeout(designSyncTimer);
  designSyncTimer = setTimeout(() => {
    designSyncTimer = null;
    void syncDesignState();
  }, 120);
}

function syncDesignState(): void {
  const ir = state.ir;
  if (!ir || !projection) return;
  // 整树一次性写入（嵌套 dict）：逐路径写会因父节点先被设成标量而
  // 触发 "missing value to go with key"。
  type Node = Record<string, unknown>;
  const root: Node = {};
  const insert = (path: string, kind: string) => {
    const segs = path.split('.').filter(Boolean);
    let cur: Node = root;
    for (const seg of segs) {
      const next = cur[seg];
      if (typeof next !== 'object' || next === null) cur[seg] = {};
      cur = cur[seg] as Node;
    }
    cur.kind = kind;
  };
  for (const w of ir.widgets) insert(w.path, w.kind);
  const sel = state.selected ? ir.byPath.get(state.selected) : null;
  const surfaces = ir.widgets.filter((w) => w.kind === 'Surface').length;
  const meta = `${ir.records.length} 条记录 · ${ir.widgets.length} 组件 · ${surfaces} 窗体`;
  const zoomPct = `${Math.round(world.camera.zoom * 100)}%`;
  // 监视器视图：整对象一次 set（Kv sub===bindPath 全量重绘，避免按键增量合并的坑）
  const inspView: Record<string, unknown> = sel
    ? { kind: sel.kind, path: sel.path, ...sel.props }
    : { kind: '（未选中）' };
  const lines: string[] = [
    `ui::model set /tree ${quoteWord(JSON.stringify(root))}`,
    `ui::model set /meta/text ${quoteWord(meta)}`,
    `ui::model set /meta/status ${quoteWord(state.status)}`,
    `ui::model set /meta/project ${quoteWord(projectName)}`,
    `ui::model set /meta/zoom ${quoteWord(zoomPct)}`,
    `ui::model set /map/frames ${surfaces}`,
    `ui::model set /map/zoom ${quoteWord(zoomPct)}`,
    `ui::model set /inspView ${quoteWord(JSON.stringify(inspView))}`,
  ];
  void execTcl(lines.join('\n')).catch((e) => console.error('[design-sync]', e));
}

// ── host 注册表：-command @name 直接复用 designer 真实 TS handler ──
function dispatchUiEvent(panel: string): void {
  window.dispatchEvent(new CustomEvent('rtcl:ui', { detail: { panel } }));
}

function installHostHandlers(): void {
  registerHostHandler('undo', () => undo());
  registerHostHandler('redo', () => redo());
  for (let i = 0; i < 4; i++) {
    const ws = i;
    registerHostHandler(`ws${i + 1}`, () => setActiveWorkspace(ws));
  }
  registerHostHandler('zoomout', () => zoomBy(1 / 1.2));
  registerHostHandler('zoomin', () => zoomBy(1.2));
  registerHostHandler('fit', () => fitContent());
  registerHostHandler('surface.new', () => void createSurface());
  registerHostHandler('design.mode', () => toggleDesignMode());
  registerHostHandler('agent', () => dispatchUiEvent('agent'));
  registerHostHandler('color', () => dispatchUiEvent('color'));
  registerHostHandler('menu', () => dispatchUiEvent('menu'));
  // 面板切换（壳层 tab 按钮 → 真实面板）
  const tabMap: Array<[string, 'left' | 'bottom', string]> = [
    ['panel.tree', 'left', 'tree'],
    ['panel.palette', 'left', 'palette'],
    ['panel.code', 'bottom', 'code'],
    ['panel.layout', 'bottom', 'layout'],
    ['panel.wire', 'bottom', 'wire'],
  ];
  for (const [name, which, id] of tabMap) {
    registerHostHandler(name, () => setChromeTab(which, id));
  }
  // 访问窗口/视口的能力：Tcl 侧 [windows] / [viewport]（JSON 串）
  registerHostQuery('windows', () =>
    Object.entries(world.surfaces).map(([path, f]) => ({ path, ...f })),
  );
  registerHostQuery('viewport', () => ({ ...viewport }));
  pushHostState(
    Object.entries(world.surfaces).map(([path, f]) => ({ path, ...f })),
    { ...viewport },
  );
}

export function installDesignerApi(): void {
  if (typeof window === 'undefined') return;
  const api: DesignerApi = {
    invoke: (name, args = {}) => dispatch(name, args),
    catalog: () => (bus ? bus.catalog() : []),
    state: () => state,
    tcl: async (commandJson) => {
      try {
        const { name, args } = JSON.parse(commandJson) as { name: string; args?: Record<string, unknown> };
        return await dispatch(name, args ?? {});
      } catch (e) {
        return { ok: false, error: `bad command json: ${String(e)}` };
      }
    },
    prompt: () => buildAgentPrompt(bus ? bus.catalog() : [], state.catalog),
    catalogJson: () => JSON.stringify(bus ? bus.catalog() : [], null, 2),
    exportReact: () => exportReactFiles(model, world),
    eval: (tcl) => execTcl(tcl),
    bundle: () => getBundle(),
    loadBundle: (raw) => loadBundleJson(raw),
    restart: async () => {
      const script = model.serialize();
      try {
        await restartBridge();
      } catch (e) {
        return { ok: false, error: String((e as Error)?.message ?? e) };
      }
      const r = await dispatch('project.load', { script });
      return { ok: r.ok, error: r.error };
    },
  };
  (window as unknown as { designer: DesignerApi }).designer = api;
}
