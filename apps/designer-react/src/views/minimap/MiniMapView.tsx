// views/minimap/MiniMapView.tsx —— 鸟瞰图 tool（右栏，检视器上方）
//
// CDE 工具面板语义：标题栏 + 可折叠；内容为世界画框缩略图 + 当前视口
// 框，点击/拖拽定位相机。画布内的浮动 minimap 已移到这里（tool 而非
// 覆盖层），保证画布本体不被遮挡。

import { useEffect, useRef, useState } from 'react';
import { Map as MapIcon } from 'lucide-react';
import { contentBounds, screenToWorld } from '@/core/world';
import { getState, setCamera, toggleMinimapCollapsed, useDesigner } from '@/store/designer-store';

export function MiniMapView() {
  const world = useDesigner((s) => s.world);
  const viewport = useDesigner((s) => s.viewport);
  const selected = useDesigner((s) => s.selected);
  const collapsed = useDesigner((s) => s.chrome.right.minimapCollapsed);
  const bodyRef = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });

  useEffect(() => {
    const el = bodyRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setSize({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    setSize({ w: el.clientWidth, h: el.clientHeight });
    return () => ro.disconnect();
  }, [collapsed]);

  if (collapsed) {
    return (
      <div className="tool-strip">
        <button title="展开鸟瞰图" onClick={toggleMinimapCollapsed}>
          <MapIcon size={13} />
          <span>鸟瞰图</span>
        </button>
      </div>
    );
  }

  const b = contentBounds(world.surfaces);
  const W = size.w;
  const H = size.h;
  const P = 6;
  const s = b && W && H ? Math.min((W - P * 2) / Math.max(b.w, 1), (H - P * 2) / Math.max(b.h, 1)) : 0;
  const ox = b ? (W - b.w * s) / 2 - b.x * s : 0;
  const oy = b ? (H - b.h * s) / 2 - b.y * s : 0;

  const view = (() => {
    if (!b || !s || !viewport.w || !viewport.h) return null;
    const cam = world.camera;
    const a = screenToWorld(cam, 0, 0);
    const z = screenToWorld(cam, viewport.w, viewport.h);
    return {
      left: ox + a.x * s,
      top: oy + a.y * s,
      width: Math.max(2, (z.x - a.x) * s),
      height: Math.max(2, (z.y - a.y) * s),
    };
  })();

  const centerAt = (clientX: number, clientY: number) => {
    const el = bodyRef.current;
    if (!el || !s) return;
    const r = el.getBoundingClientRect();
    const wx = (clientX - r.left - ox) / s;
    const wy = (clientY - r.top - oy) / s;
    const st = getState();
    const cam = st.world.camera;
    setCamera({
      x: st.viewport.w / 2 - wx * cam.zoom,
      y: st.viewport.h / 2 - wy * cam.zoom,
    });
  };

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    centerAt(e.clientX, e.clientY);
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => centerAt(ev.clientX, ev.clientY);
    const up = () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      el.removeEventListener('pointercancel', up);
    };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
  };

  return (
    <div className="tool">
      <div className="tool-head">
        <span className="lbl">
          <MapIcon size={13} />
          鸟瞰图
        </span>
        <button className="panel-collapse" title="收起鸟瞰图" onClick={toggleMinimapCollapsed}>
          ⌃
        </button>
      </div>
      <div className="minimap-body" ref={bodyRef} title="点击/拖拽定位画布" onPointerDown={onPointerDown}>
        {b ? (
          <>
            {Object.entries(world.surfaces).map(([path, f]) => (
              <div
                key={path}
                className={'mm-frame' + (selected === path ? ' on' : '')}
                style={{
                  left: ox + f.x * s,
                  top: oy + f.y * s,
                  width: Math.max(1, f.w * s),
                  height: Math.max(1, f.h * s),
                }}
              />
            ))}
            {view && <div className="mm-view" style={view} />}
          </>
        ) : (
          <div className="mm-empty">画布为空</div>
        )}
      </div>
    </div>
  );
}
