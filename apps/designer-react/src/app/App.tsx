// app/App.tsx —— 四栏壳（studio 骨架，尺寸与旧版一致）
// CQRS：本组件只读 store + 发命令；不持有领域状态。

import { useEffect } from 'react';
import { boot, useDesigner } from '@/store/designer-store';
import { Topbar } from './shell/Topbar';
import { LeftPanel } from './shell/LeftPanel';
import { CenterStage } from './shell/CenterStage';
import { RightPanel } from './shell/RightPanel';
import { BottomPanel } from './shell/BottomPanel';

export default function App() {
  const status = useDesigner((s) => s.status);
  const error = useDesigner((s) => s.error);

  useEffect(() => {
    void boot();
  }, []);

  return (
    <div className="shell">
      <Topbar />
      <main className="shell-main">
        <LeftPanel />
        <CenterStage />
        <RightPanel />
      </main>
      <BottomPanel />
      {status === 'error' && (
        <div
          className="rounded bg-[#fdf3f2] px-3 py-1 text-[11px] text-[#a3342d]"
          style={{ position: 'fixed', left: 8, bottom: 8, zIndex: 50 }}
        >
          wasm 初始化失败：{error}
        </div>
      )}
    </div>
  );
}
