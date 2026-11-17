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

/** CDE 虚拟工作区（每个有独立相机） */
export interface Workspace {
  id: number;
  name: string;
  camera: Camera;
}

export interface WorldState {
  /** World 网格步长（px）：默认 8，Alt 精调 4 */
  grid: number;
  /** 当前工作区相机（= workspaces[activeWorkspace].camera 的镜像） */
  camera: Camera;
  /** CDE 虚拟工作区（默认 4 个） */
  workspaces: Workspace[];
  activeWorkspace: number;
  surfaces: Record<string, SurfaceFrame>;
}

export interface ToolState {
  collapsed: boolean;
}

export interface ChromeState {
  /** 左 dock：结构/组件/脚本 tool（含 tab） */
  left: { width: number; collapsed: boolean; activeTab: string };
  /** 右 dock 宽度（鸟瞰图 + 属性监视器两个平级 tool 共用） */
  right: { width: number };
  /** 鸟瞰图 tool（与属性监视器平级，各自独立折叠） */
  minimap: ToolState;
  /** 属性监视器 tool */
  inspector: ToolState;
  /** 底 dock：代码/布局/连线 tool */
  bottom: { height: number; collapsed: boolean; activeTab: string };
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

export const DEFAULT_CHROME: ChromeState = {
  left: { width: 320, collapsed: false, activeTab: 'tree' },
  right: { width: 192 },
  minimap: { collapsed: false },
  inspector: { collapsed: false },
  bottom: { height: 224, collapsed: false, activeTab: 'code' },
  opacity: 1,
};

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
    camera: { ...workspaces[0].camera },
    workspaces,
    activeWorkspace: 0,
    surfaces: {},
  };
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

function sanitizeChrome(raw: unknown): ChromeState {
  const base = DEFAULT_CHROME;
  if (!raw || typeof raw !== 'object') {
    return {
      left: { ...base.left },
      right: { ...base.right },
      minimap: { ...base.minimap },
      inspector: { ...base.inspector },
      bottom: { ...base.bottom },
      opacity: base.opacity,
    };
  }
  const r = raw as Record<string, unknown>;
  const left = (r.left ?? {}) as Record<string, unknown>;
  const right = (r.right ?? {}) as Record<string, unknown>;
  const bottom = (r.bottom ?? {}) as Record<string, unknown>;
  const minimapRaw = (r.minimap ?? {}) as Record<string, unknown>;
  const inspectorRaw = (r.inspector ?? {}) as Record<string, unknown>;
  // 迁移：旧版 right.collapsed 表示整栏收起 → 两个 tool 都收起；
  // 旧版 right.minimapCollapsed 表示栏内鸟瞰图收起。
  const legacyRightCollapsed = right.collapsed === true;
  const boolOr = (v: unknown, d: boolean) => (typeof v === 'boolean' ? v : d);
  return {
    left: {
      width: Math.min(600, Math.max(160, num(left.width, base.left.width))),
      collapsed: left.collapsed === true,
      activeTab: typeof left.activeTab === 'string' ? left.activeTab : base.left.activeTab,
    },
    right: {
      width: Math.min(520, Math.max(160, num(right.width, base.right.width))),
    },
    minimap: {
      collapsed: boolOr(minimapRaw.collapsed, boolOr(right.minimapCollapsed, legacyRightCollapsed)),
    },
    inspector: {
      collapsed: boolOr(inspectorRaw.collapsed, legacyRightCollapsed),
    },
    bottom: {
      height: Math.min(560, Math.max(96, num(bottom.height, base.bottom.height))),
      collapsed: bottom.collapsed === true,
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
    return {
      version: 1,
      meta: {
        name: typeof meta.name === 'string' ? meta.name : '未命名',
        updatedAt: typeof meta.updatedAt === 'string' ? meta.updatedAt : new Date().toISOString(),
      },
      script: typeof o.script === 'string' ? o.script : '',
      world: {
        grid,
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
