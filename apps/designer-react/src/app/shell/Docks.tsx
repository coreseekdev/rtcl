// shell/Docks.tsx —— 浮动 dock（画布全屏，dock 浮在画布上）
//
// 左 dock：结构/组件/脚本 tool；底 dock：代码/布局/连线 tool；右 dock
// 在 RightPanel.tsx（鸟瞰图 + 属性监视器两个平级 tool）。折叠态一律
// 渲染 64×64 图标瓦片（CDE 传统），不是一条 rail。
import { LayoutList, Terminal } from 'lucide-react';
import { LeftPanel } from './LeftPanel';
import { BottomPanel } from './BottomPanel';
import { ToolIcon } from './ToolIcon';
import { toggleChromeCollapsed, useDesigner } from '@/store/designer-store';
import { RAIL, SHELL_CONFIG } from '../shell.config';

export function LeftDock() {
  const chrome = useDesigner((s) => s.chrome.left);
  if (chrome.collapsed) {
    return (
      <div className="dock dock-left" style={{ width: RAIL }}>
        <ToolIcon
          icon={<LayoutList size={22} />}
          label="工具"
          title="展开工具（结构/组件/脚本）"
          onClick={() => toggleChromeCollapsed('left')}
        />
      </div>
    );
  }
  return (
    <div className="dock dock-left" style={{ width: chrome.width }}>
      <LeftPanel />
    </div>
  );
}

export function BottomDock() {
  const chrome = useDesigner((s) => s.chrome.bottom);
  const tab = SHELL_CONFIG.bottom.tabs.find((t) => t.id === chrome.activeTab) ?? SHELL_CONFIG.bottom.tabs[0];
  if (chrome.collapsed) {
    return (
      <div className="dock dock-bottom collapsed">
        <ToolIcon
          icon={<Terminal size={22} />}
          label={tab?.label ?? '代码'}
          title="展开底栏（代码/布局/连线）"
          onClick={() => toggleChromeCollapsed('bottom')}
        />
      </div>
    );
  }
  return (
    <div className="dock dock-bottom" style={{ height: chrome.height }}>
      <BottomPanel />
    </div>
  );
}
