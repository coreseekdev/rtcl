// shell/BottomPanel.tsx —— 底栏（布局模式 | 事件连线；R3 接线）
import { useState } from 'react';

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
        <span className="tl-filter">R3 接线</span>
      </div>
      <div className="tl-main">
        <div className="tl-view">
          <div className="tl-note">
            {tab === 'layout'
              ? '布局模式（weight/gap 投影 + 滑杆编辑）——R3 接线'
              : '事件连线（widget.event × handler 二部图）——R3 接线'}
          </div>
        </div>
      </div>
    </footer>
  );
}
