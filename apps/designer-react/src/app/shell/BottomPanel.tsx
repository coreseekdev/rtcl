// app/shell/BottomPanel.tsx —— 底栏（布局模式 | 事件连线）
import { useState } from 'react';
import { LayoutView } from '@/views/layout/LayoutView';
import { WireView } from '@/views/wire/WireView';

import { SHELL_CONFIG } from '../shell.config';

export function BottomPanel() {
  const [tab, setTab] = useState<string>(SHELL_CONFIG.bottom.tabs[0]?.id ?? 'layout');
  const tabs = SHELL_CONFIG.bottom.tabs;
  return (
    <footer className="panel bottom-panel">
      <div className="tl-head">
        <div className="seg-tabs">
          {tabs.map((t) => (
            <button key={t.id} className={'seg-tab' + (tab === t.id ? ' on' : '')} onClick={() => setTab(t.id)}>
              {t.label}
            </button>
          ))}
        </div>
        <span className="tl-filter">CQRS · R3</span>
      </div>
      <div className="tl-main">
        <div className="tl-view">{tab === 'layout' ? <LayoutView /> : tab === 'wire' ? <WireView /> : <div className="tl-note">未知面板 {tab}</div>}</div>
      </div>
    </footer>
  );
}
