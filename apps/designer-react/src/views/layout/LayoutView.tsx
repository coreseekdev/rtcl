// views/layout/LayoutView.tsx —— 布局模式（weight/gap/pad 投影 + 编辑）
import { Input, Slider } from '@/ui/primitives';
import { useDesigner, editProp, selectPath, alignContainer } from '@/store/designer-store';

const CONTAINERS = new Set(['Surface', 'Row', 'Column', 'Card', 'Tabs']);

export function LayoutView() {
  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);
  const w = selected && ir ? ir.byPath.get(selected) : null;
  if (!w) {
    return <div className="tl-note">选中一个容器（surface/row/column/card）查看子项权重；weight = 剩余空间争抢比例</div>;
  }
  const isContainer = CONTAINERS.has(w.kind);
  return (
    <div>
      <div className="mb-2 flex flex-wrap items-center gap-3">
        <span className="font-mono text-[11px] font-semibold">{w.path} · {w.kind}</span>
        <label className="flex items-center gap-1 text-[10px] text-muted">
          weight
          <Input
            type="number"
            min={0}
            max={5}
            step={0.5}
            className="w-16"
            defaultValue={String(w.props.weight ?? '0')}
            onChange={(e) => editProp(w.path, 'weight', e.target.value)}
          />
        </label>
        {isContainer && (
          <>
            <label className="flex items-center gap-1 text-[10px] text-muted">
              gap
              <Input type="number" className="w-16" defaultValue={String(w.props.gap ?? '0')} onChange={(e) => editProp(w.path, 'gap', e.target.value)} />
            </label>
            <label className="flex items-center gap-1 text-[10px] text-muted">
              pad
              <Input type="number" className="w-16" defaultValue={String(w.props.pad ?? '0')} onChange={(e) => editProp(w.path, 'pad', e.target.value)} />
            </label>
          </>
        )}
      </div>
      {isContainer && (
        <div className="mb-2 flex flex-wrap items-center gap-2 border-b border-border pb-2">
          <span className="text-[10px] text-muted">主轴</span>
          {([
            ['start', '起'],
            ['center', '中'],
            ['end', '末'],
            ['between', '两端'],
          ] as const).map(([v, label]) => (
            <button
              key={v}
              className={'rounded-[10px] border px-2 py-0.5 text-[10px] ' + ((w.props.justify ?? 'start') === v ? 'border-primary bg-primary text-primary-foreground' : 'border-border-strong hover:bg-hover')}
              onClick={() => alignContainer({ justify: v })}
              title={`justify-content: ${v}`}
            >
              {label}
            </button>
          ))}
          <span className="ml-2 text-[10px] text-muted">交叉轴</span>
          {([
            ['start', '起'],
            ['center', '中'],
            ['end', '末'],
            ['stretch', '拉伸'],
          ] as const).map(([v, label]) => (
            <button
              key={v}
              className={'rounded-[10px] border px-2 py-0.5 text-[10px] ' + ((w.props.items ?? 'stretch') === v ? 'border-primary bg-primary text-primary-foreground' : 'border-border-strong hover:bg-hover')}
              onClick={() => alignContainer({ items: v })}
              title={`align-items: ${v}`}
            >
              {label}
            </button>
          ))}
        </div>
      )}
      {w.children.length ? (
        <div className="flex flex-col gap-1">
          {w.children.map((c) => (
            <div key={c.path} className={'flex h-[26px] items-center gap-2.5 rounded-md px-1.5' + (selected === c.path ? ' bg-hl' : '')}>
              <span
                className="w-[240px] shrink-0 cursor-pointer overflow-hidden text-ellipsis whitespace-nowrap font-mono text-[11px] hover:underline"
                onClick={() => selectPath(c.path)}
              >
                {c.path}
              </span>
              <Slider
                min={0}
                max={5}
                step={0.5}
                defaultValue={String(Number(c.props.weight ?? 0))}
                onChange={(e) => editProp(c.path, 'weight', e.target.value)}
                className="max-w-[320px]"
              />
              <span className="w-6 text-right font-mono text-[10px] text-muted">{String(c.props.weight ?? '0')}</span>
            </div>
          ))}
        </div>
      ) : (
        <div className="tl-note">该组件无子项</div>
      )}
    </div>
  );
}
