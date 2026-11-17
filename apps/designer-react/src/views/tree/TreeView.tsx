// views/tree/TreeView.tsx —— 对象树（选中 / 折叠 / 插入落点 / DnD）
import { useState } from 'react';
import { useDesigner, selectPath, insertAt, treeDrop } from '@/store/designer-store';
import type { WidgetNode } from '@/core/types';

const CONTAINERS = new Set(['Surface', 'Row', 'Column', 'Card', 'Tabs']);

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
  const insertKind = useDesigner((s) => s.insertKind);
  const [dragOver, setDragOver] = useState(false);
  const hasKids = node.children.length > 0;
  const shut = collapsed.has(node.path);

  return (
    <>
      <div
        className={'tree-row' + (selected === node.path ? ' on' : '') + (dragOver ? ' drag-over' : '')}
        style={{ paddingLeft: 8 + depth * 14 }}
        draggable={node.kind !== 'Surface'}
        onClick={(e) => {
          if ((e.target as HTMLElement).classList.contains('tree-caret') && hasKids) {
            onToggle(node.path);
            return;
          }
          // 插入模式：容器行 = 落点
          if (insertKind && CONTAINERS.has(node.kind)) {
            insertAt(node.path);
            return;
          }
          selectPath(node.path);
        }}
        onDragStart={(e) => {
          e.dataTransfer.effectAllowed = 'move';
          e.dataTransfer.setData('text/plain', node.path);
          e.dataTransfer.setData('application/x-rtcl-path', node.path);
        }}
        onDragOver={(e) => {
          if (!e.dataTransfer.types.includes('application/x-rtcl-path')) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = 'move';
          setDragOver(true);
        }}
        onDragLeave={() => setDragOver(false)}
        onDrop={(e) => {
          e.preventDefault();
          setDragOver(false);
          const from = e.dataTransfer.getData('application/x-rtcl-path');
          if (!from || from === node.path) return;
          if (CONTAINERS.has(node.kind)) {
            treeDrop(from, node.path, null);
          } else {
            const i = node.path.lastIndexOf('.');
            const parent = i <= 0 ? '' : node.path.slice(0, i);
            if (parent) treeDrop(from, parent, node.path);
          }
        }}
      >
        <span className={'tree-caret' + (hasKids ? '' : ' leaf') + (shut ? ' shut' : '')}>
          {hasKids ? '▾' : '•'}
        </span>
        <span className="tree-kind">{node.kind.toLowerCase()}</span>
        {node.origin === 'function' && (
          <span className="tree-fn" title={`函数生成（定义体行 ${node.bodyLine ?? '?'}）`}>ƒ</span>
        )}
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
