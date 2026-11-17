// shell/LeftPanel.tsx —— 左栏三 tab（结构|组件|脚本）；代码移到下方面板
import { useState } from 'react';
import { TreeView } from '@/views/tree/TreeView';
import { PaletteView } from '@/views/palette/PaletteView';
import { ScriptView } from '@/views/script/ScriptView';

import { SHELL_CONFIG } from '../shell.config';

const TABS = SHELL_CONFIG.left.tabs;

export type LeftTab = string;

export function LeftPanel() {
  const [tab, setTab] = useState<LeftTab>('tree');
  return (
    <aside className="panel">
      <div className="seg-tabs">
        {TABS.map((t) => (
          <button
            key={t.id}
            className={'seg-tab' + (tab === t.id ? ' on' : '')}
            onClick={() => setTab(t.id)}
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
