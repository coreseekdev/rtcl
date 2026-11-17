// shell/LeftPanel.tsx —— 左 dock 的 tool（结构|组件|脚本）；折叠由 LeftDock 渲染 64×64 图标
import { LayoutList } from 'lucide-react';
import { TreeView } from '@/views/tree/TreeView';
import { PaletteView } from '@/views/palette/PaletteView';
import { ScriptView } from '@/views/script/ScriptView';
import { toggleChromeCollapsed, setChromeTab, useDesigner } from '@/store/designer-store';

import { SHELL_CONFIG } from '../shell.config';

const TABS = SHELL_CONFIG.left.tabs;

export function LeftPanel() {
  const chrome = useDesigner((s) => s.chrome.left);
  const tab = TABS.some((t) => t.id === chrome.activeTab) ? chrome.activeTab : TABS[0].id;
  return (
    <aside className="panel tool-panel">
      <div className="tool-title">
        <span className="lbl">
          <LayoutList size={13} />
          工具
        </span>
        <button className="panel-collapse" title="收起为 64×64 图标" onClick={() => toggleChromeCollapsed('left')}>
          ‹
        </button>
      </div>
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
      </div>
      <div className="left-body">
        {tab === 'tree' && <TreeView />}
        {tab === 'palette' && <PaletteView />}
        {tab === 'script' && <ScriptView />}
      </div>
    </aside>
  );
}
