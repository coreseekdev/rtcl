// shell/CenterStage.tsx —— 全屏 World 画布（CDE 工具窗口浮在其上）
import { CanvasView } from '@/views/canvas/CanvasView';

export function CenterStage() {
  return (
    <section className="center">
      <div className="stage-scroll">
        <CanvasView />
      </div>
    </section>
  );
}
