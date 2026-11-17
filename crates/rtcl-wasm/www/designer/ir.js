// ir.js — 设计器 IR 模型层（docs/UI-DESIGNER.md §2/§5）
//
// 记录 = wasm design_load 的 JSON：{line,start,end,text,argv[]}，
// argv[0] = 命令名（如 ui::button）。分类：
//   create — ui::<kind> 路径 ?选项...?（入对象树/画布/检视器）
//   model  — ui::model <sub> <path> ?value?（数据通道，不进树）
//   on     — ui::on <路径> <事件> <动作>（EventEdge，D 棒连线画布用）
//   other  — 其余（proc/puts/set...）= CodeRegion（代码视图原样保留）
//
// **行表编辑模型（D-M3）**：源文本持为 lines[]（split('\n')，含末尾
// 空行），每条记录绑定行区间 [lineStart, lineEnd]。编辑只重写触碰
// 记录的行（I2：splice per-node 重序列化），其余行原文保留；导出 =
// lines.join('\n')——无编辑 load→save 字节恒等（I1），编辑后的
// 注释/空白/未触碰行全在行表里原样存活。
//
// 选中总线：ir.select(path) → 'select' 事件；树/代码/画布三视图各自
// 订阅（§5 投影分离，单一事实源在此）。

// ui:: 词表里"建结构"的命令面（palette/检视器 schema 数据源 =
// ::ui::catalog_json，同 17 kind 的 CamelCase 形）。
const CREATE_KINDS = new Set([
  'surface', 'row', 'column', 'card', 'tabs', 'divider', 'text', 'image',
  'icon', 'button', 'field', 'checkbox', 'slider', 'choice', 'datetime',
  'table', 'chart', 'log', 'kv', 'tree', 'diff', 'confirm', 'form', 'trace',
]);

// 容器型 kind（插入模式的合法落点；画布点击时向上找最近容器）。
export const CONTAINER_KINDS = new Set(['Surface', 'Row', 'Column', 'Card', 'Tabs']);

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

