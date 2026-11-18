// core/world.ts —— bundle.json（单文件项目存档）+ World 画布模型
//
// bundle = script（运行时真相）+ world（无限画布：相机/画框）+ chrome
// （壳层面板布局）。脚本描述"界面长什么样"，bundle 描述"画板怎么摆"；
// surface 是函数实例时位置按实例 path 存，绝不写进 Tcl（I1 零风险）。
//
// World 网格默认 8px（Alt 4px），surface 的 x/y/w/h 一律吸附；Chrome
// 网格 32px（16px 微调），两套网格独立。

export interface Camera {
  /** 世界原点在屏幕上的位置（px） */
  x: number;
  y: number;
  zoom: number;
}

export interface SurfaceFrame {
  /** 世界坐标（px，整数，grid 的整数倍） */
  x: number;
  y: number;
  w: number;
  h: number;
  /** 叠放次序（越大越上） */
  z?: number;
  /** 所属虚拟工作区（CDE workspace，默认 0） */
  ws?: number;
  /** CDE 窗口最小化：surface 收为桌面图标 */
  collapsed?: boolean;
}

/** 导出/画布布局模式：auto=单 surface 流式、多 surface 画布 */
export type WorldLayout = 'auto' | 'canvas' | 'flow';

/** CDE 虚拟工作区（每个有独立相机） */
export interface Workspace {
  id: number;
  name: string;
  camera: Camera;
}

export interface WorldState {
  /** World 网格步长（px）：默认 8，Alt 精调 4 */
  grid: number;
  /** 布局模式：auto 单窗体流式、多窗体画布 */
  layout: WorldLayout;
  /** 画布背景色（hex） */
  bg: string;
  /** 当前工作区相机（= workspaces[activeWorkspace].camera 的镜像） */
  camera: Camera;
  /** CDE 虚拟工作区（默认 4 个） */
  workspaces: Workspace[];
  activeWorkspace: number;
  surfaces: Record<string, SurfaceFrame>;
}

/** CDE 浮动工具窗口：屏幕坐标 + 尺寸；折叠时收为 64×64 图标 */
export interface ToolWindowState {
  x: number;
  y: number;
  w: number;
  h: number;
  collapsed: boolean;
  /** 折叠图标的屏幕位置（与窗口位置独立，可拖动） */
  iconX: number;
  iconY: number;
  /** 叠放次序（点击窗口置顶） */
  z: number;
}

export type ToolKey = 'left' | 'minimap' | 'inspector' | 'bottom';

export interface ChromeState {
  /** 结构/组件/脚本 tool */
  left: ToolWindowState & { activeTab: string };
  /** 鸟瞰图 tool（与属性监视器平级） */
  minimap: ToolWindowState;
  /** 属性监视器 tool */
  inspector: ToolWindowState;
  /** 代码/布局/连线 tool */
  bottom: ToolWindowState & { activeTab: string };
  /** 工具面板背景不透明度（0.5–1，CDE 式可调） */
  opacity: number;
}

export interface Bundle {
  version: 1;
  meta: { name: string; updatedAt: string };
  script: string;
  world: WorldState;
  chrome: ChromeState;
}

export const WORLD_GRID = 8;
export const WORLD_GRID_FINE = 4;
export const MIN_FRAME = 64; // 8 格
export const MIN_ZOOM = 0.1;
export const MAX_ZOOM = 4;
export const FRAME_GAP = 24;
/** CDE 默认 4 个虚拟工作区 */
export const WORKSPACE_COUNT = 4;
/** 工具窗口/图标最小尺寸 */
export const MIN_TOOL_W = 160;
export const MIN_TOOL_H = 96;
export const TOOL_ICON = 64;

/** 默认工具窗口布局（CDE：左工具、右上鸟瞰、右下监视器、底部代码） */
export function defaultChrome(vw = 1280, vh = 720): ChromeState {
  const rightW = 192;
  const rightX = Math.max(8, vw - rightW - 8);
  // 紧凑高度（<640）时收缩底栏/鸟瞰图，保证右侧两 tool 不重叠
  const compact = vh < 640;
  const bottomH = compact ? Math.max(96, Math.round(vh * 0.28)) : 224;
  const bottomY = Math.max(64, vh - bottomH - 8);
  const minimapH = compact ? Math.max(90, Math.round(vh * 0.22)) : 170;
  const inspectorY = 56 + minimapH + 8;
  // 左/右工具默认填满底工具上方的可用高度（按当前页面高度，不设固定上限）
  const leftH = Math.max(MIN_TOOL_H, bottomY - 56 - 8);
  const inspectorH = Math.max(MIN_TOOL_H, bottomY - inspectorY - 8);
  return {
    left: {
      x: 8, y: 56, w: 320, h: leftH,
      collapsed: false, iconX: 8, iconY: 56, z: 10,
      activeTab: 'tree',
    },
    minimap: {
      x: rightX, y: 56, w: rightW, h: minimapH,
      collapsed: false, iconX: rightX, iconY: 56, z: 11,
    },
    inspector: {
      x: rightX, y: inspectorY, w: rightW, h: inspectorH,
      collapsed: false, iconX: rightX, iconY: Math.min(inspectorY, 128), z: 12,
    },
    bottom: {
      x: 8, y: bottomY, w: Math.max(320, vw - 16), h: bottomH,
      collapsed: false, iconX: Math.round(vw / 2 - TOOL_ICON / 2), iconY: Math.max(56, vh - TOOL_ICON - 8), z: 13,
      activeTab: 'code',
    },
    opacity: 1,
  };
}

