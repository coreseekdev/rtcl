// views/palette/PaletteView.tsx —— 组件调色板（SVG 预览 + 搜索；点 kind → 插入模式）
import { useState } from 'react';
import { useDesigner, beginInsert, createSurface } from '@/store/designer-store';
import { WidgetPreview } from '@/views/preview/WidgetPreview';

export function PaletteView() {
  const catalog = useDesigner((s) => s.catalog);
  const insertKind = useDesigner((s) => s.insertKind);
  const [q, setQ] = useState('');
  if (!catalog) return <div className="tl-note p-4">catalog 加载中…</div>;
  const kinds = Object.keys(catalog).filter((k) => k.toLowerCase().includes(q.toLowerCase()));
  return (
    <div className="pal-view">
      <div className="pal-head">
        <input
          value={q}
          placeholder="搜索组件…"
          onChange={(e) => setQ(e.target.value)}
        />
        <div className="tl-note">点组件 → 画布点目标容器插入（Esc 取消）</div>
      </div>
      <div className="pal-grid">
        {kinds.map((kind) => (
          <button
            key={kind}
            className={'pal-card' + (insertKind === kind ? ' on' : '')}
            title={`${kind}：点击${kind === 'Surface' ? '新建窗体' : '进入插入模式'}`}
            onClick={() => {
              if (kind === 'Surface') {
                createSurface();
                return;
              }
              beginInsert(kind);
            }}
          >
            <WidgetPreview kind={kind} />
            <span className="pal-name">{kind}</span>
          </button>
        ))}
      </div>
    </div>
  );
}
