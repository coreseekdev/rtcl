// tree.js — 对象树（左栏 tab「结构」）：IR widget 表的 path 树投影
// （docs/UI-DESIGNER.md §5）。行样式对齐 studio 图层树；选中 ↔ 总线。

export function createTree(container, ir) {
  const collapsed = new Set();   // 折叠的 path
  const pathByRow = new Map();   // row 元素 → path（事件委托反查）

  const esc = (s) => String(s).replace(/[&<>"]/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

  function render() {
    pathByRow.clear();
    container.textContent = '';
    // 只画根级（path 单段，如 .s）；子孙随折叠态展开
    const roots = ir.widgets.filter((w) => !w.path.includes('.', 1));
    const draw = (w, depth) => {
      const hasKids = w.children.length > 0;
      const row = document.createElement('div');
      row.className = 'tree-row' + (ir.selected === w.path ? ' on' : '');
      row.style.paddingLeft = (8 + depth * 14) + 'px';
      const caret = document.createElement('span');
      caret.className = 'tree-caret' + (hasKids ? '' : ' leaf') +
        (collapsed.has(w.path) ? ' shut' : '');
      caret.textContent = hasKids ? '▾' : '•';
      row.appendChild(caret);
      const kind = document.createElement('span');
      kind.className = 'tree-kind';
      kind.textContent = w.kind.toLowerCase();
      row.appendChild(kind);
      const name = document.createElement('span');
      name.className = 'tree-name';
      name.textContent = w.path;
      row.appendChild(name);
      if (w.props.title !== undefined && w.props.title !== '') {
        const t = document.createElement('span');
        t.className = 'tree-extra';
        t.textContent = esc(String(w.props.title));
        row.appendChild(t);
      }
      container.appendChild(row);
      pathByRow.set(row, w.path);
      if (hasKids && !collapsed.has(w.path)) {
        for (const c of w.children) draw(c, depth + 1);
      }
    };
    for (const w of roots) draw(w, 0);
    if (!ir.widgets.length) {
      const empty = document.createElement('div');
      empty.className = 'tab-note';
      empty.textContent = '空 IR——脚本 tab 里点「载入」';
      container.appendChild(empty);
    }
  }

  // 插入模式：容器行可当落点（画布空容器难点时的兜底通道）。
  let insertKind = null;
  ir.on('insertmode', (ev) => { insertKind = ev.detail; });

  container.addEventListener('click', (ev) => {
    const row = ev.target.closest('.tree-row');
    if (!row) return;
    const path = pathByRow.get(row);
    const w = ir.byPath.get(path);
    // 点折叠箭头只折叠；点行本体选中
    if (ev.target.classList.contains('tree-caret') && w.children.length) {
      collapsed.has(path) ? collapsed.delete(path) : collapsed.add(path);
      render();
      return;
    }
    if (insertKind) {
      const CONTAINERS = new Set(['Surface', 'Row', 'Column', 'Card', 'Tabs']);
      if (CONTAINERS.has(w.kind)) {
        ir.emit('insert-target', path);
        return;
      }
    }
    ir.select(path);
  });

  ir.on('records', render);
  ir.on('select', (ev) => {
    const path = ev.detail;
    for (const [row, p] of pathByRow) row.classList.toggle('on', p === path);
    const row = [...pathByRow.entries()].find(([, p]) => p === path)?.[0];
    row?.scrollIntoView({ block: 'nearest' });
    // 跨折叠层级选中：展开祖先链
    if (path) {
      let changed = false;
      let cur = ir.byPath.get(path);
      while (cur) {
        const pp = cur.path.slice(0, cur.path.lastIndexOf('.'));
        const pw = ir.byPath.get(pp);
        if (pw && collapsed.has(pp)) { collapsed.delete(pp); changed = true; }
        cur = pw;
        if (!pp) break;
      }
      if (changed) render();
    }
  });
  render();
}