export const DEFAULT_CHROME: ChromeState = defaultChrome();

function defaultWorkspaces(): Workspace[] {
  return Array.from({ length: WORKSPACE_COUNT }, (_, i) => ({
    id: i,
    name: `工作区 ${i + 1}`,
    camera: { x: 40, y: 40, zoom: 1 },
  }));
}

export function defaultWorld(): WorldState {
  const workspaces = defaultWorkspaces();
  return {
    grid: WORLD_GRID,
    layout: 'auto' as WorldLayout,
    bg: '#494c47',
    camera: { ...workspaces[0].camera },
    workspaces,
    activeWorkspace: 0,
    surfaces: {},
  };
}

/** #rrggbb 亮度判断（点阵/网格/鸟瞰图配色）。 */
export function isLightColor(hex: string): boolean {
  const m = /^#([0-9a-f]{6})$/i.exec(hex);
  if (!m) return false;
  const n = parseInt(m[1], 16);
  const r = (n >> 16) & 255;
  const g = (n >> 8) & 255;
  const b = n & 255;
  return 0.299 * r + 0.587 * g + 0.114 * b > 150;
}

export function snap(v: number, grid = WORLD_GRID): number {
  const r = Math.round(v / grid) * grid;
  return r === 0 ? 0 : r; // 归一化 -0
}

export function clampZoom(z: number): number {
  if (!Number.isFinite(z)) return 1;
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, z));
}

/** 画框归一化：四边吸附网格，宽高不小于 8 格。 */
export function normalizeFrame(f: SurfaceFrame, grid = WORLD_GRID): SurfaceFrame {
  const g = grid > 0 ? grid : WORLD_GRID;
  const w = Math.max(MIN_FRAME, snap(f.w, g));
  const h = Math.max(MIN_FRAME, snap(f.h, g));
  return {
    x: snap(f.x, g),
    y: snap(f.y, g),
    w,
    h,
    ...(f.z !== undefined ? { z: Math.round(f.z) } : {}),
    ...(f.ws !== undefined ? { ws: Math.max(0, Math.round(f.ws)) } : {}),
    ...(f.collapsed ? { collapsed: true } : {}),
  };
}

/**
 * 画框对账：为新增 surface 分配默认位置（现有内容右侧、吸附网格），
 * 保留已有（含已删除 surface 的旧画框——undo 恢复时位置不丢）。
 */
export function reconcileFrames(
  surfacePaths: string[],
  frames: Record<string, SurfaceFrame>,
  grid = WORLD_GRID,
  defaultWs = 0,
): Record<string, SurfaceFrame> {
  const out: Record<string, SurfaceFrame> = {};
  for (const [p, f] of Object.entries(frames)) {
    if (!f || !Number.isFinite(f.x) || !Number.isFinite(f.y)) continue;
    out[p] = normalizeFrame(f, grid);
  }
  let cursor = 0;
  for (const f of Object.values(out)) {
    if ((f.ws ?? 0) === defaultWs) cursor = Math.max(cursor, f.x + f.w + FRAME_GAP);
  }
  for (const p of surfacePaths) {
    if (out[p]) continue;
    out[p] = normalizeFrame({ x: cursor, y: 0, w: 480, h: 480, ws: defaultWs }, grid);
    cursor += 480 + FRAME_GAP;
  }
  return out;
}

/** 只保留当前根 surface 的画框（删除的 surface 不留 stale 画框）。
 *  内容与输入完全一致时返回原对象（避免无谓 state 更新）。 */
export function pruneFrames(
  surfacePaths: string[],
  frames: Record<string, SurfaceFrame>,
): Record<string, SurfaceFrame> {
  const keys = Object.keys(frames);
  if (keys.length === surfacePaths.length && surfacePaths.every((p) => frames[p])) {
    return frames;
  }
  const out: Record<string, SurfaceFrame> = {};
  for (const p of surfacePaths) {
    const f = frames[p];
    if (f) out[p] = f;
  }
  return out;
}

