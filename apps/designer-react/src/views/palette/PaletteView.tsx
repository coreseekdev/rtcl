// views/palette/PaletteView.tsx —— 组件调色板（catalog kind 列表）
import { useDesigner } from '@/store/designer-store';

export function PaletteView() {
  const catalog = useDesigner((s) => s.catalog);
  if (!catalog) return <div className="tl-note p-4">catalog 加载中…</div>;
  return (
    <div className="flex-1 overflow-auto pb-3 pt-1">
      <div className="tl-note px-2.5 pb-1">点组件 → 画布点目标容器插入（R3 接线）</div>
      {Object.keys(catalog).map((kind) => (
        <div
          key={kind}
          className="flex h-[26px] cursor-pointer items-center gap-1.5 px-2.5 hover:bg-hover"
          onClick={() => console.info('[palette]', kind, '（R3 接线）')}
        >
          <span className="tree-kind">{kind.toLowerCase()}</span>
          <span className="text-[11px]">{kind}</span>
        </div>
      ))}
    </div>
  );
}
