// shell/Topbar.tsx —— 顶栏（logo | 工具组 | 项目名 | 右侧动作）
import { MousePointer2, Plus } from 'lucide-react';
import { Button } from '@/ui/button';
import { useDesigner, loadScript, getState } from '@/store/designer-store';

export function Topbar() {
  const status = useDesigner((s) => s.status);
  const ir = useDesigner((s) => s.ir);
  const surfaces = ir ? ir.widgets.filter((w) => w.kind === 'Surface').length : 0;

  return (
    <header className="topbar">
      <div className="tb-left">
        <button className="tb-logo" title="rtcl 设计器">
          <span className="tb-logo-mark">r</span>
          <span className="tb-logo-name">rtcl 设计器</span>
        </button>
        <div className="tb-tools">
          <button className="tb-tool on" title="设计模式：画布点击只选中，不触发组件事件">
            <MousePointer2 size={14} />
          </button>
          <button
            className="tb-tool"
            title="新建窗体（多 surface 并存设计）"
            onClick={() => {
              // R2：走 surface.create 命令；R1 先提示
              console.info('[designer] surface.create（R2 接线）');
            }}
          >
            <Plus size={14} />
          </button>
        </div>
      </div>
      <div className="tb-center">
        <span className="tb-project">未命名</span>
        <span className="tb-meta">
          {status === 'ready' && ir
            ? `${ir.records.length} 条记录 · ${ir.widgets.length} 组件 · ${surfaces} 窗体`
            : status}
        </span>
      </div>
      <div className="tb-right">
        <span className={`tb-meta ${status === 'ready' ? 'text-foreground' : ''}`}>
          {status === 'ready' ? 'ready' : status}
        </span>
        <div className="tb-group">
          <button className="tb-icon" disabled title="撤销（R2 接线）">↶</button>
          <button className="tb-icon" disabled title="重做（R2 接线）">↷</button>
        </div>
        <Button variant="outline" size="md" title="catalog → JSON（检视器/调色板数据源）"
          onClick={() => console.info('[catalog]', getState().catalog)}>
          catalog
        </Button>
        <Button variant="outline" size="md" title="模板（R3 接线）" disabled>模板</Button>
        <Button variant="outline" size="md" title="splice 回 .tcl（R3 接线）" disabled>导出</Button>
        <Button
          variant="primary"
          size="md"
          title="载入脚本：capture → IR → 活体渲染"
          onClick={() => {
            const s = getState();
            if (s.script) loadScript(s.script);
          }}
        >
          载入
        </Button>
      </div>
    </header>
  );
}
