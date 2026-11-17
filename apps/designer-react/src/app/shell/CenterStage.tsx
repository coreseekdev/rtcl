// shell/CenterStage.tsx —— 中央画布容器（画布 + 覆盖层 + 插入横幅）
import { useDesigner } from '@/store/designer-store';
import { CanvasView } from '@/views/canvas/CanvasView';

export function CenterStage() {
  const ir = useDesigner((s) => s.ir);
  const surfaces = ir ? ir.widgets.filter((w) => w.kind === 'Surface').length : 0;
  return (
    <section className="center">
      <div className="stage-scroll">
        <div className="stage-label">
          <b>画布</b>
          <span>{ir ? `活体渲染 · ${surfaces} 窗体` : '加载中…'}</span>
        </div>
        <CanvasView />
      </div>
    </section>
  );
}
