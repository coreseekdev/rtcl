// ir.js — 设计器 IR 模型层（docs/UI-DESIGNER.md §2/§5）
//
// 记录 = wasm design_load 的 JSON：{line,start,end,text,argv[]}，
// argv[0] = 命令名（如 ui::button）。分类：
//   create — ui::<kind> 路径 ?选项...?（入对象树/画布/检视器）
//   model  — ui::model <sub> <path> ?value?（数据通道，不进树）
//   on     — ui::on <路径> <事件> <动作>（EventEdge，D 棒连线画布用）
//   other  — 其余（proc/puts/set...）= CodeRegion（代码视图原样保留）
//
// 选中总线：ir.select(path) → 'select' 事件；树/代码/画布三视图各自
// 订阅（docs/UI-DESIGNER.md §5 投影分离，单一事实源在此）。

// ui:: 词表里"建结构"的命令面（catalog kind 池；palette/检视器数据源
// = ::ui::catalog_json，同 17 kind 的 CamelCase 形）。
const CREATE_KINDS = new Set([
  'surface', 'row', 'column', 'card', 'tabs', 'divider', 'text', 'image',
  'icon', 'button', 'field', 'checkbox', 'slider', 'choice', 'datetime',
  'table', 'chart', 'log', 'kv', 'tree', 'diff', 'confirm', 'form', 'trace',
]);

const kindOf = (cmd) => {
  if (!cmd.startsWith('ui::')) return null;
  const k = cmd.slice(4);
  return CREATE_KINDS.has(k) ? k[0].toUpperCase() + k.slice(1) : null;
};

export function parentPath(path) {
  const i = path.lastIndexOf('.');
  return i <= 0 ? '' : path.slice(0, i);
}

export function lineOfOffset(src, off) {
  let n = 1;
  for (let i = 0; i < off && i < src.length; i++) {
    if (src.charCodeAt(i) === 10) n++;
  }
  return n;
}

export function classify(argv) {
  const cmd = argv[0] ?? '';
  const kind = kindOf(cmd);
  if (kind) return { type: 'create', kind };
  if (cmd === 'ui::model') return { type: 'model' };
  if (cmd === 'ui::on') return { type: 'on' };
  return { type: 'other' };
}

// 记录的选项对（argv[2..] 的 -opt value 平摊；best-effort——Tcl 侧
// 词表才有真校验，这里只服务检视器初值/树标记）。
export function parseProps(argv) {
  const props = {};
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (typeof a === 'string' && a.startsWith('-') && a.length > 1) {
      const v = argv[i + 1];
      if (v !== undefined && !(typeof v === 'string' && v.startsWith('-') && v.length > 1)) {
        props[a.slice(1)] = v;
        i++;
      } else {
        props[a.slice(1)] = ''; // 布尔旗标式选项
      }
    }
  }
  return props;
}

// splice（D-M1 I1 的 JS 侧镜像）：span 排序 gap-slice，重叠/嵌套
// （命令替换内层分派）跳过；edits: Map<记录下标, 新文本>——被编辑
// 记录重新序列化，未触碰 span 原文切片（注释/空白全在 gap 里，
// 契约 §2 I2）。
export function splice(source, records, edits) {
  const idx = records.map((r, i) => i);
  idx.sort((a, b) => records[a].start - records[b].start || records[a].end - records[b].end);
  let out = '';
  let cursor = 0;
  for (const i of idx) {
    const r = records[i];
    const s = r.start, e = r.end;
    if (s < cursor || s >= e || e > source.length) continue;
    out += source.slice(cursor, s);
    out += edits && edits.has(i) ? edits.get(i) : source.slice(s, e);
    cursor = e;
  }
  out += source.slice(cursor);
  return out;
}

export function createIR() {
  const bus = new EventTarget();
  const ir = {
    source: '',
    records: [],
    widgets: [],       // {path,kind,props,rec,lineStart,lineEnd,children[]}
    byPath: new Map(),
    selected: null,

    on(type, fn) { bus.addEventListener(type, fn); },
    emit(type, detail) { bus.dispatchEvent(new CustomEvent(type, { detail })); },

    select(path) {
      this.selected = path;
      this.emit('select', path);
    },

    // design_load JSON → 记录 + widget 表。create 型按记录序入表
    // （append-only 纪律，契约 §2 I3：顺序即历史）。
    setFrom(json, source) {
      this.source = source;
      this.records = json;
      this.widgets = [];
      this.byPath = new Map();
      for (let i = 0; i < json.length; i++) {
        const rec = json[i];
        const cls = classify(rec.argv);
        rec.cls = cls.type;
        rec.kind = cls.kind ?? null;
        if (cls.type !== 'create') continue;
        const path = rec.argv[1];
        if (!path || typeof path !== 'string' || !path.startsWith('.')) continue;
        const w = {
          path,
          kind: cls.kind,
          props: parseProps(rec.argv),
          rec: i,
          lineStart: lineOfOffset(source, rec.start),
          lineEnd: lineOfOffset(source, Math.max(rec.start, rec.end - 1)),
          children: [],
        };
        this.widgets.push(w);
        this.byPath.set(path, w);
      }
      // 父子链接（按 IR 顺序；父未建容错跳过——UI-DSL 契约父必须先在）
      for (const w of this.widgets) {
        const p = this.byPath.get(parentPath(w.path));
        if (p && p !== w) p.children.push(w);
      }
      this.emit('records', this.widgets.length);
    },

    // 选中 widget 的所有记录行（本体的 + 子孙的——容器选中带全家）
    recordIndexesOf(path) {
      const out = [];
      const w = this.byPath.get(path);
      if (!w) return out;
      const walk = (n) => { out.push(n.rec); n.children.forEach(walk); };
      walk(w);
      return out;
    },
  };
  return ir;
}
