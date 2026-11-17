// shell/RightPanel.tsx —— 右栏：鸟瞰图 tool + 检视器；可折叠为 64px 图标瓦片
import { SlidersHorizontal } from 'lucide-react';
import { InspectorView } from '@/views/inspector/InspectorView';
import { MiniMapView } from '@/views/minimap/MiniMapView';
import { toggleChromeCollapsed, useDesigner } from '@/store/designer-store';

export function RightPanel() {
  const chrome = useDesigner((s) => s.chrome.right);
  if (chrome.collapsed) {
    return (
      <aside className="panel rail">
        <button className="rail-tile" title="展开右栏（鸟瞰图/检视器）" onClick={() => toggleChromeCollapsed('right')}>
          <SlidersHorizontal size={22} />
          <span>检视</span>
        </button>
      </aside>
    );
  }
  return (
    <aside className="panel">
      <div className="panel-head">
        <span>检视器</span>
        <button className="panel-collapse" title="收起右栏" onClick={() => toggleChromeCollapsed('right')}>
          ›
        </button>
      </div>
      <div className="right-body">
        <MiniMapView />
        <InspectorView />
      </div>
    </aside>
  );
}
