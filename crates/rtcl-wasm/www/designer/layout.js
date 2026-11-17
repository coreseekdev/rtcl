// layout.js — 布局模式（底部 tab 1，docs/UI-DESIGNER.md §5）
//
// weight/gap 投影：选中容器 → 列出子项的 -weight（滑杆 0–5，语义 =
// 剩余空间争抢比例，UI-LAYOUT §3）+ 容器自身 -gap/-pad 输入。编辑走
// 与检视器同一通道（editProp → set op + 行表重写），画布即时生效。
// divider 拖拽是同一语义的指针形态，v1 用滑杆（headless 可验、语义
// 精确；拖拽交互随真实拉动再加）。

const MAXW = 5;

export function createLayout(container, ir, { editProp }) {
  function numInput(value, onCommit, { min = 0, max = 99, step = 1 } = {}) {
    const el = document.createElement('input');
    el.type = 'number';
    el.className = 'lay-num';
    el.min = String(min);
    el.max = String(max);
    el.step = String(step);
    el.value = value;
    el.addEventListener('change', () => onCommit(el.value));
    return el;
  }

  function render() {
    container.textContent = '';
    const w = ir.selected && ir.byPath.get(ir.selected);
    if (!w) {
      const hint = document.createElement('div');
      hint.className = 'tl-note';
      hint.textContent = '选中一个容器（surface/row/column/card）查看子项权重；weight = 剩余空间争抢比例';
      container.appendChild(hint);
      return;
    }
    // 容器自参（任何组件都可带 -weight；容器另有 -gap/-pad）
    const head = document.createElement('div');
    head.className = 'lay-head';
    const name = document.createElement('span');
    name.className = 'lay-path';
    name.textContent = w.path + ' · ' + w.kind;
    head.appendChild(name);
    const isContainer = ['Surface', 'Row', 'Column', 'Card', 'Tabs'].includes(w.kind);
    const selfWeight = w.props.weight ?? '0';
    head.appendChild(labeled('weight', numInput(selfWeight, (v) => editProp(w.path, 'weight', v), { max: MAXW, step: 0.5 })));
    if (isContainer) {
      head.appendChild(labeled('gap', numInput(w.props.gap ?? '0', (v) => editProp(w.path, 'gap', v))));
      head.appendChild(labeled('pad', numInput(w.props.pad ?? '0', (v) => editProp(w.path, 'pad', v))));
    }
    container.appendChild(head);

    // 子项权重条
    if (w.children.length) {
      const list = document.createElement('div');
      list.className = 'lay-list';
      for (const c of w.children) {
        const row = document.createElement('div');
        row.className = 'lay-row' + (ir.selected === c.path ? ' on' : '');
        const nm = document.createElement('span');
        nm.className = 'lay-child';
        nm.textContent = c.path;
        nm.addEventListener('click', () => ir.select(c.path));
        const slider = document.createElement('input');
        slider.type = 'range';
        slider.className = 'lay-slider';
        slider.min = '0';
        slider.max = String(MAXW);
        slider.step = '0.5';
        slider.value = String(Number(c.props.weight ?? 0));
        slider.addEventListener('change', () => {
          editProp(c.path, 'weight', slider.value);
        });
        const val = document.createElement('span');
        val.className = 'lay-val';
        val.textContent = slider.value;
        slider.addEventListener('input', () => { val.textContent = slider.value; });
        row.append(nm, slider, val);
        list.appendChild(row);
      }
      container.appendChild(list);
    } else {
      const note = document.createElement('div');
      note.className = 'tl-note';
      note.textContent = '该组件无子项';
      container.appendChild(note);
    }
  }

  function labeled(text, input) {
    const box = document.createElement('label');
    box.className = 'lay-field';
    const t = document.createElement('span');
    t.textContent = text;
    box.append(t, input);
    return box;
  }

  ir.on('records', render);
  ir.on('select', render);
  render();
}
