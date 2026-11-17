// shell/ToolWindow.tsx —— CDE 浮动工具窗口
//
// 标题栏拖动移动；八向手柄 resize；折叠后变 64×64 图标（可拖动，
// 单击展开）。几何/折叠态/图标位置全部存 bundle.chrome。
import { useRef, type ReactNode } from 'react';
import {
  getState,
  moveToolIcon,
  raiseTool,
  setToolCollapsed,
  setToolRect,
  useDesigner,
} from '@/store/designer-store';
import type { ToolKey } from '@/core/world';

const HANDLES = ['n', 's', 'e', 'w', 'nw', 'ne', 'sw', 'se'] as const;
type Dir = (typeof HANDLES)[number];

export function ToolWindow({
  tool,
  title,
  icon,
  className,
  children,
}: {
  tool: ToolKey;
  title: string;
  icon: ReactNode;
  className?: string;
  children: ReactNode;
}) {
  const chrome = useDesigner((s) => s.chrome);
  const t = chrome[tool];
  const dragRef = useRef<{ sx: number; sy: number; x: number; y: number } | null>(null);

  const startDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    raiseTool(tool);
    const cur = getState().chrome[tool];
    dragRef.current = { sx: e.clientX, sy: e.clientY, x: cur.x, y: cur.y };
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const d = dragRef.current;
      if (!d) return;
      setToolRect(tool, { x: d.x + ev.clientX - d.sx, y: d.y + ev.clientY - d.sy });
    };
    const up = () => {
      dragRef.current = null;
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      el.removeEventListener('pointercancel', up);
    };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
  };

  const startResize = (e: React.PointerEvent<HTMLDivElement>, dir: Dir) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    raiseTool(tool);
    const cur = getState().chrome[tool];
    const sx = e.clientX;
    const sy = e.clientY;
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const dx = ev.clientX - sx;
      const dy = ev.clientY - sy;
      let { x, y, w, h } = cur;
      if (dir.includes('e')) w = cur.w + dx;
      if (dir.includes('s')) h = cur.h + dy;
      if (dir.includes('w')) {
        w = cur.w - dx;
        x = cur.x + dx;
      }
      if (dir.includes('n')) {
        h = cur.h - dy;
        y = cur.y + dy;
      }
      setToolRect(tool, { x, y, w, h });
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

  const startIconDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    raiseTool(tool);
    const cur = getState().chrome[tool];
    const sx = e.clientX;
    const sy = e.clientY;
    let moved = false;
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      if (!moved && Math.abs(ev.clientX - sx) + Math.abs(ev.clientY - sy) > 4) moved = true;
      if (moved) moveToolIcon(tool, cur.iconX + ev.clientX - sx, cur.iconY + ev.clientY - sy);
    };
    const up = () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      el.removeEventListener('pointercancel', up);
      if (!moved) setToolCollapsed(tool, false);
    };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
  };

  if (t.collapsed) {
    return (
      <div
        className="tool-icon panel"
        style={{ left: t.iconX, top: t.iconY, zIndex: t.z }}
        title={`${title}：拖动移动图标，单击展开`}
        onPointerDown={startIconDrag}
      >
        {icon}
        <span>{title}</span>
      </div>
    );
  }

  return (
    <section
      className={'panel tool-panel ' + (className ?? '')}
      style={{ left: t.x, top: t.y, width: t.w, height: t.h, zIndex: t.z }}
      onPointerDown={() => raiseTool(tool)}
    >
      <div className="tool-title" onPointerDown={startDrag}>
        <span className="lbl">
          {icon}
          {title}
        </span>
        <button
          className="panel-collapse"
          title="折叠为 64×64 图标"
          onPointerDown={(e) => e.stopPropagation()}
          onClick={() => setToolCollapsed(tool, true)}
        >
          —
        </button>
      </div>
      <div className="tool-content">{children}</div>
      {HANDLES.map((d) => (
        <div key={d} className={'tool-resize ' + d} onPointerDown={(e) => startResize(e, d)} />
      ))}
    </section>
  );
}
