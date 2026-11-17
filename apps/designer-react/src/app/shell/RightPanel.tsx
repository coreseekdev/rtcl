// shell/RightPanel.tsx —— 右栏检视器（catalog schema 表单；R3 可编辑）
import { InspectorView } from '@/views/inspector/InspectorView';

export function RightPanel() {
  return (
    <aside className="panel">
      <div className="right-body">
        <InspectorView />
      </div>
    </aside>
  );
}
