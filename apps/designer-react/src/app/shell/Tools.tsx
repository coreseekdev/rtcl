// shell/Tools.tsx —— CDE 浮动工具窗口集合（左/鸟瞰/监视器/底）
import { LayoutList, Map as MapIcon, SlidersHorizontal, Terminal } from 'lucide-react';
import { ToolWindow } from './ToolWindow';
import { LeftPanel } from './LeftPanel';
import { BottomPanel } from './BottomPanel';
import { MiniMapView } from '@/views/minimap/MiniMapView';
import { InspectorView } from '@/views/inspector/InspectorView';

export function Tools() {
  return (
    <>
      <ToolWindow tool="left" title="工具" icon={<LayoutList size={13} />} className="left-tool">
        <LeftPanel />
      </ToolWindow>
      <ToolWindow tool="minimap" title="鸟瞰图" icon={<MapIcon size={13} />} className="minimap-tool">
        <MiniMapView />
      </ToolWindow>
      <ToolWindow
        tool="inspector"
        title="属性监视器"
        icon={<SlidersHorizontal size={13} />}
        className="inspector-tool"
      >
        <div className="right-body">
          <InspectorView />
        </div>
      </ToolWindow>
      <ToolWindow tool="bottom" title="代码工具" icon={<Terminal size={13} />} className="bottom-tool">
        <BottomPanel />
      </ToolWindow>
    </>
  );
}