// capture 的 span 是 UTF-8 字节偏移（Rust &str 语义）；JS 字符串索引
// 是 UTF-16 code unit——中文每字多 2 字节，直接混用会随文本漂移
// （D-M4 容器重排实锤：sentry 模板注释中文多，行号累计错位）。
// 换算：按 code point 的 UTF-8 编码长度推进。
export function utf8ByteToCharIndex(src, byteOff) {
  let bytes = 0, i = 0;
  while (i < src.length && bytes < byteOff) {
    const cp = src.codePointAt(i);
    bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    i += cp > 0xffff ? 2 : 1;   // 代理对 = 2 code units
  }
  return i;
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

// 词值序列化：裸词安全字符直写；其余双引号词四替换（\\ \" $ [，
// docs/UI-DSL.md §8.19 无损；多行脚本在引号词里也合法）。
export function quoteWord(s) {
  const v = String(s);
  if (v !== '' && /^[A-Za-z0-9_.:/%+-]+$/.test(v)) return v;
  return '"' + v
    .replace(/\\/g, '\\\\').replace(/"/g, '\\"')
    .replace(/\$/g, '\\$').replace(/\[/g, '\\[') + '"';
}

// 源选项 props → runtime op props（契约：docs/UI-DSL.md §3 / ui.tcl
// _props_json）。差异点（D-M4 重放静默炸实锤）：
//   - 模型绑定：源选项 -path，op 键是 **bind**（字符串）
//   - json 型（vegalite/schema/preview）：op 携带**已解析值**，不是 JSON 串
//   - list 型（columns/keys）：op 携带数组
//   - rowactions 走 op.events 通道（v1 重放略，行为缺失可接受）
export function toRuntimeProps(props) {
  const out = {};
  for (const [k, v] of Object.entries(props)) {
    if (k === 'path') { out.bind = v; continue; }
    if (k === 'vegalite' || k === 'schema' || k === 'preview') {
      try { out[k] = typeof v === 'string' ? JSON.parse(v) : v; } catch { out[k] = v; }
      continue;
    }
    if (k === 'columns' || k === 'keys') {
      out[k] = Array.isArray(v) ? v : String(v).split(/\s+/).filter(Boolean);
      continue;
    }
    if (k === 'rowactions') continue;
    out[k] = v;
  }
  return out;
}

// argv → 单行命令文本（编辑后重序列化用）。
export function argvToText(argv) {
  return argv.map(quoteWord).join(' ');
}

// splice v0 兼容导出（设计器行表模型下不主用；保留给纯 span 场景）。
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
    lines: [],         // 源文本行表（含末尾空行）；导出 = join('\n')
    records: [],
    widgets: [],       // {path,kind,props,recIdx,children[]}
    byPath: new Map(),
    selected: null,
    undoStack: [],     // {lines 快照副本}
    redoStack: [],

    on(type, fn) { bus.addEventListener(type, fn); },
    emit(type, detail) { bus.dispatchEvent(new CustomEvent(type, { detail })); },

    select(path) {
      this.selected = path;
      this.emit('select', path);
    },

    // design_load JSON → 行表 + 记录 + widget 表。记录 span → 行区间
    // （一次映射；此后全部行表编辑，字节 span 不再消费）。
    setFrom(json, source) {
      this.source = source;
      this.lines = source.split('\n');
      this.records = json;
      this.widgets = [];
      this.byPath = new Map();
      this.undoStack = [];
      this.redoStack = [];
      for (let i = 0; i < json.length; i++) {
        const rec = json[i];
        const cls = classify(rec.argv);
        rec.cls = cls.type;
        rec.kind = cls.kind ?? null;
        // capture 的命令 span 尾部可能吞到行终止符（VM site/AST 两路
        // 皆有）——行表模型的行数以文本实数推导，不信 end 偏移
        // （D-M3 重排吃行 bug 实锤：单行命令曾被算成 3 行区间）。
        rec.text = (rec.text ?? '').replace(/\n+$/, '');
        rec.lineStart = lineOfOffset(source, utf8ByteToCharIndex(source, rec.start));
        rec.lineEnd = rec.lineStart + rec.text.split('\n').length - 1;
        if (cls.type !== 'create') continue;
        const path = rec.argv[1];
        if (!path || typeof path !== 'string' || !path.startsWith('.')) continue;
        const w = {
          path,
          kind: cls.kind,
          props: parseProps(rec.argv),
          recIdx: i,
          children: [],
        };
        this.widgets.push(w);
        this.byPath.set(path, w);
      }
      for (const w of this.widgets) {
        const p = this.byPath.get(parentPath(w.path));
        if (p && p !== w) p.children.push(w);
      }
      this.emit('records', this.widgets.length);
    },

    serialize() { return this.lines.join('\n'); },

    // ── 行表编辑基元 ────────────────────────────────────────────
    // 行区间 [a, b]（含端点，**1-based** 行号，与 code 视图同基准）
    // 替换为 texts[]；其后所有记录的行号平移。
    spliceLines(a, b, texts) {
      const delta = texts.length - (b - a + 1);
      this.lines.splice(a - 1, b - a + 1, ...texts);
      for (const rec of this.records) {
        if (rec.lineStart > b) { rec.lineStart += delta; rec.lineEnd += delta; }
      }
    },

    // 快照（编辑前调；≤50 步，studio 同款）。恢复 = 全量重投影
    // （stage.load——正确性优先，delta 折叠是契约 §2.6 后续优化）。
    snapshot() {
      this.undoStack.push({ lines: this.lines.slice() });
      if (this.undoStack.length > 50) this.undoStack.shift();
      this.redoStack.length = 0;
    },
    canUndo() { return this.undoStack.length > 0; },
    canRedo() { return this.redoStack.length > 0; },
    undo() {
      if (!this.undoStack.length) return null;
      this.redoStack.push({ lines: this.lines.slice() });
      const snap = this.undoStack.pop();
      return snap.lines;
    },
    redo() {
      if (!this.redoStack.length) return null;
      this.undoStack.push({ lines: this.lines.slice() });
      const snap = this.redoStack.pop();
      return snap.lines;
    },

    // ── 编辑操作（调用方负责 stage.apply 活体 op；这里管 IR/行表）──

    // configure：记录 argv 原位改值（缺则追加），重写该记录行。
    setProp(path, opt, value) {
      const w = this.byPath.get(path);
      if (!w) return;
      const rec = this.records[w.recIdx];
      const argv = rec.argv.slice();
      let j = -1;
      for (let i = 2; i < argv.length; i += 2) {
        if (argv[i] === '-' + opt) { j = i; break; }
      }
      if (j >= 0) argv[j + 1] = value;
      else argv.push('-' + opt, value);
      w.props[opt] = value;
      rec.argv = argv;
      const text = argvToText(argv);
      this.spliceLines(rec.lineStart, rec.lineEnd, [text]);
      rec.text = text;
      rec.lineEnd = rec.lineStart;
      // 子孙记录行号随平移已由 spliceLines 维护；widget 行缓存无
      this.emit('records', this.widgets.length);
    },

    // 通用行追加（create/on/model 皆走这里）；返回记录下标。
    appendRaw(argv, cls = 'other') {
      const text = argvToText(argv);
      const lineStart = this.lines.length + 1;   // 1-based（追加到末行）
      const rec = {
        line: lineStart,
        start: 0, end: 0,            // 字节 span 行表模型下不再消费
        text,
        argv,
        cls,
        kind: kindOf(argv[0]),
        lineStart,
        lineEnd: lineStart,
      };
      this.lines.push(text);
      this.records.push(rec);
      return this.records.length - 1;
    },

    // 新增组件：通用行追加 + widget 表注册。
    appendWidget(argv) {
      const recIdx = this.appendRaw(argv, 'create');
      const rec = this.records[recIdx];
      const path = argv[1];
      const w = {
        path,
        kind: rec.kind,
        props: parseProps(argv),
        recIdx,
        children: [],
      };
      this.widgets.push(w);
      this.byPath.set(path, w);
      const p = this.byPath.get(parentPath(path));
      if (p && p !== w) p.children.push(w);
      this.emit('records', this.widgets.length);
      return w;
    },

    // 事件边枚举（D-M5 连线画布）：-command 内联边 + ui::on 声明边。
    // handler = 脚本原文（命名 proc 显示为 proc 名，内联脚本截断显示）。
    edges() {
      const out = [];
      for (const w of this.widgets) {
        const c = w.props.command;
        if (c !== undefined && c !== '') {
          out.push({ path: w.path, event: 'command', handler: String(c) });
        }
      }
      for (const rec of this.records) {
        if (rec.cls === 'on' && rec.argv.length >= 4) {
          out.push({ path: rec.argv[1], event: rec.argv[2], handler: rec.argv[3] });
        }
      }
      return out;
    },

    // 删除：记录行区间移除（墓碑语义——历史在 transcript，行表即成果）；
    // 子孙记录一并删。返回被删 widget（调用方已先 stage.apply delete）。
    deleteWidget(path) {
      const w = this.byPath.get(path);
      if (!w) return null;
      const doomed = [w, ...this.collectDescendants(w)];
      const idxs = doomed.map((d) => d.recIdx).sort((a, b) => a - b);
      // 行区间从后往前删（避免行号漂移）
      for (const ri of idxs.slice().reverse()) {
        const rec = this.records[ri];
        this.spliceLines(rec.lineStart, rec.lineEnd, []);
        this.records.splice(ri, 1);
      }
      for (const d of doomed) {
        this.widgets.splice(this.widgets.indexOf(d), 1);
        this.byPath.delete(d.path);
        const p = this.byPath.get(parentPath(d.path));
        if (p) p.children = p.children.filter((c) => c !== d);
      }
      // 重排 recIdx（records 已 splice，索引前移）
      for (let i = 0; i < this.records.length; i++) {
        const w2 = this.byPath.get(this.records[i].argv?.[1]);
        if (w2 && this.records[i].cls === 'create') w2.recIdx = i;
      }
      if (doomed.some((d) => d.path === this.selected)) this.select(null);
      this.emit('records', this.widgets.length);
      return w;
    },

    collectDescendants(w) {
      const out = [];
      const walk = (n) => { n.children.forEach((c) => { out.push(c); walk(c); }); };
      walk(w);
      return out;
    },

    // 全量重贴行区间：records 数组序 = 文档序；顺序扫描 lines 匹配
    // 每条记录首行（单调游标，重复文本按序命中；gap 自动跳过）。
    // reparent 后统一对账（行块搬运后区间全乱，全量重算最稳）。
    reindexAll() {
      let cursor = 0;
      for (const rec of this.records) {
        const parts = (rec.text ?? '').split('\n');
        let ln = cursor;
        while (ln < this.lines.length && this.lines[ln] !== parts[0]) ln++;
        if (ln >= this.lines.length) continue;   // 兜底：保持原位
        rec.lineStart = ln + 1;
        rec.lineEnd = ln + parts.length;
        cursor = rec.lineEnd;
      }
    },

    // 跨父移动（树 DnD）：子树行块搬到 newParent 下，**路径整树重命名**
    // （Tk 语义：路径即层级——.s.body.info 移入 .s.head 变 .s.head.info）。
    // beforePath 为空 = 追加到 newParent 子树末尾；否则插到该兄弟前。
    // 返回 { parent, before, nodes }（nodes = 新路径的 DFS 列表，供 DOM
    // 重放）；失败返回 null。
    reparent(path, newParentPath, beforePath) {
      const w = this.byPath.get(path);
      const np = this.byPath.get(newParentPath);
      if (!w || !np) return null;
      if (w.kind === 'Surface') return null;              // 根窗体不搬
      if (!CONTAINER_KINDS.has(np.kind)) return null;     // 只能落容器
      // 环检测：newParent 不得在 w 子树内
      let cur = np;
      while (cur) {
        if (cur === w) return null;
        cur = this.byPath.get(parentPath(cur.path));
      }
      if (beforePath === path) return null;
      const bt = beforePath ? this.byPath.get(beforePath) : null;
      if (beforePath && !bt) return null;
      const brObj = bt ? this.records[bt.recIdx] : null;
      // 先摘链：同父追加时 npDescRecs 不得包含自身子树
      const op = this.byPath.get(parentPath(path));
      if (op) op.children = op.children.filter((c) => c !== w);
      const npDescRecs = this.collectDescendants(np).map((d) => this.records[d.recIdx]);
      const npRec = this.records[np.recIdx];
      // 提取子树块与记录（旧路径快照）
      const rng = this.subtreeRange(path);
      const block = this.lines.slice(rng.a - 1, rng.b);
      const sub = [w, ...this.collectDescendants(w)];
      const oldPaths = sub.map((d) => d.path);
      const subRecs = sub.map((d) => this.records[d.recIdx]);
      if (brObj && subRecs.includes(brObj)) return null;  // 不能插到自己子树前
      // 移除块 + 记录
      this.lines.splice(rng.a - 1, rng.b - rng.a + 1);
      for (const r of [...subRecs].sort((a, b) => this.records.indexOf(b) - this.records.indexOf(a))) {
        this.records.splice(this.records.indexOf(r), 1);
      }
      this.reindexAll();                                   // 剩余记录重贴
      // 插入行位 / records 插入位
      let insertLine, insertRecIdx;
      if (brObj) {
        insertLine = brObj.lineStart - 1;
        insertRecIdx = this.records.indexOf(brObj);
      } else if (npDescRecs.length) {
        const last = npDescRecs.reduce((a, b) =>
          (this.records.indexOf(a) > this.records.indexOf(b) ? a : b));
        insertLine = last.lineEnd;
        insertRecIdx = this.records.indexOf(last) + 1;
      } else {
        insertLine = npRec.lineEnd;
        insertRecIdx = this.records.indexOf(npRec) + 1;
      }
      this.lines.splice(insertLine, 0, ...block);
      this.records.splice(insertRecIdx, 0, ...subRecs);
      this.reindexAll();
      // 路径重命名：新前缀 = newParent + 旧末段（冲突加序号）
      const seg = path.slice(path.lastIndexOf('.') + 1);
      let newPath = np.path + '.' + seg;
      let n = 1;
      // 冲突检测排除自身旧路径（同父 before 移动时 newPath === path）
      while (this.byPath.has(newPath) && newPath !== path) {
        n++;
        newPath = np.path + '.' + seg + n;
      }
      const rename = (oldP) => (oldP === path ? newPath : newPath + oldP.slice(path.length));
      const renamed = [];
      for (let i = 0; i < sub.length; i++) {
        const d = sub[i];
        // recIdx 在 records 重排后失效——按 argv[1] 反查记录对象
        const rec = this.records.find((r) => r.cls === 'create' && r.argv?.[1] === oldPaths[i]);
        const nP = rename(oldPaths[i]);
        if (rec && rec.argv[1] === oldPaths[i]) {
          rec.argv[1] = nP;
          rec.text = argvToText(rec.argv);
          this.lines.splice(rec.lineStart - 1, rec.lineEnd - rec.lineStart + 1, ...rec.text.split('\n'));
        }
        this.byPath.delete(d.path);
        d.path = nP;
        this.byPath.set(nP, d);
        renamed.push({ path: nP, kind: d.kind, props: { ...d.props } });
      }
      this.reindexAll();
      // 树链接：挂到新父（before 定位兄弟序；旧父已摘链）
      if (brObj) {
        const bi = np.children.findIndex((c) => c.path === beforePath);
        np.children.splice(bi < 0 ? np.children.length : bi, 0, w);
      } else {
        np.children.push(w);
      }
      // recIdx 全量重建
      for (let i = 0; i < this.records.length; i++) {
        const rec = this.records[i];
        if (rec.cls === 'create' && rec.argv?.[1]) {
          const ww = this.byPath.get(rec.argv[1]);
          if (ww) ww.recIdx = i;
        }
      }
      // 选中跟随新路径
      if (this.selected && this.selected.startsWith(path)) {
        this.selected = rename(this.selected);
      }
      this.emit('records', this.widgets.length);
      return { parent: np.path, before: brObj ? beforePath : null, nodes: renamed, root: newPath };
    },

    // 子树行区间：容器重排用——本体 + 全部子孙记录的最小连续行块。
    subtreeRange(path) {
      const w = this.byPath.get(path);
      if (!w) return null;
      const recs = [w, ...this.collectDescendants(w)]
        .map((d) => this.records[d.recIdx]).filter(Boolean);
      let a = Infinity, b = -Infinity;
      for (const r of recs) { a = Math.min(a, r.lineStart); b = Math.max(b, r.lineEnd); }
      return { a, b };
    },

    // 重排（兄弟序，容器含子树）：两块行块对调，**gap 原文保留**——
    // [A][G][B] → [B][G][A]（兄弟间的注释/空行不丢，随 gap 留在原位）。
    // 调用方负责 DOM 侧重放（子树 delete+create，runtime 无 move op）。
    moveBlock(path, dir) {
      const w = this.byPath.get(path);
      const p = w && this.byPath.get(parentPath(path));
      if (!w || !p) return false;                 // 根 surface 不重排
      const sibs = p.children;
      const i = sibs.indexOf(w);
      const j = i + (dir === 'up' ? -1 : 1);
      if (j < 0 || j >= sibs.length) return false;
      const other = sibs[j];
      const rw = this.subtreeRange(path);
      const ro = this.subtreeRange(other.path);
      if (!rw || !ro) return false;
      const [first, second] = rw.a < ro.a ? [rw, ro] : [ro, rw];
      const A = this.lines.slice(first.a - 1, first.b);
      const G = this.lines.slice(first.b, second.a - 1);
      const B = this.lines.slice(second.a - 1, second.b);
      this.spliceLines(first.a, second.b, [...B, ...G, ...A]);
      // 两块子树记录显式重贴（块内偏移守恒；gap 内无记录）
      const firstRecs = this.records.filter((r) => r.lineStart >= first.a && r.lineStart <= first.b);
      const secondRecs = this.records.filter((r) => r.lineStart >= second.a && r.lineStart <= second.b);
      const shiftFirst = B.length + G.length;   // A 块右移到 gap 之后
      const shiftSecond = first.a - second.a;   // B 块左移到原 A 位置
      for (const r of firstRecs) { r.lineStart += shiftFirst; r.lineEnd += shiftFirst; }
      for (const r of secondRecs) { r.lineStart += shiftSecond; r.lineEnd += shiftSecond; }
      // 树序互换
      sibs[i] = other; sibs[j] = w;
      this.emit('records', this.widgets.length);
      return true;
    },

    // 选中 widget 的所有记录行（本体的 + 子孙的）
    recordIndexesOf(path) {
      const out = [];
      const w = this.byPath.get(path);
      if (!w) return out;
      const walk = (n) => { out.push(n.recIdx); n.children.forEach(walk); };
      walk(w);
      return out;
    },

    // copy-as-command：选中组件的当前命令文本
    commandOf(path) {
      const w = this.byPath.get(path);
      return w ? this.records[w.recIdx].text : '';
    },
  };
  return ir;
}
