// app/shell/BottomPanel.tsx —— 底 dock 的 tool（代码 | 布局模式 | 事件连线）
// 折叠由 BottomDock 渲染 64×64 图标。
import { CodeView } from '@/views/code/CodeView';
import { LayoutView } from '@/views/layout/LayoutView';
import { WireView } from '@/views/wire/WireView';
import { setChromeTab, toggleChromeCollapsed, useDesigner } from '@/store/designer-store';

import { SHELL_CONFIG } from '../shell.config';

const TABS = SHELL_CONFIG.bottom.tabs;

export function BottomPanel() {
  const chrome = useDesigner((s) => s.chrome.bottom);
  const tab = TABS.some((t) => t.id === chrome.activeTab) ? chrome.activeTab : TABS[0].id;
  return (
    <footer className="panel tool-panel bottom-panel">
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
          <button className="panel-collapse" title="收起为 64×64 图标" onClick={() => toggleChromeCollapsed('bottom')}>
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
