// code.js — 代码视图（左栏 tab「代码」）：源文本 + 行号 + span 联动
// （docs/UI-DESIGNER.md §5）。studio 代码视图同款：选中元素对应命令
// 高亮并滚动、点击代码行反向选中。着色 v1 简做（注释/命令名/选项/
// 字符串四色，无外部库）。

import { lineOfOffset } from './ir.js';

const esc = (s) => String(s).replace(/[&<>]/g,
  (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));

// 行级轻着色：注释灰斜体；ui:: 命令名加粗；-opt 蓝；引号串绿。
function tint(line) {
  let s = esc(line);
  if (/^\s*#/.test(line)) return `<span class="c-com">${s}</span>`;
  s = s.replace(/"([^"]*)"/g, '<span class="c-str">"$1"</span>');
  s = s.replace(/(^|\s)(ui::[a-z]+)/g, '$1<span class="c-cmd">$2</span>');
  s = s.replace(/(^|\s)(-[a-z]+)/g, '$1<span class="c-opt">$2</span>');
  return s;
}

export function createCode(container, ir) {
  let lineEls = [];        // 行号 → 行 DOM（高亮/滚动用）
  const rowsByPath = new Map();   // path → [行 DOM]（选中高亮）

  function render() {
    container.textContent = '';
    lineEls = [];
    rowsByPath.clear();
    // 活行表（ir.lines 随编辑更新）；ir.source 是载入快照，勿用
    const lines = ir.lines;
    const nPad = String(lines.length).length;
    for (let i = 0; i < lines.length; i++) {
      const row = document.createElement('div');
      row.className = 'code-row';
      row.dataset.line = i + 1;
      const no = document.createElement('span');
      no.className = 'code-no';
      no.textContent = String(i + 1).padStart(nPad, ' ');
      const tx = document.createElement('span');
      tx.className = 'code-tx';
      tx.innerHTML = tint(lines[i]) || '&nbsp;';
      row.append(no, tx);
      container.appendChild(row);
      lineEls.push(row);
    }
    // create 记录 → 行区间索引（点击反向选中 + 选中高亮）
    for (const w of ir.widgets) {
      const rec = ir.records[w.recIdx];
      if (!rec) continue;
      const rows = [];
      for (let ln = rec.lineStart; ln <= rec.lineEnd && ln <= lineEls.length; ln++) {
        rows.push(lineEls[ln - 1]);
      }
      rowsByPath.set(w.path, rows);
    }
  }

  container.addEventListener('click', (ev) => {
    const row = ev.target.closest('.code-row');
    if (!row) return;
    const ln = +row.dataset.line;
    // 该行上有 create 记录（含多行 braced 起始）→ 反向选中第一个
    const hit = ir.widgets.find((w) => {
      const rec = ir.records[w.recIdx];
      return rec && ln >= rec.lineStart && ln <= rec.lineEnd;
    });
    ir.select(hit ? hit.path : null);
  });

  ir.on('records', render);
  ir.on('select', (ev) => {
    const path = ev.detail;
    for (const rows of rowsByPath.values()) {
      for (const r of rows) r.classList.remove('on');
    }
    if (!path) return;
    const rows = rowsByPath.get(path);
    if (rows?.length) {
      rows.forEach((r) => r.classList.add('on'));
      rows[0].scrollIntoView({ block: 'nearest' });
    }
  });
  render();
}
