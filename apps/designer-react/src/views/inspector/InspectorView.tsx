// views/inspector/InspectorView.tsx —— 检视器（catalog schema 表单 + 动作）
import { Button } from '@/ui/button';
import { Checkbox, Input, Select, Textarea } from '@/ui/primitives';
import {
  useDesigner,
  editProp,
  deleteSelected,
  moveSelected,
  exportProject,
  flash,
  dispatch,
  setSurfaceWorkspace,
  setSurfaceCollapsed,
} from '@/store/designer-store';
import { parentPath } from '@/core/ir-parse';
import { WidgetPreview } from '@/views/preview/WidgetPreview';
import type { CatalogOption } from '@/core/types';

function Field({
  opt,
  spec,
  value,
  onChange,
}: {
  opt: string;
  spec: CatalogOption;
  value: string;
  onChange: (v: string) => void;
}) {
  const label = <span className="w-[34%] shrink-0 pt-1 font-mono text-[10px] text-muted">-{opt}</span>;
  const kind = spec.kind;
  if (kind === 'bool') {
    return (
      <div className="flex items-start gap-1.5 border-b border-[#e7e9e6] py-1 last:border-b-0">
        {label}
        <Checkbox checked={value === '1' || value === 'true'} onChange={(e) => onChange(e.target.checked ? '1' : '0')} />
      </div>
    );
  }
  if (kind === 'enum' && Array.isArray(spec.meta)) {
    return (
      <div className="flex items-start gap-1.5 border-b border-[#e7e9e6] py-1 last:border-b-0">
        {label}
        <Select value={value} onChange={(e) => onChange(e.target.value)}>
          <option value="">（默认）</option>
          {(spec.meta as string[]).map((v) => (
            <option key={v} value={v}>{v}</option>
          ))}
        </Select>
      </div>
    );
  }
  if (kind === 'script' || kind === 'json') {
    return (
      <div className="flex items-start gap-1.5 border-b border-[#e7e9e6] py-1 last:border-b-0">
        {label}
        <Textarea rows={3} defaultValue={value} spellCheck={false} onChange={(e) => onChange(e.target.value)} />
      </div>
    );
  }
  return (
    <div className="flex items-start gap-1.5 border-b border-[#e7e9e6] py-1 last:border-b-0">
      {label}
      <Input
        type={kind === 'number' ? 'number' : 'text'}
        defaultValue={value}
        onChange={(e) => onChange(e.target.value)}
      />
    </div>
  );
}

export function InspectorView() {
  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);
  const catalog = useDesigner((s) => s.catalog);
  const world = useDesigner((s) => s.world);
  const w = selected && ir ? ir.byPath.get(selected) : null;
  const frame = w ? world.surfaces[w.path] : undefined;

  return (
    <div>
      <div className="insp-sel-hint">
        {w ? `${w.path} · ${w.kind}` : '未选中'}
        {w?.origin === 'function' && <span className="ml-1 text-[#2b6cb8]">ƒ 函数生成</span>}
      </div>
      {w && (
        <div className="insp-preview" title={`${w.kind} 预览`}>
          <WidgetPreview kind={w.kind} />
        </div>
      )}
      {!w && <div className="empty-note">点画布/结构树选中组件。</div>}
      {w?.origin === 'function' && (
        <div className="empty-note">
          由组件函数生成：proc <b>{w.defProc ?? '?'}</b> · 定义行 {w.defLine ?? '?'}
          {w.callLine !== undefined ? ` · 调用行 ${w.callLine}` : ''}。
          运行时改动不持久化；持久化请编辑函数定义（代码 tab 点定义行可定位）。
        </div>
      )}
      {w?.kind === 'Surface' && parentPath(w.path) === '' && (
        <div className="insp-ws">
          <label className="insp-ws-row">
            <span>工作区</span>
            <Select
              value={String(frame?.ws ?? 0)}
              onChange={(e) => setSurfaceWorkspace(w.path, Number(e.target.value))}
            >
              {world.workspaces.map((ws) => (
                <option key={ws.id} value={ws.id}>
                  {ws.name}
                </option>
              ))}
            </Select>
          </label>
          <Button
            size="sm"
            variant="outline"
            title="CDE 窗口最小化：surface 收为桌面 64×64 图标"
            onClick={() => setSurfaceCollapsed(w.path, !frame?.collapsed)}
          >
            {frame?.collapsed ? '恢复窗口' : '最小化为图标'}
          </Button>
        </div>
      )}
      {w && (
        <>
          <div className="mb-2 flex flex-wrap gap-1">
            <Button size="sm" variant="outline" onClick={() => moveSelected('up')} title="上移（子树块对调）">↑ 上移</Button>
            <Button size="sm" variant="outline" onClick={() => moveSelected('down')} title="下移">↓ 下移</Button>
            <Button
              size="sm"
              variant="outline"
              title="复制创建命令到剪贴板"
              onClick={() => {
                const cmd = ir?.records[ir.byPath.get(w.path)?.recIdx ?? -1]?.text ?? '';
                navigator.clipboard?.writeText(cmd).then(() => flash('已复制：' + cmd.slice(0, 40)));
              }}
            >
              copy-as
            </Button>
            <Button size="sm" variant="danger" onClick={deleteSelected} title="删除（子树一并删除）">删除</Button>
            {w.origin !== 'function' && (
              <Button
                size="sm"
                variant="outline"
                title="子树提取为可复用组件函数（proc NAME {path}），surface 同样适用"
                onClick={async () => {
                  const name = window.prompt('组件函数名（Tcl 标识符，如 metricCard）', 'myComponent');
                  if (!name) return;
                  const r = await dispatch('component.extract', { path: w.path, name });
                  flash(r.ok ? `已提取 ${name}：${w.path} → 调用行` : `提取失败：${r.error}`);
                }}
              >
                提取为组件
              </Button>
            )}
          </div>
          <div className="mt-1">
            {(() => {
              const spec = catalog?.[w.kind] ?? {};
              const opts = new Set([...Object.keys(w.props), ...Object.keys(spec)]);
              return [...opts].map((opt) => (
                <Field
                  key={opt}
                  opt={opt}
                  spec={spec[opt] ?? { kind: 'string', meta: undefined, default: '' }}
                  value={String(w.props[opt] ?? (spec[opt]?.default ?? ''))}
                  onChange={(v) => editProp(w.path, opt, v)}
                />
              ));
            })()}
          </div>
        </>
      )}
      <div className="mt-3">
        <Button
          size="sm"
          variant="outline"
          onClick={async () => {
            const text = await exportProject();
            navigator.clipboard?.writeText(text).then(() => flash(`已复制 ${text.length} 字节`), () => flash(`导出 ${text.length} 字节`));
          }}
        >
          复制项目 .tcl
        </Button>
      </div>
    </div>
  );
}