/** 内容包围盒（zoom-to-fit / minimap 用）。 */
export function contentBounds(frames: Record<string, SurfaceFrame>): {
  x: number;
  y: number;
  w: number;
  h: number;
} | null {
  const list = Object.values(frames);
  if (!list.length) return null;
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const f of list) {
    x0 = Math.min(x0, f.x);
    y0 = Math.min(y0, f.y);
    x1 = Math.max(x1, f.x + f.w);
    y1 = Math.max(y1, f.y + f.h);
  }
  return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

/** 屏幕点 → 世界点。 */
export function screenToWorld(cam: Camera, sx: number, sy: number): { x: number; y: number } {
  return { x: (sx - cam.x) / cam.zoom, y: (sy - cam.y) / cam.zoom };
}

/** 世界点 → 屏幕点。 */
export function worldToScreen(cam: Camera, wx: number, wy: number): { x: number; y: number } {
  return { x: wx * cam.zoom + cam.x, y: wy * cam.zoom + cam.y };
}

/** 以屏幕锚点缩放（锚点下的世界坐标保持不动）。 */
export function zoomAt(cam: Camera, sx: number, sy: number, nextZoom: number): Camera {
  const z = clampZoom(nextZoom);
  const w = screenToWorld(cam, sx, sy);
  return { x: sx - w.x * z, y: sy - w.y * z, zoom: z };
}

const isNum = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const num = (v: unknown, d: number): number => (isNum(v) ? v : d);

function sanitizeFrames(raw: unknown, grid: number): Record<string, SurfaceFrame> {
  const out: Record<string, SurfaceFrame> = {};
  if (!raw || typeof raw !== 'object') return out;
  for (const [p, f] of Object.entries(raw as Record<string, unknown>)) {
    if (!p || !f || typeof f !== 'object') continue;
    const o = f as Record<string, unknown>;
    if (!isNum(o.x) || !isNum(o.y) || !isNum(o.w) || !isNum(o.h)) continue;
    out[p] = normalizeFrame(
      {
        x: o.x,
        y: o.y,
        w: o.w,
        h: o.h,
        z: isNum(o.z) ? o.z : undefined,
        ws: isNum(o.ws) ? o.ws : undefined,
        collapsed: o.collapsed === true,
      },
      grid,
    );
  }
  return out;
}

function sanitizeTool(
  raw: unknown,
  base: ToolWindowState,
  legacy: Record<string, unknown> = {},
): ToolWindowState {
  const o = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
  const x = num(o.x, num(legacy.x, base.x));
  const y = num(o.y, num(legacy.y, base.y));
  const w = Math.min(1600, Math.max(MIN_TOOL_W, num(o.w, num(o.width, num(legacy.width, base.w)))));
  const h = Math.min(1200, Math.max(MIN_TOOL_H, num(o.h, num(o.height, num(legacy.height, base.h)))));
  const collapsed =
    typeof o.collapsed === 'boolean'
      ? o.collapsed
      : typeof legacy.collapsed === 'boolean'
        ? legacy.collapsed
        : base.collapsed;
  return {
    x,
    y,
    w,
    h,
    collapsed,
    // 旧 bundle 无 iconX/Y：用默认图标位置（不是窗口 x/y）
    iconX: num(o.iconX, num(legacy.iconX, base.iconX)),
    iconY: num(o.iconY, num(legacy.iconY, base.iconY)),
    z: num(o.z, base.z),
  };
}

function sanitizeChrome(raw: unknown): ChromeState {
  const base = defaultChrome();
  if (!raw || typeof raw !== 'object') return base;
  const r = raw as Record<string, unknown>;
  const left = (r.left ?? {}) as Record<string, unknown>;
  const right = (r.right ?? {}) as Record<string, unknown>;
  const bottom = (r.bottom ?? {}) as Record<string, unknown>;
  const minimapRaw = (r.minimap ?? {}) as Record<string, unknown>;
  const inspectorRaw = (r.inspector ?? {}) as Record<string, unknown>;
  // 迁移：旧 right.collapsed 表示整栏收起 → 两个 tool 都收起；
  // 旧 right.minimapCollapsed 表示栏内鸟瞰图收起。
  const legacyRightCollapsed = right.collapsed === true;
  const boolOr = (v: unknown, d: boolean) => (typeof v === 'boolean' ? v : d);
  const leftTool = sanitizeTool(left, base.left, left);
  const bottomTool = sanitizeTool(bottom, base.bottom, bottom);
  return {
    left: {
      ...leftTool,
      activeTab: typeof left.activeTab === 'string' ? left.activeTab : base.left.activeTab,
    },
    minimap: sanitizeTool(minimapRaw, base.minimap, {
      collapsed: boolOr(minimapRaw.collapsed, boolOr(right.minimapCollapsed, legacyRightCollapsed)),
    }),
    inspector: sanitizeTool(inspectorRaw, base.inspector, {
      collapsed: boolOr(inspectorRaw.collapsed, legacyRightCollapsed),
    }),
    bottom: {
      ...bottomTool,
      activeTab: typeof bottom.activeTab === 'string' ? bottom.activeTab : base.bottom.activeTab,
    },
    opacity: Math.min(1, Math.max(0.5, num(r.opacity, base.opacity))),
  };
}

