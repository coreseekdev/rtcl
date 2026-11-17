// shell/RightPanel.tsx —— 右 dock：鸟瞰图 tool 与属性监视器 tool **平级**
// （不是嵌套）；任一 tool 折叠为 64×64 图标，两个都折叠时 dock 宽 64。
import { Map as MapIcon, SlidersHorizontal } from 'lucide-react';
import { InspectorView } from '@/views/inspector/InspectorView';
import { MiniMapView } from '@/views/minimap/MiniMapView';
import { toggleToolCollapsed, useDesigner } from '@/store/designer-store';
import { ToolIcon } from './ToolIcon';
import { RAIL } from '../shell.config';

export function InspectorPanel() {
  return (
    <section className="panel tool-panel inspector-tool">
      <div className="tool-title">
        <span className="lbl">
          <SlidersHorizontal size={13} />
          属性监视器
        </span>
        <button className="panel-collapse" title="收起为 64×64 图标" onClick={() => toggleToolCollapsed('inspector')}>
          ›
        </button>
      </div>
      <div className="right-body">
        <InspectorView />
      </div>
    </section>
  );
}

export function RightDock() {
  const chrome = useDesigner((s) => s.chrome);
  const both = chrome.minimap.collapsed && chrome.inspector.collapsed;
  return (
    <div className="dock dock-right" style={{ width: both ? RAIL : chrome.right.width }}>
      {chrome.minimap.collapsed ? (
        <ToolIcon
          icon={<MapIcon size={22} />}
          label="鸟瞰"
          title="展开鸟瞰图"
          onClick={() => toggleToolCollapsed('minimap')}
        />
      ) : (
        <MiniMapView />
      )}
      {chrome.inspector.collapsed ? (
        <ToolIcon
          icon={<SlidersHorizontal size={22} />}
          label="属性"
          title="展开属性监视器"
          onClick={() => toggleToolCollapsed('inspector')}
        />
      ) : (
        <InspectorPanel />
      )}
    </div>
  );
}
