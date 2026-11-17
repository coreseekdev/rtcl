// shell/CenterStage.tsx —— 全屏 World 画布（chrome dock 浮在其上）
import { useDesigner } from '@/store/designer-store';
import { CanvasView } from '@/views/canvas/CanvasView';
import { RAIL } from '../shell.config';

export function CenterStage() {
  const ir = useDesigner((s) => s.ir);
  const chrome = useDesigner((s) => s.chrome);
  const surfaces = ir ? ir.widgets.filter((w) => w.kind === 'Surface').length : 0;
  const left = chrome.left.collapsed ? RAIL : chrome.left.width;
  return (
    <section className="center">
      <div className="stage-scroll">
        <div className="stage-label" style={{ left: left + 16 }}>
          <b>画布</b>
          <span>{ir ? `活体渲染 · ${surfaces} 窗体` : '加载中…'}</span>
        </div>
        <CanvasView />
      </div>
    </section>
  );
}
