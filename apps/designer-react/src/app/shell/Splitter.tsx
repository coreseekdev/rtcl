// shell/Splitter.tsx —— 壳层面板分隔条（拖拽调整尺寸；16/32 吸附）
//
// 左/右栏拖外侧边、底栏拖上边；Alt 切 16px 细档，默认 32px（chrome 网格）。
import { useDesigner, setChromeSize } from '@/store/designer-store';
import { snap } from '@/core/world';

export function Splitter({ which }: { which: 'left' | 'right' | 'bottom' }) {
  const chrome = useDesigner((s) => s.chrome);
  const rightCollapsed = chrome.minimap.collapsed && chrome.inspector.collapsed;
  const collapsed =
    which === 'left' ? chrome.left.collapsed : which === 'right' ? rightCollapsed : chrome.bottom.collapsed;
  if (collapsed) return null;

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const el = e.currentTarget;
    const sx = e.clientX;
    const sy = e.clientY;
    const start =
      which === 'left' ? chrome.left.width : which === 'right' ? chrome.right.width : chrome.bottom.height;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const grid = ev.altKey ? 16 : 32;
      if (which === 'left') setChromeSize('left', snap(start + (ev.clientX - sx), grid));
      else if (which === 'right') setChromeSize('right', snap(start - (ev.clientX - sx), grid));
      else setChromeSize('bottom', snap(start - (ev.clientY - sy), grid));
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

  return <div className={`splitter ${which}`} title="拖拽调整大小（Alt 细档）" onPointerDown={onPointerDown} />;
}
