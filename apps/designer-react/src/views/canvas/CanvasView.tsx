// views/canvas/CanvasView.tsx —— 无限画布 World 层
//
// 结构：viewport（屏幕空间，网格背景/HUD/minimap）→ world-transform
// （相机 translate+scale）→ stage-canvas（ui-runtime 活体 DOM，surface
// 按 bundle.world 画框绝对定位）+ world-ui（画框标题条，拖拽移动）。
// 覆盖层在屏幕空间，用 getBoundingClientRect 差值绘制（缩放自动正确）。
//
// 交互：滚轮平移 / Ctrl+滚轮或双指缩放 / 空格或中键拖拽平移 / 空画布
// 拖拽平移（点击清选）/ 画框标题条拖动 / 选中 surface 八向手柄缩放。

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createUiRuntime, registerDomRenderers, injectUiStyles, type Runtime } from '@rtcl/ui-runtime';
import { attachUiBridge, dispatchEvent, exec, initBridge } from '@/core/bridge';
import { parentPath } from '@/core/ir-parse';
import {
  clampZoom,
  contentBounds,
  snap,
  worldToScreen,
  zoomAt,
} from '@/core/world';
import {
  arrangeSurfaceIcons,
  attachProjection,
  clampToolsToViewport,
  deletePath,
  detachProjection,
  editProp,
  focusSurface,
  getState,
  hasSavedBundle,
  insertAt,
  selectPath,
  setActiveWorkspace,
  setCamera,
  setFrame,
  setSurfaceCollapsed,
  setSurfaceWorkspace,
  setViewport,
  resetLayout,
  treeDrop,
  useDesigner,
} from '@/store/designer-store';

const CONTAINERS = new Set(['Surface', 'Row', 'Column', 'Card', 'Tabs']);
const HANDLES = ['n', 's', 'e', 'w', 'nw', 'ne', 'sw', 'se'] as const;
type HandleDir = (typeof HANDLES)[number];

/** Tcl 尺寸值 → px（数字或 Npx；百分比/auto 返回 null，走画框宽度）。 */
function pxSize(v: string | undefined): number | null {
  if (!v) return null;
  const m = /^(\d+(?:\.\d+)?)(?:px)?$/.exec(String(v).trim());
  return m ? Number(m[1]) : null;
}

