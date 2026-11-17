// wire.js — 事件连线画布（底部 tab 2，docs/UI-DESIGNER.md §6）
//
// 二部图：widget.event 列 × handler 列，SVG 贝塞尔连线。边源 =
// create 记录的 -command（内联） + ui::on 声明（事件表）。点边/点
// widget → 选中联动。添加边：选中组件 → 选事件名 + 填 handler →
// 追加 ui::on 行（行表 + Tcl 侧注册）。
//
// 事件名候选是 v1 静态表（catalog v2 的 events 声明落地后改为内省；
// UI-GENUI-PACKS §4 的 M14 件）。

const KIND_EVENTS = {
  Button: ['click'],
  Field: ['commit'],
  Checkbox: ['commit'],
  Table: ['rowclick'],
  Log: ['lineclick'],
  Tree: ['nodeclick'],
  Confirm: ['ok', 'cancel'],
  Form: ['commit'],
};

// handler 显示名：命名 proc 原样；内联脚本截断。
function handlerLabel(h) {
  const s = String(h).trim();
  return /^[A-Za-z_][\w:]*$/.test(s) ? s : s.replace(/\s+/g, ' ').slice(0, 24) + (s.length > 24 ? '…' : '');
}

export function createWire(container, ir, { execTcl, flash }) {
  let svgNS = 'http://www.w3.org/2000/svg';

  function render() {
    container.textContent = '';
    const edges = ir.edges();
    if (!edges.length && !ir.selected) {
      const hint = document.createElement('div');
      hint.className = 'tl-note';
      hint.textContent = '尚无事件边：选中组件后用下方表单添加（-command / ui::on），或载入带 -command 的模板';
      container.appendChild(hint);
    }

    // 二部图布局：左 widget 列 / 右 handler 列 / 中 SVG 连线
    const left = [...new Set(edges.map((e) => e.path + ' · ' + e.event))];
    const right = [...new Set(edges.map((e) => handlerLabel(e.handler)))];
    const graph = document.createElement('div');
    graph.className = 'wire-graph';
    const lcol = document.createElement('div');
    lcol.className = 'wire-col';
    const rcol = document.createElement('div');
    rcol.className = 'wire-col right';
    for (const l of left) {
      const n = document.createElement('div');
      n.className = 'wire-node';
      n.textContent = l;
      const path = l.split(' · ')[0];
      n.addEventListener('click', () => ir.select(path));
      lcol.appendChild(n);
    }
    for (const r of right) {
      const n = document.createElement('div');
      n.className = 'wire-node handler';
      n.textContent = r;
      rcol.appendChild(n);
    }
    const svg = document.createElementNS(svgNS, 'svg');
    svg.setAttribute('class', 'wire-svg');
    graph.append(lcol, svg, rcol);
    container.appendChild(graph);

    // 连线：节点坐标 = 列内序号 × 行高（CSS 固定 26px + 4px gap）
    const NODE_H = 30;
    const lIdx = new Map(left.map((l, i) => [l, i]));
    const rIdx = new Map(right.map((r, i) => [r, i]));
    for (const e of edges) {
      const li = lIdx.get(e.path + ' · ' + e.event);
      const ri = rIdx.get(handlerLabel(e.handler));
      if (li === undefined || ri === undefined) continue;
      const path = document.createElementNS(svgNS, 'path');
      const x1 = 0, y1 = li * NODE_H + NODE_H / 2;
      const x2 = 260, y2 = ri * NODE_H + NODE_H / 2;
      path.setAttribute('d', `M ${x1} ${y1} C ${x1 + 90} ${y1}, ${x2 - 90} ${y2}, ${x2} ${y2}`);
      path.setAttribute('class', 'wire-edge' + (ir.selected && e.path === ir.selected ? ' on' : ''));
      path.addEventListener('click', () => ir.select(e.path));
      svg.appendChild(path);
    }
    svg.setAttribute('width', '260');
    svg.setAttribute('height', String(Math.max(left.length, right.length, 1) * NODE_H));

    // 添加边表单（选中组件时）
    const w = ir.selected && ir.byPath.get(ir.selected);
    if (w) {
      const form = document.createElement('div');
      form.className = 'wire-form';
      const evSel = document.createElement('select');
      evSel.className = 'lay-num';
      const events = KIND_EVENTS[w.kind] ?? ['click'];
      for (const ev of events) {
        const o = document.createElement('option');
        o.value = ev;
        o.textContent = ev;
        evSel.appendChild(o);
      }
      const hIn = document.createElement('input');
      hIn.className = 'lay-num';
      hIn.placeholder = 'handler（proc 名或脚本）';
      const add = document.createElement('button');
      add.className = 'insp-btn';
      add.textContent = '+ 添加边';
      add.addEventListener('click', () => {
        const handler = hIn.value.trim();
        if (!handler) { flash('填 handler'); return; }
        const script = /^[A-Za-z_][\w:]*$/.test(handler) ? handler : '{' + handler + '}';
        // ui::on 声明边：行表追加 + Tcl 侧注册（runtime fire → ::ui::fire
        // → ::ui::handlers 查表）
        ir.snapshot();
        const argv = ['ui::on', w.path, evSel.value, handler];
        ir.appendRaw(argv, 'on');
        try { execTcl(`::ui::on ${w.path} ${evSel.value} ${script}`); } catch (e) { flash('注册失败: ' + (e && e.message || e)); }
        ir.emit('records', ir.widgets.length);
        flash(`已加边 ${w.path} · ${evSel.value} → ${handler}`);
      });
      form.append(evSel, hIn, add);
      container.appendChild(form);
    }
  }

  ir.on('records', render);
  ir.on('select', render);
  render();
}
