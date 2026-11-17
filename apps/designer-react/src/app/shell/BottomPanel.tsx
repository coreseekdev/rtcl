// app/shell/BottomPanel.tsx —— 底栏（代码 | 布局模式 | 事件连线）
// 代码放画布下方：宽度足够、与画布同时可见（不互斥）。
import { useState } from 'react';
import { CodeView } from '@/views/code/CodeView';
import { LayoutView } from '@/views/layout/LayoutView';
import { WireView } from '@/views/wire/WireView';

import { SHELL_CONFIG } from '../shell.config';

export function BottomPanel() {
  const [tab, setTab] = useState<string>(SHELL_CONFIG.bottom.tabs[0]?.id ?? 'code');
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
        {tab === 'code' ? (
          <CodeView />
        ) : (
          <div className="tl-view">
            {tab === 'layout' ? <LayoutView /> : tab === 'wire' ? <WireView /> : <div className="tl-note">未知面板 {tab}</div>}
          </div>
        )}
      </div>
    </footer>
  );
}
