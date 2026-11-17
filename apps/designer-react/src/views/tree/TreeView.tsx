// views/tree/TreeView.tsx —— 对象树（R1 只读投影；R2 接命令 + DnD）
import { useState } from 'react';
import { useDesigner, selectPath } from '@/store/designer-store';
import type { WidgetNode } from '@/core/types';

function TreeRow({
  node,
  depth,
  collapsed,
  onToggle,
}: {
  node: WidgetNode;
  depth: number;
  collapsed: Set<string>;
  onToggle: (path: string) => void;
}) {
  const selected = useDesigner((s) => s.selected);
  const hasKids = node.children.length > 0;
  const shut = collapsed.has(node.path);
  return (
    <>
      <div
        className={'tree-row' + (selected === node.path ? ' on' : '')}
        style={{ paddingLeft: 8 + depth * 14 }}
        onClick={(e) => {
          if ((e.target as HTMLElement).classList.contains('tree-caret') && hasKids) {
            onToggle(node.path);
            return;
          }
          selectPath(node.path);
        }}
      >
        <span className={'tree-caret' + (hasKids ? '' : ' leaf') + (shut ? ' shut' : '')}>
          {hasKids ? '▾' : '•'}
        </span>
        <span className="tree-kind">{node.kind.toLowerCase()}</span>
        <span className="tree-name">{node.path}</span>
        {node.props.title ? <span className="tree-extra">{node.props.title}</span> : null}
      </div>
      {hasKids && !shut &&
        node.children.map((c) => (
          <TreeRow key={c.path} node={c} depth={depth + 1} collapsed={collapsed} onToggle={onToggle} />
        ))}
    </>
  );
}

export function TreeView() {
  const ir = useDesigner((s) => s.ir);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  if (!ir) return <div className="tl-note p-4">加载中…</div>;
  const roots = ir.widgets.filter((w) => !w.path.includes('.', 1));
  const toggle = (p: string) =>
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(p)) next.delete(p);
      else next.add(p);
      return next;
    });
  if (!roots.length) return <div className="tl-note p-4">空 IR——脚本 tab 里点「载入」</div>;
  return (
    <div className="flex-1 overflow-auto pb-3 pt-1">
      {roots.map((w) => (
        <TreeRow key={w.path} node={w} depth={0} collapsed={collapsed} onToggle={toggle} />
      ))}
    </div>
  );
}