function sanitizeWorkspaces(raw: unknown, fallback: Camera): Workspace[] {
  const list = Array.isArray(raw) ? raw : [];
  const out: Workspace[] = [];
  for (let i = 0; i < WORKSPACE_COUNT; i++) {
    const o = (list[i] ?? {}) as Record<string, unknown>;
    const c = (o.camera ?? {}) as Record<string, unknown>;
    out.push({
      id: i,
      name: typeof o.name === 'string' && o.name.trim() ? o.name : `工作区 ${i + 1}`,
      camera: {
        x: num(c.x, i === 0 ? fallback.x : 40),
        y: num(c.y, i === 0 ? fallback.y : 40),
        zoom: clampZoom(num(c.zoom, i === 0 ? fallback.zoom : 1)),
      },
    });
  }
  return out;
}

/** bundle.json → Bundle（容错；旧版裸脚本字符串也接受）。 */
export function parseBundle(raw: string | null): Bundle {
  const base: Bundle = {
    version: 1,
    meta: { name: '未命名', updatedAt: new Date().toISOString() },
    script: '',
    world: defaultWorld(),
    chrome: sanitizeChrome(null),
  };
  if (!raw) return base;
  try {
    const j = JSON.parse(raw) as unknown;
    // 迁移：旧存档是裸 Tcl 脚本
    if (typeof j === 'string') return { ...base, script: j };
    if (!j || typeof j !== 'object') return base;
    const o = j as Record<string, unknown>;
    const w = (o.world ?? {}) as Record<string, unknown>;
    const cam = (w.camera ?? {}) as Record<string, unknown>;
    const fallback: Camera = {
      x: num(cam.x, 40),
      y: num(cam.y, 40),
      zoom: clampZoom(num(cam.zoom, 1)),
    };
    const grid = [WORLD_GRID_FINE, WORLD_GRID, 16, 32].includes(num(w.grid, WORLD_GRID))
      ? num(w.grid, WORLD_GRID)
      : WORLD_GRID;
    const workspaces = sanitizeWorkspaces(w.workspaces, fallback);
    const active = Math.min(
      WORKSPACE_COUNT - 1,
      Math.max(0, Math.round(num(w.activeWorkspace, 0))),
    );
    const meta = (o.meta ?? {}) as Record<string, unknown>;
    const wl = typeof w.layout === 'string' ? w.layout : 'auto';
    const layout = (['auto', 'canvas', 'flow'] as const).includes(wl as WorldLayout)
      ? (wl as WorldLayout)
      : 'auto';
    return {
      version: 1,
      meta: {
        name: typeof meta.name === 'string' ? meta.name : '未命名',
        updatedAt: typeof meta.updatedAt === 'string' ? meta.updatedAt : new Date().toISOString(),
      },
      script: typeof o.script === 'string' ? o.script : '',
      world: {
        grid,
        layout,
        bg: typeof w.bg === 'string' && /^#[0-9a-f]{6}$/i.test(w.bg) ? w.bg : '#494c47',
        camera: { ...workspaces[active].camera },
        workspaces,
        activeWorkspace: active,
        surfaces: sanitizeFrames(w.surfaces, grid),
      },
      chrome: sanitizeChrome(o.chrome),
    };
  } catch {
    return base;
  }
}

export function serializeBundle(b: Bundle): string {
  return JSON.stringify(
    {
      ...b,
      meta: { ...b.meta, updatedAt: new Date().toISOString() },
      world: {
        ...b.world,
        // 当前相机同步回所属工作区
        workspaces: b.world.workspaces.map((ws, i) =>
          i === b.world.activeWorkspace ? { ...ws, camera: { ...b.world.camera } } : ws,
        ),
        surfaces: Object.fromEntries(
          Object.entries(b.world.surfaces).map(([p, f]) => [p, normalizeFrame(f, b.world.grid)]),
        ),
      },
    },
    null,
    2,
  );
}
