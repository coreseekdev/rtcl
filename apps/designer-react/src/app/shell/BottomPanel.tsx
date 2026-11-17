// app/shell/BottomPanel.tsx —— 底栏（布局模式 | 事件连线）
import { useState } from 'react';
import { LayoutView } from '@/views/layout/LayoutView';
import { WireView } from '@/views/wire/WireView';

export function BottomPanel() {
  const [tab, setTab] = useState<'layout' | 'wire'>('layout');
  return (
    <footer className="panel bottom-panel">
      <div className="tl-head">
        <div className="seg-tabs">
          <button className={'seg-tab' + (tab === 'layout' ? ' on' : '')} onClick={() => setTab('layout')}>
            布局模式
          </button>
          <button className={'seg-tab' + (tab === 'wire' ? ' on' : '')} onClick={() => setTab('wire')}>
            事件连线
          </button>
        </div>
        <span className="tl-filter">CQRS · R3</span>
      </div>
      <div className="tl-main">
        <div className="tl-view">{tab === 'layout' ? <LayoutView /> : <WireView />}</div>
      </div>
    </footer>
  );
}
