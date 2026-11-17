// views/inspector/InspectorView.tsx —— 检视器（R1：选中 props 只读投影）
import { useDesigner } from '@/store/designer-store';

export function InspectorView() {
  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);
  const w = selected && ir ? ir.byPath.get(selected) : null;

  return (
    <div>
      <div className="insp-title">检视器</div>
      <div className="insp-sel-hint">{w ? `${w.path} · ${w.kind}` : '未选中'}</div>
      {!w && (
        <div className="empty-note">点画布/结构树选中组件；属性编辑（catalog schema 表单）R3 接线。</div>
      )}
      {w && (
        <div className="mt-1.5">
          {Object.entries(w.props).map(([k, v]) => (
            <div key={k} className="flex items-baseline gap-1.5 border-b border-[#e7e9e6] py-[3px] last:border-b-0">
              <span className="w-[38%] shrink-0 overflow-hidden text-ellipsis font-mono text-[10px] text-muted">
                -{k}
              </span>
              <span className="flex-1 break-all font-mono text-[10px] text-foreground">{String(v)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
