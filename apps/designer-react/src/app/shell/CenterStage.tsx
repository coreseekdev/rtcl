// shell/CenterStage.tsx —— 全屏 World 画布（CDE 工具窗口浮在其上）
import { useDesigner } from '@/store/designer-store';
import { CanvasView } from '@/views/canvas/CanvasView';

export function CenterStage() {
  const ir = useDesigner((s) => s.ir);
  const surfaces = ir ? ir.widgets.filter((w) => w.kind === 'Surface').length : 0;
  return (
    <section className="center">
      <div className="stage-scroll">
        <div className="stage-label" style={{ left: 24 }}>
          <b>画布</b>
          <span>{ir ? `活体渲染 · ${surfaces} 窗体` : '加载中…'}</span>
        </div>
        <CanvasView />
      </div>
    </section>
  );
}
