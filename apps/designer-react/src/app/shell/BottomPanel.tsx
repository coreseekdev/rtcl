// app/shell/BottomPanel.tsx —— 底栏（代码 | 布局模式 | 事件连线）；可折叠
import { Terminal } from 'lucide-react';
import { CodeView } from '@/views/code/CodeView';
import { LayoutView } from '@/views/layout/LayoutView';
import { WireView } from '@/views/wire/WireView';
import { setChromeTab, toggleChromeCollapsed, useDesigner } from '@/store/designer-store';

import { SHELL_CONFIG } from '../shell.config';

const TABS = SHELL_CONFIG.bottom.tabs;

export function BottomPanel() {
  const chrome = useDesigner((s) => s.chrome.bottom);
  const tab = TABS.some((t) => t.id === chrome.activeTab) ? chrome.activeTab : TABS[0].id;

  if (chrome.collapsed) {
    return (
      <footer className="panel bottom-panel collapsed">
        <button className="rail-tile horizontal" title="展开底栏（代码/布局/连线）" onClick={() => toggleChromeCollapsed('bottom')}>
          <Terminal size={18} />
          <span>{TABS.find((t) => t.id === tab)?.label ?? '代码'}</span>
        </button>
        <span className="tl-filter">已收起</span>
      </footer>
    );
  }
  return (
    <footer className="panel bottom-panel">
      <div className="tl-head">
        <div className="seg-tabs">
          {TABS.map((t) => (
            <button
              key={t.id}
              className={'seg-tab' + (tab === t.id ? ' on' : '')}
              onClick={() => setChromeTab('bottom', t.id)}
            >
              {t.label}
            </button>
          ))}
        </div>
        <div className="tl-head-right">
          <span className="tl-filter">CQRS · R3</span>
          <button className="panel-collapse" title="收起底栏" onClick={() => toggleChromeCollapsed('bottom')}>
            ⌄
          </button>
        </div>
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