export function CanvasView() {
  const viewportRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLDivElement>(null);
  const overlayRef = useRef<HTMLDivElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const tagRef = useRef<HTMLDivElement>(null);
  const runtimeRef = useRef<Runtime | null>(null);
  const suppressClickRef = useRef(false);
  const layoutInitRef = useRef(false);
  const [ready, setReady] = useState(false);
  const [panning, setPanning] = useState(false);
  const [menu, setMenu] = useState<{ path: string; x: number; y: number } | null>(null);
  const [vpSize, setVpSize] = useState({ w: 0, h: 0 });

  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);
  const designMode = useDesigner((s) => s.designMode);
  const insertKind = useDesigner((s) => s.insertKind);
  const world = useDesigner((s) => s.world);
  const cam = world.camera;

  const surfaceWidgets = useMemo(
    () => (ir?.widgets ?? []).filter((w) => w.kind === 'Surface' && parentPath(w.path) === ''),
    [ir],
  );
  // 当前工作区可见的 surface（CDE 虚拟桌面）
  const visibleSurfaceWidgets = useMemo(
    () =>
      surfaceWidgets.filter((w) => {
        const f = world.surfaces[w.path];
        return !!f && (f.ws ?? 0) === world.activeWorkspace;
      }),
    [surfaceWidgets, world.surfaces, world.activeWorkspace],
  );
  const selectedNode = selected ? ir?.byPath.get(selected) : undefined;
  // 可缩放：根 surface（画框）或行表内的普通组件（写 width/height）；
  // 函数实例只读（编辑走函数定义）
  const canResize = !!selected && !!selectedNode && selectedNode.origin === 'root';

  // 画框 → ui-runtime surface 元素（位置/尺寸；脚本 -width/-height 优先）
  const applyFrames = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const st = getState();
    const els = [...canvas.querySelectorAll<HTMLElement>('[data-ui-path]')];
    for (const w of st.ir?.widgets ?? []) {
      if (w.kind !== 'Surface' || parentPath(w.path) !== '') continue;
      const el = els.find((e) => e.dataset.uiPath === w.path);
      const f = st.world.surfaces[w.path];
      if (!el || !f) continue;
      // 非当前工作区 / 已最小化 → 隐藏 DOM（最小化由桌面图标代替）
      const visible = (f.ws ?? 0) === st.world.activeWorkspace && !f.collapsed;
      el.style.display = visible ? 'block' : 'none';
      if (!visible) continue;
      el.style.position = 'absolute';
      el.style.left = `${f.x}px`;
      el.style.top = `${f.y}px`;
      el.style.width = `${pxSize(w.props.width) ?? f.w}px`;
      el.style.height = `${pxSize(w.props.height) ?? f.h}px`;
      el.style.margin = '0';
      el.style.zIndex = String(f.z ?? 0);
    }
  }, []);
  const applyFramesRef = useRef(applyFrames);
  applyFramesRef.current = applyFrames;

  useEffect(() => {
    applyFrames();
  }, [ir, world, ready, applyFrames]);

  // viewport 尺寸（zoom-to-fit / minimap）
  useEffect(() => {
    const vp = viewportRef.current;
    if (!vp) return;
    const ro = new ResizeObserver(() => {
      setVpSize({ w: vp.clientWidth, h: vp.clientHeight });
      setViewport(vp.clientWidth, vp.clientHeight);
    });
    ro.observe(vp);
    setVpSize({ w: vp.clientWidth, h: vp.clientHeight });
    setViewport(vp.clientWidth, vp.clientHeight);
    return () => ro.disconnect();
  }, []);

  // 首次无存档：按实际视口放置工具窗口（CDE 默认布局）
  useEffect(() => {
    if (!ready || !vpSize.w || !vpSize.h || hasSavedBundle() || layoutInitRef.current) return;
    layoutInitRef.current = true;
    resetLayout(vpSize.w, vpSize.h);
  }, [ready, vpSize.w, vpSize.h]);

  // 恢复的存档可能超出当前视口：收敛工具窗口
  useEffect(() => {
    if (!ready || !vpSize.w || !vpSize.h) return;
    clampToolsToViewport(vpSize.w, vpSize.h);
  }, [ready, vpSize.w, vpSize.h]);

  // 初始化 ui-runtime（挂载一次；StrictMode 双效应复用实例）
  useEffect(() => {
    let cancelled = false;
    injectUiStyles();
    void (async () => {
      await initBridge();
      if (cancelled || !canvasRef.current) return;
      if (runtimeRef.current) {
        attachUiBridge({
          applyOps: (ops) => {
            runtimeRef.current!.applyOps(ops);
            requestAnimationFrame(() => applyFramesRef.current());
          },
          fire: () => undefined,
          commitModel: () => undefined,
        });
        setReady(true);
        return;
      }
      const runtime = createUiRuntime(canvasRef.current, {
        fire: (path, event, detail) => {
          if (getState().designMode) return; // 设计模式门闩
          try {
            dispatchEvent(
              detail === undefined ? `::ui::fire ${path} ${event}` : `::ui::fire ${path} ${event} ${detail}`,
            );
          } catch (e) {
            console.error('[canvas] fire', e);
          }
        },
        commitModel: (path, value) => {
          if (getState().designMode) return;
          try {
            dispatchEvent(`ui::model set ${path} ${JSON.stringify(JSON.stringify(value))}`);
          } catch (e) {
            console.error('[canvas] commit', e);
          }
        },
        onError: (m) => console.error('[ui-runtime]', m),
      });
      registerDomRenderers(runtime);
      runtimeRef.current = runtime;
      attachUiBridge({
        applyOps: (ops) => {
          runtime.applyOps(ops);
          requestAnimationFrame(() => applyFramesRef.current());
        },
        fire: () => undefined,
        commitModel: () => undefined,
      });
      attachProjection({
        reset: () => {
          try {
            exec('foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }');
          } catch {
            /* wasm 未就绪 */
          }
          runtime.applyOps(runtime.paths().map((p) => ({ op: 'delete', path: p })));
        },
        exec: (tcl) => {
          exec(tcl);
          requestAnimationFrame(() => applyFramesRef.current());
        },
      });
      if (!cancelled) setReady(true);
    })();
    return () => {
      cancelled = true;
      attachUiBridge(null);
      detachProjection();
    };
  }, []);

  // 插入模式：容器落点常亮虚线
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    canvas.classList.toggle('inserting', !!insertKind);
    const paths = new Set(
      (getState().ir?.widgets ?? []).filter((w) => CONTAINERS.has(w.kind)).map((w) => w.path),
    );
    for (const el of canvas.querySelectorAll<HTMLElement>('[data-ui-path]')) {
      el.classList.toggle('drop-target', !!insertKind && paths.has(el.dataset.uiPath ?? ''));
    }
  }, [insertKind, ir, ready]);

  // 点击命中：插入模式找最近容器落点；否则选中
  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;
    const onClick = (ev: MouseEvent) => {
      // 画布内拖拽移动结束后吞掉这次 click（避免选中落点组件）
      if (suppressClickRef.current) {
        suppressClickRef.current = false;
        return;
      }
      const target = (ev.target as HTMLElement).closest('[data-ui-path]') as HTMLElement | null;
      const s = getState();
      if (s.insertKind) {
        let node: HTMLElement | null = target;
        while (node) {
          const p = node.dataset?.uiPath;
          const w = p ? s.ir?.byPath.get(p) : undefined;
          if (p && w && CONTAINERS.has(w.kind)) {
            insertAt(p);
            ev.stopPropagation();
            return;
          }
          node = node.parentElement;
        }
        return;
      }
      selectPath(target ? target.dataset.uiPath ?? null : null);
    };
    el.addEventListener('click', onClick);
    return () => el.removeEventListener('click', onClick);
  }, []);

  // 画布内拖拽移动：容器 → 移入；普通组件 → 插到目标之前（reparent）
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let drag: { path: string; sx: number; sy: number; active: boolean; target: HTMLElement | null } | null = null;
    const nodeAt = (x: number, y: number) =>
      (document.elementFromPoint(x, y) as HTMLElement | null)?.closest('[data-ui-path]') as HTMLElement | null;
    const onDown = (e: PointerEvent) => {
      if (e.button !== 0) return;
      const s = getState();
      if (!s.designMode || s.insertKind) return;
      const t = (e.target as HTMLElement).closest('[data-ui-path]') as HTMLElement | null;
      const path = t?.dataset.uiPath;
      if (!t || !path) return;
      const node = s.ir?.byPath.get(path);
      // 根 surface 用标题条移动；函数实例只读
      if (!node || node.origin !== 'root' || (node.kind === 'Surface' && parentPath(path) === '')) return;
      drag = { path, sx: e.clientX, sy: e.clientY, active: false, target: null };
    };
    const onMove = (e: PointerEvent) => {
      if (!drag) return;
      if (!drag.active) {
        if (Math.abs(e.clientX - drag.sx) + Math.abs(e.clientY - drag.sy) < 6) return;
        drag.active = true;
        const src = [...canvas.querySelectorAll<HTMLElement>('[data-ui-path]')].find(
          (x) => x.dataset.uiPath === drag!.path,
        );
        src?.classList.add('drag-src');
      }
      canvas.querySelectorAll('.drop-hover').forEach((x) => x.classList.remove('drop-hover'));
      const el = nodeAt(e.clientX, e.clientY);
      if (el && el.dataset.uiPath && el.dataset.uiPath !== drag.path) {
        el.classList.add('drop-hover');
        drag.target = el;
      } else {
        drag.target = null;
      }
    };
    const onUp = () => {
      if (!drag) return;
      const d = drag;
      drag = null;
      canvas.querySelectorAll('.drag-src,.drop-hover').forEach((x) => x.classList.remove('drag-src', 'drop-hover'));
      if (!d.active) return;
      suppressClickRef.current = true;
      setTimeout(() => {
        suppressClickRef.current = false;
      }, 250);
      const targetPath = d.target?.dataset.uiPath;
      if (!targetPath || targetPath === d.path) return;
      if (targetPath.startsWith(d.path + '.')) return; // 防环：不能拖进自己的后代
      const s = getState();
      const node = s.ir?.byPath.get(targetPath);
      if (!node) return;
      if (CONTAINERS.has(node.kind)) treeDrop(d.path, targetPath, null);
      else treeDrop(d.path, parentPath(targetPath), targetPath);
    };
    canvas.addEventListener('pointerdown', onDown);
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onUp);
    return () => {
      canvas.removeEventListener('pointerdown', onDown);
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onUp);
    };
  }, []);

  // 平移 / 缩放 / 空画布点击清选
  useEffect(() => {
    const vp = viewportRef.current;
    if (!vp) return;
    let space = false;
    const isField = () => {
      const t = document.activeElement as HTMLElement | null;
      return !!t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT');
    };
    const kd = (e: KeyboardEvent) => {
      if (isField() || e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.code === 'Space') {
        space = true;
        vp.classList.add('panning');
        e.preventDefault();
        return;
      }
      // 键盘移画布：方向键 / WASD（Shift 加速 ×4）
      const k = e.key.toLowerCase();
      const step = e.shiftKey ? 160 : 40;
      const c = getState().world.camera;
      if (k === 'arrowleft' || k === 'a') {
        setCamera({ x: c.x + step });
      } else if (k === 'arrowright' || k === 'd') {
        setCamera({ x: c.x - step });
      } else if (k === 'arrowup' || k === 'w') {
        setCamera({ y: c.y + step });
      } else if (k === 'arrowdown' || k === 's') {
        setCamera({ y: c.y - step });
      } else {
        return;
      }
      e.preventDefault();
    };
    const ku = (e: KeyboardEvent) => {
      if (e.code === 'Space') {
        space = false;
        vp.classList.remove('panning');
      }
    };
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const c = getState().world.camera;
      const r = vp.getBoundingClientRect();
      if (e.ctrlKey || e.metaKey) {
        const f = Math.exp(-e.deltaY * 0.0015);
        setCamera(zoomAt(c, e.clientX - r.left, e.clientY - r.top, c.zoom * f));
      } else {
        setCamera({ x: c.x - e.deltaX, y: c.y - e.deltaY });
      }
    };
    let drag: { sx: number; sy: number; cam: { x: number; y: number }; moved: boolean; clear: boolean } | null = null;
    const onDown = (e: PointerEvent) => {
      if (e.button !== 0 && e.button !== 1) return;
      const t = e.target as HTMLElement;
      if (t.closest('.stage-hud, .stage-minimap, .surface-frame-head, .surface-icon, .sel-handle')) return;
      const onSurface = !!t.closest('[data-ui-path]');
      if (!(e.button === 1 || space || !onSurface)) return;
      e.preventDefault();
      const c = getState().world.camera;
      drag = { sx: e.clientX, sy: e.clientY, cam: { x: c.x, y: c.y }, moved: false, clear: !onSurface && e.button === 0 };
      vp.setPointerCapture(e.pointerId);
      setPanning(true);
    };
    const onMove = (e: PointerEvent) => {
      if (!drag) return;
      const dx = e.clientX - drag.sx;
      const dy = e.clientY - drag.sy;
      if (Math.abs(dx) + Math.abs(dy) > 3) drag.moved = true;
      setCamera({ x: drag.cam.x + dx, y: drag.cam.y + dy });
    };
    const onUp = (e: PointerEvent) => {
      if (!drag) return;
      const wasDrag = drag.moved;
      const clear = drag.clear;
      drag = null;
      setPanning(false);
      try {
        vp.releasePointerCapture(e.pointerId);
      } catch {
        /* ignore */
      }
      if (!wasDrag && clear) selectPath(null);
    };
    window.addEventListener('keydown', kd);
    window.addEventListener('keyup', ku);
    vp.addEventListener('wheel', onWheel, { passive: false });
    vp.addEventListener('pointerdown', onDown);
    vp.addEventListener('pointermove', onMove);
    vp.addEventListener('pointerup', onUp);
    vp.addEventListener('pointercancel', onUp);
    return () => {
      window.removeEventListener('keydown', kd);
      window.removeEventListener('keyup', ku);
      vp.removeEventListener('wheel', onWheel);
      vp.removeEventListener('pointerdown', onDown);
      vp.removeEventListener('pointermove', onMove);
      vp.removeEventListener('pointerup', onUp);
      vp.removeEventListener('pointercancel', onUp);
    };
  }, []);

  // 选中覆盖层（屏幕空间；rect 差值自动包含相机缩放）
  useEffect(() => {
    const draw = () => {
      const box = boxRef.current;
      const tag = tagRef.current;
      const overlay = overlayRef.current;
      const canvas = canvasRef.current;
      if (!box || !tag || !overlay || !canvas) return;
      if (!selected) {
        box.hidden = true;
        return;
      }
      const els = [...canvas.querySelectorAll<HTMLElement>('[data-ui-path]')];
      const el = els.find((e) => e.dataset.uiPath === selected);
      if (!el) {
        box.hidden = true;
        return;
      }
      const r = el.getBoundingClientRect();
      const o = overlay.getBoundingClientRect();
      box.style.left = `${r.left - o.left - 2}px`;
      box.style.top = `${r.top - o.top - 2}px`;
      box.style.width = `${r.width + 4}px`;
      box.style.height = `${r.height + 4}px`;
      tag.textContent = selected;
      box.hidden = false;
    };
    draw();
    window.addEventListener('resize', draw);
    return () => window.removeEventListener('resize', draw);
  }, [selected, ir, ready, designMode, world]);

  // 选中项完全在视口外 → 居中（新建 surface / 树选中）
  useEffect(() => {
    if (!selected || !ready) return;
    const top = selected.match(/^\.[^.]+/)?.[0];
    if (!top) return;
    const st = getState();
    const f = st.world.surfaces[top];
    const vp = viewportRef.current;
    if (!f || !vp || !vp.clientWidth || !vp.clientHeight) return;
    // 选中的 surface 在别的虚拟工作区 → 自动切过去（CDE 桌面切换）
    const ws = f.ws ?? 0;
    if (ws !== st.world.activeWorkspace) setActiveWorkspace(ws);
    const c = getState().world.camera;
    const a = worldToScreen(c, f.x, f.y);
    const b = worldToScreen(c, f.x + f.w, f.y + f.h);
    // 根 surface：任一边出界就居中（新建画框必须完整可见）；
    // 子组件：完全出界才居中（大组件部分可见时不打扰）
    const root = selected === top;
    const outside = root
      ? a.x < 0 || b.x > vp.clientWidth || a.y < 0 || b.y > vp.clientHeight
      : b.x < 0 || a.x > vp.clientWidth || b.y < 0 || a.y > vp.clientHeight;
    if (outside) {
      setCamera({
        x: vp.clientWidth / 2 - (f.x + f.w / 2) * c.zoom,
        y: vp.clientHeight / 2 - (f.y + f.h / 2) * c.zoom,
      });
    }
  }, [selected, ready]);

  const fitContent = useCallback(() => {
    const b = contentBounds(getState().world.surfaces);
    const vp = viewportRef.current;
    if (!b || !vp) return;
    const W = vp.clientWidth;
    const H = vp.clientHeight;
    if (!W || !H) return; // 布局未就绪（隐藏标签页 clientWidth=0）
    const z = clampZoom(Math.min((W - 96) / Math.max(b.w, 1), (H - 96) / Math.max(b.h, 1)));
    setCamera({ zoom: z, x: W / 2 - (b.x + b.w / 2) * z, y: H / 2 - (b.y + b.h / 2) * z });
  }, []);

  // 首次无存档 → 适配内容（等 viewport 有尺寸）
  useEffect(() => {
    if (!ready || hasSavedBundle() || !vpSize.w || !vpSize.h) return;
    const t = setTimeout(fitContent, 80);
    return () => clearTimeout(t);
  }, [ready, vpSize.w, vpSize.h, fitContent]);

  const zoomBy = (f: number) => {
    const vp = viewportRef.current;
    if (!vp) return;
    const c = getState().world.camera;
    setCamera(zoomAt(c, vp.clientWidth / 2, vp.clientHeight / 2, c.zoom * f));
  };
  const resetZoom = () => {
    const vp = viewportRef.current;
    if (!vp) return;
    const c = getState().world.camera;
    setCamera(zoomAt(c, vp.clientWidth / 2, vp.clientHeight / 2, 1));
  };

  // 画框标题条拖动（移动 surface）
  const startSurfaceDrag = (e: React.PointerEvent<HTMLDivElement>, path: string) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    selectPath(path);
    const st = getState();
    const f0 = st.world.surfaces[path];
    if (!f0) return;
    const zmax = Math.max(0, ...Object.values(st.world.surfaces).map((f) => f.z ?? 0));
    const sx = e.clientX;
    const sy = e.clientY;
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const z = getState().world.camera.zoom;
      setFrame(path, { x: f0.x + (ev.clientX - sx) / z, y: f0.y + (ev.clientY - sy) / z, z: zmax + 1 });
    };
    const up = () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      el.removeEventListener('pointercancel', up);
    };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
  };

  // surface 八向缩放（画框）/ 普通组件八向缩放（写 width/height）
  const startResize = (e: React.PointerEvent<HTMLDivElement>, path: string, dir: HandleDir) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const st = getState();
    const node = st.ir?.byPath.get(path);
    const frame = node?.kind === 'Surface' && parentPath(path) === '' ? st.world.surfaces[path] : undefined;
    const sx = e.clientX;
    const sy = e.clientY;
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);

    if (frame) {
      const f0 = frame;
      const move = (ev: PointerEvent) => {
        const g = getState().world.grid;
        const z = getState().world.camera.zoom;
        const dx = (ev.clientX - sx) / z;
        const dy = (ev.clientY - sy) / z;
        let { x, y, w, h } = f0;
        if (dir.includes('e')) w = Math.max(64, snap(f0.w + dx, g));
        if (dir.includes('s')) h = Math.max(64, snap(f0.h + dy, g));
        if (dir.includes('w')) {
          w = Math.max(64, snap(f0.w - dx, g));
          x = f0.x + (f0.w - w);
        }
        if (dir.includes('n')) {
          h = Math.max(64, snap(f0.h - dy, g));
          y = f0.y + (f0.h - h);
        }
        setFrame(path, { x, y, w, h });
      };
      const up = () => {
        el.removeEventListener('pointermove', move);
        el.removeEventListener('pointerup', up);
        el.removeEventListener('pointercancel', up);
      };
      el.addEventListener('pointermove', move);
      el.addEventListener('pointerup', up);
      el.addEventListener('pointercancel', up);
      return;
    }

    // 普通组件：拖动手柄 → -width/-height（行表编辑，撤销可回）
    const canvas = canvasRef.current;
    const target = canvas
      ? [...canvas.querySelectorAll<HTMLElement>('[data-ui-path]')].find((x) => x.dataset.uiPath === path)
      : null;
    if (!target) return;
    const z0 = getState().world.camera.zoom;
    const r0 = target.getBoundingClientRect();
    const startW = r0.width / z0;
    const startH = r0.height / z0;
    let lastW = 0;
    let lastH = 0;
    const move = (ev: PointerEvent) => {
      const g = getState().world.grid;
      const z = getState().world.camera.zoom;
      const dx = (ev.clientX - sx) / z;
      const dy = (ev.clientY - sy) / z;
      if (dir.includes('e') || dir.includes('w')) {
        const w = Math.max(16, snap(dir.includes('e') ? startW + dx : startW - dx, g));
        if (w !== lastW) {
          lastW = w;
          editProp(path, 'width', String(w));
        }
      }
      if (dir.includes('s') || dir.includes('n')) {
        const h = Math.max(16, snap(dir.includes('s') ? startH + dy : startH - dy, g));
        if (h !== lastH) {
          lastH = h;
          editProp(path, 'height', String(h));
        }
      }
    };
    const up = () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      el.removeEventListener('pointercancel', up);
    };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
  };

  // 世界网格背景（随相机；低缩放只画主网格，避免噪点）
  const gridStyle = useMemo(() => {
    const z = cam.zoom;
    const major = 64 * z;
    const minor = 8 * z;
    const dot = (c: string) => `radial-gradient(circle, ${c} 1px, transparent 1.2px)`;
    const img: string[] = [];
    const size: string[] = [];
    const pos: string[] = [];
    if (z >= 0.8) {
      img.push(dot('rgba(255,255,255,0.09)'));
      size.push(`${minor}px ${minor}px`);
      pos.push(`${cam.x}px ${cam.y}px`);
    }
    img.push(dot('rgba(255,255,255,0.16)'));
    size.push(`${major}px ${major}px`);
    pos.push(`${cam.x}px ${cam.y}px`);
    return { backgroundImage: img.join(','), backgroundSize: size.join(','), backgroundPosition: pos.join(',') };
  }, [cam.x, cam.y, cam.zoom]);

  return (
    <div
      ref={viewportRef}
      className={'stage-viewport' + (panning ? ' panning' : '')}
      style={gridStyle as React.CSSProperties}
    >
      <div
        className="world-transform"
        style={{ transform: `translate(${cam.x}px, ${cam.y}px) scale(${cam.zoom})` }}
      >
        <div className="stage-canvas" ref={canvasRef} />
        <div className="world-ui">
          {visibleSurfaceWidgets.map((w) => {
            const f = world.surfaces[w.path];
            if (!f) return null;
            const title = String(w.props.title ?? '');
            if (f.collapsed) {
              const sz = 96 / cam.zoom;
              return (
                <div
                  key={w.path}
                  className={'surface-icon' + (selected === w.path ? ' on' : '')}
                  style={{ left: f.x, top: f.y, width: sz, height: sz, fontSize: 11 / cam.zoom }}
                  title="CDE 窗口图标：双击恢复"
                  onPointerDown={(e) => startSurfaceDrag(e, w.path)}
                  onDoubleClick={() => setSurfaceCollapsed(w.path, false)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    setMenu({
                      path: w.path,
                      x: Math.min(e.clientX, window.innerWidth - 240),
                      y: Math.min(e.clientY, window.innerHeight - 300),
                    });
                  }}
                >
                  <span className="si-glyph">▣</span>
                  <span className="si-label">{title || w.path}</span>
                </div>
              );
            }
            return (
              <div
                key={w.path}
                className="surface-frame-head"
                style={{
                  left: f.x,
                  top: f.y - 26 / cam.zoom,
                  width: f.w,
                  height: 24 / cam.zoom,
                  fontSize: 10 / cam.zoom,
                  padding: `0 ${8 / cam.zoom}px`,
                  gap: 8 / cam.zoom,
                  borderRadius: `${4 / cam.zoom}px ${4 / cam.zoom}px 0 0`,
                }}
                title="拖动移动画框"
                onPointerDown={(e) => startSurfaceDrag(e, w.path)}
              >
                <span className="sfh-path">{w.path}</span>
                <span className="sfh-title">{title || '未命名'}</span>
                <button
                  className="sfh-btn"
                  title="窗口菜单（聚焦/最小化/工作区/关闭）"
                  onPointerDown={(e) => e.stopPropagation()}
                  onClick={(e) => {
                    e.stopPropagation();
                    const r = (e.currentTarget.closest('.surface-frame-head') as HTMLElement).getBoundingClientRect();
                    setMenu({
                      path: w.path,
                      x: Math.min(r.left, window.innerWidth - 240),
                      y: r.bottom + 4,
                    });
                  }}
                >
                  ▾
                </button>
                <button
                  className="sfh-btn"
                  title="最小化为桌面图标"
                  onPointerDown={(e) => e.stopPropagation()}
                  onClick={(e) => {
                    e.stopPropagation();
                    setSurfaceCollapsed(w.path, true);
                  }}
                >
                  —
                </button>
                {selected === w.path && <span className="sfh-sel">●</span>}
              </div>
            );
          })}
        </div>
      </div>

      <div className="stage-overlay" ref={overlayRef}>
        <div className="sel-box" ref={boxRef} hidden>
          <div className="sel-name" ref={tagRef} />
          {canResize &&
            HANDLES.map((d) => (
              <div key={d} className={'sel-handle ' + d} onPointerDown={(e) => startResize(e, selected!, d)} />
            ))}
        </div>
      </div>

      {menu && (
        <>
          <div className="menu-backdrop" onPointerDown={() => setMenu(null)} />
          <div
            className="surface-menu"
            style={{ left: menu.x, top: menu.y }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div className="sm-title">{menu.path}</div>
            <button
              onClick={() => {
                focusSurface(menu.path);
                setMenu(null);
              }}
            >
              聚焦窗口
            </button>
            <button
              onClick={() => {
                setSurfaceCollapsed(menu.path, true);
                setMenu(null);
              }}
            >
              最小化为图标
            </button>
            <div className="sm-sep" />
            <div className="sm-label">移动到工作区</div>
            {world.workspaces.map((ws) => (
              <button
                key={ws.id}
                className={
                  (world.surfaces[menu.path]?.ws ?? 0) === ws.id ? 'sm-ws on' : 'sm-ws'
                }
                onClick={() => {
                  setSurfaceWorkspace(menu.path, ws.id);
                  setMenu(null);
                }}
              >
                {ws.name}
              </button>
            ))}
            <div className="sm-sep" />
            <button
              className="danger"
              onClick={() => {
                deletePath(menu.path);
                setMenu(null);
              }}
            >
              关闭窗口
            </button>
          </div>
        </>
      )}

      <div className="stage-hud">
        <button onClick={() => zoomBy(1 / 1.2)} title="缩小">
          −
        </button>
        <span className="zoom-val">{Math.round(cam.zoom * 100)}%</span>
        <button onClick={() => zoomBy(1.2)} title="放大">
          ＋
        </button>
        <button onClick={fitContent} title="适配内容">
          ⤢
        </button>
        <button onClick={arrangeSurfaceIcons} title="排列最小化窗口图标（CDE 桌面）">
          ▦
        </button>
        <button onClick={resetZoom} title="100%">
          1:1
        </button>
      </div>
    </div>
  );
}
