// shell/RightPanel.tsx —— 右栏检视器（可折叠为图标轨）
import { InspectorView } from '@/views/inspector/InspectorView';
import { toggleChromeCollapsed, useDesigner } from '@/store/designer-store';

export function RightPanel() {
  const chrome = useDesigner((s) => s.chrome.right);
  if (chrome.collapsed) {
    return (
      <aside className="panel rail">
        <button className="rail-btn" title="展开检视器" onClick={() => toggleChromeCollapsed('right')}>
          ‹
        </button>
        <span className="rail-label">检视</span>
      </aside>
    );
  }
  return (
    <aside className="panel">
      <div className="panel-head">
        <span>检视器</span>
        <button className="panel-collapse" title="收起检视器" onClick={() => toggleChromeCollapsed('right')}>
          ›
        </button>
      </div>
      <div className="right-body">
        <InspectorView />
      </div>
    </aside>
  );
}
