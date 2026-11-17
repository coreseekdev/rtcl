// shell/LeftPanel.tsx —— 左栏三 tab（结构|组件|脚本）；可折叠为图标轨
import { TreeView } from '@/views/tree/TreeView';
import { PaletteView } from '@/views/palette/PaletteView';
import { ScriptView } from '@/views/script/ScriptView';
import { toggleChromeCollapsed, setChromeTab, useDesigner } from '@/store/designer-store';

import { SHELL_CONFIG } from '../shell.config';

const TABS = SHELL_CONFIG.left.tabs;

export function LeftPanel() {
  const chrome = useDesigner((s) => s.chrome.left);
  const tab = TABS.some((t) => t.id === chrome.activeTab) ? chrome.activeTab : TABS[0].id;

  if (chrome.collapsed) {
    return (
      <aside className="panel rail">
        <button className="rail-btn" title="展开左栏" onClick={() => toggleChromeCollapsed('left')}>
          ›
        </button>
        <span className="rail-label">结构</span>
      </aside>
    );
  }
  return (
    <aside className="panel">
      <div className="seg-tabs">
        {TABS.map((t) => (
          <button
            key={t.id}
            className={'seg-tab' + (tab === t.id ? ' on' : '')}
            onClick={() => setChromeTab('left', t.id)}
          >
            {t.label}
          </button>
        ))}
        <button className="seg-collapse" title="收起左栏" onClick={() => toggleChromeCollapsed('left')}>
          ‹
        </button>
      </div>
      <div className="left-body">
        {tab === 'tree' && <TreeView />}
        {tab === 'palette' && <PaletteView />}
        {tab === 'script' && <ScriptView />}
      </div>
    </aside>
  );
}
