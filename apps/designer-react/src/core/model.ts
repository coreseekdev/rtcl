// core/model.ts —— 设计器 Model（CQRS 写侧唯一事实源）
//
// 行表模型移植自旧版 ir.js（已验证语义）：源 = lines[]，记录绑定行
// 区间；编辑只重写触碰记录的行（I2），导出 = join('\n')（I1 无编辑
// 恒等）。纯 TS：零 DOM / React / wasm 依赖，vitest 可测。

import {
  buildWidgets,
  classify,
  collectEdges,
  parentPath,
  parseProps,
  parseIR,
  type ParsedIR,
} from './ir-parse';
import type { IRRecord, WidgetKind, WidgetNode } from './types';

export interface ModelView extends ParsedIR {}

/** 词值序列化：裸词安全字符直写；其余双引号词四替换（§8.19 无损）。 */
export function quoteWord(s: string): string {
  const v = String(s);
  if (v !== '' && /^[A-Za-z0-9_.:/%+-]+$/.test(v)) return v;
  return '"' + v
    .replace(/\\/g, '\\\\')
    .replace(/"/g, '\\"')
    .replace(/\$/g, '\\$')
    .replace(/\[/g, '\\[') + '"';
}

export function argvToText(argv: string[]): string {
  return argv.map(quoteWord).join(' ');
}

/** 源选项 props → runtime op props（契约：ui.tcl _props_json）。 */
export function toRuntimeProps(props: Record<string, string>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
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
    if (k === 'rowactions') continue;   // op.events 通道（重放略）
    out[k] = v;
  }
  return out;
}

const MAX_UNDO = 50;

export interface ModelSnapshot {
  lines: string[];
  records: IRRecord[];
  expanded: IRRecord[];
}

export class Model {
  source = '';
  lines: string[] = [];
  records: IRRecord[] = [];
  /** 函数展开记录（实例来源；不进行表） */
  expanded: IRRecord[] = [];
  widgets: WidgetNode[] = [];
  byPath = new Map<string, WidgetNode>();
  selected: string | null = null;

  private undoStack: ModelSnapshot[] = [];
  private redoStack: ModelSnapshot[] = [];

  /** design_load 记录 + 源文本 → 行表模型（载入即检查点）。 */
  load(json: IRRecord[], source: string): void {
    const parsed = parseIR(json, source);
    this.source = source;
    this.lines = parsed.lines;
    this.records = parsed.records;
    this.expanded = parsed.expanded;
    this.widgets = parsed.widgets;
    this.byPath = parsed.byPath;
    this.selected = null;
    this.undoStack = [];
    this.redoStack = [];
  }

  view(): ModelView {
    return {
      lines: this.lines,
      records: this.records,
      widgets: this.widgets,
      byPath: this.byPath,
      expanded: this.expanded,
    };
  }

  serialize(): string {
    return this.lines.join('\n');
  }

  select(path: string | null): void {
    this.selected = path;
  }

  // ── undo/redo（行表 + 记录深拷贝快照，≤50 步） ─────────────────
  private takeSnapshot(): ModelSnapshot {
    return {
      lines: this.lines.slice(),
      records: this.records.map((r) => ({ ...r, argv: r.argv.slice() })),
      expanded: this.expanded.map((r) => ({ ...r, argv: r.argv.slice() })),
    };
  }

  snapshot(): void {
    this.undoStack.push(this.takeSnapshot());
    if (this.undoStack.length > MAX_UNDO) this.undoStack.shift();
    this.redoStack.length = 0;
  }
  canUndo(): boolean { return this.undoStack.length > 0; }
  canRedo(): boolean { return this.redoStack.length > 0; }
  popUndo(): ModelSnapshot | null {
    if (!this.undoStack.length) return null;
    this.redoStack.push(this.takeSnapshot());
    return this.undoStack.pop()!;
  }
  popRedo(): ModelSnapshot | null {
    if (!this.redoStack.length) return null;
    this.undoStack.push(this.takeSnapshot());
    return this.redoStack.pop()!;
  }

  /** 恢复快照：行表 + 记录 + widget 树重建（纯函数，无 wasm）。 */
  restore(snap: ModelSnapshot): void {
    this.lines = snap.lines.slice();
    this.records = snap.records.map((r) => ({ ...r, argv: r.argv.slice() }));
    this.expanded = (snap.expanded ?? []).map((r) => ({ ...r, argv: r.argv.slice() }));
    const { widgets, byPath } = buildWidgets(this.records, this.expanded);
    this.widgets = widgets;
    this.byPath = byPath;
    this.selected = null;
  }

  // ── 行表编辑基元 ──────────────────────────────────────────────
  /** 行区间 [a, b]（1-based 含端点）替换为 texts；其后记录行号平移。 */
  spliceLines(a: number, b: number, texts: string[]): void {
    const delta = texts.length - (b - a + 1);
    this.lines.splice(a - 1, b - a + 1, ...texts);
    for (const rec of this.records) {
      if ((rec.lineStart ?? 0) > b) {
        rec.lineStart = (rec.lineStart ?? 0) + delta;
        rec.lineEnd = (rec.lineEnd ?? 0) + delta;
      }
    }
  }

  /** 全量重贴：records 数组序 = 文档序；顺序扫描 lines 匹配首行。 */
  reindexAll(): void {
    let cursor = 0;
    for (const rec of this.records) {
      const parts = (rec.text ?? '').split('\n');
      let ln = cursor;
      while (ln < this.lines.length && this.lines[ln] !== parts[0]) ln++;
      if (ln >= this.lines.length) continue;
      rec.lineStart = ln + 1;
      rec.lineEnd = ln + parts.length;
      cursor = rec.lineEnd;
    }
  }

  // ── 编辑操作 ──────────────────────────────────────────────────
  /** configure：argv 原位改值（缺则追加），重写该记录行。
   *  函数展开实例（recIdx<0）无行表记录——返回 false，运行时改动由
   *  命令层 exec 完成（持久化需改函数定义）。 */
  setProp(path: string, opt: string, value: string): boolean {
    const w = this.byPath.get(path);
    if (!w || w.recIdx < 0) return false;
    const rec = this.records[w.recIdx];
    if (!rec) return false;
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
    this.spliceLines(rec.lineStart!, rec.lineEnd!, [text]);
    rec.text = text;
    rec.lineEnd = rec.lineStart;
    return true;
  }

  /** 新增组件：行表尾部追加 + widget 表注册。 */
  appendWidget(argv: string[]): WidgetNode {
    const text = argvToText(argv);
    const lineStart = this.lines.length + 1;
    const rec: IRRecord = {
      line: lineStart,
      start: 0,
      end: 0,
      text,
      argv,
      cls: classify(argv),
      kind: null,
      lineStart,
      lineEnd: lineStart,
    };
    const cls = classify(argv);
    rec.cls = cls;
    rec.kind = cls === 'create' ? (argv[0] ?? '').slice(4) : null;
    if (rec.kind) rec.kind = (rec.kind[0] ?? '').toUpperCase() + rec.kind.slice(1);
    this.lines.push(text);
    this.records.push(rec);
    const recIdx = this.records.length - 1;
    const path = argv[1];
    const w: WidgetNode = {
      path,
      kind: rec.kind as WidgetKind,
      props: parseProps(argv),
      recIdx,
      children: [],
      origin: 'root',
    };
    this.widgets.push(w);
    this.byPath.set(path, w);
    const p = this.byPath.get(parentPath(path));
    if (p && p !== w) p.children.push(w);
    return w;
  }

  /** 通用行追加（ui::on / model 等非组件记录）。 */
  appendRaw(argv: string[], cls: IRRecord['cls'] = 'other'): number {
    const text = argvToText(argv);
    const lineStart = this.lines.length + 1;
    const rec: IRRecord = {
      line: lineStart, start: 0, end: 0, text, argv,
      cls, kind: null, lineStart, lineEnd: lineStart,
    };
    this.lines.push(text);
    this.records.push(rec);
    return this.records.length - 1;
  }

  collectDescendants(w: WidgetNode): WidgetNode[] {
    const out: WidgetNode[] = [];
    const walk = (n: WidgetNode) => n.children.forEach((c) => { out.push(c); walk(c); });
    walk(w);
    return out;
  }

  /** 子树行区间（本体 + 全部子孙记录的最小连续块）。 */
  subtreeRange(path: string): { a: number; b: number } | null {
    const w = this.byPath.get(path);
    if (!w) return null;
    const recs = [w, ...this.collectDescendants(w)]
      .map((d) => this.records[d.recIdx])
      .filter(Boolean);
    let a = Infinity;
    let b = -Infinity;
    for (const r of recs) {
      a = Math.min(a, r.lineStart ?? Infinity);
      b = Math.max(b, r.lineEnd ?? -Infinity);
    }
    return { a, b };
  }

  /** 删除：子树记录行区间移除 + widget 表清理。 */
  deleteWidget(path: string): WidgetNode | null {
    const w = this.byPath.get(path);
    if (!w) return null;
    const doomed = [w, ...this.collectDescendants(w)];
    // 函数展开实例：无行表记录——只摘树（定义在函数体，行表不动）
    if (w.origin === 'function') {
      for (const d of doomed) {
        const i = this.widgets.indexOf(d);
        if (i >= 0) this.widgets.splice(i, 1);
        this.byPath.delete(d.path);
        const p = this.byPath.get(parentPath(d.path));
        if (p) p.children = p.children.filter((c) => c !== d);
      }
      if (doomed.some((d) => d.path === this.selected)) this.selected = null;
      return w;
    }
    const idxs = doomed.map((d) => d.recIdx).sort((a, b) => a - b);
    for (const ri of idxs.slice().reverse()) {
      const rec = this.records[ri];
      if (!rec) continue;
      this.spliceLines(rec.lineStart!, rec.lineEnd!, []);
      this.records.splice(ri, 1);
    }
    for (const d of doomed) {
      const i = this.widgets.indexOf(d);
      if (i >= 0) this.widgets.splice(i, 1);
      this.byPath.delete(d.path);
      const p = this.byPath.get(parentPath(d.path));
      if (p) p.children = p.children.filter((c) => c !== d);
    }
    for (let i = 0; i < this.records.length; i++) {
      const rec = this.records[i];
      if (rec.cls === 'create' && rec.argv?.[1]) {
        const ww = this.byPath.get(rec.argv[1]);
        if (ww) ww.recIdx = i;
      }
    }
    if (doomed.some((d) => d.path === this.selected)) this.selected = null;
    return w;
  }

  /** 兄弟重排：子树行块对调，gap 原文保留（[A][G][B]→[B][G][A]）。 */
  moveBlock(path: string, dir: 'up' | 'down'): boolean {
    const w = this.byPath.get(path);
    const p = w && this.byPath.get(parentPath(path));
    if (!w || !p) return false;
    if (w.origin === 'function') return false;   // 实例随定义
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
    const firstRecs = this.records.filter((r) => (r.lineStart ?? 0) >= first.a && (r.lineStart ?? 0) <= first.b);
    const secondRecs = this.records.filter((r) => (r.lineStart ?? 0) >= second.a && (r.lineStart ?? 0) <= second.b);
    const shiftFirst = B.length + G.length;
    const shiftSecond = first.a - second.a;
    for (const r of firstRecs) { r.lineStart = r.lineStart! + shiftFirst; r.lineEnd = r.lineEnd! + shiftFirst; }
    for (const r of secondRecs) { r.lineStart = r.lineStart! + shiftSecond; r.lineEnd = r.lineEnd! + shiftSecond; }
    sibs[i] = other;
    sibs[j] = w;
    return true;
  }

  /** 跨父移动：子树行块搬运 + 路径整树重命名（Tk 语义路径即层级）。 */
  reparent(path: string, newParentPath: string, beforePath: string | null): {
    parent: string;
    before: string | null;
    nodes: { path: string; kind: WidgetKind; props: Record<string, string> }[];
    root: string;
  } | null {
    const w = this.byPath.get(path);
    const np = this.byPath.get(newParentPath);
    if (!w || !np) return null;
    if (w.origin === 'function') return null;    // 实例随定义
    if (w.kind === 'Surface') return null;
    const CONTAINERS: WidgetKind[] = ['Surface', 'Row', 'Column', 'Card', 'Tabs'];
    if (!CONTAINERS.includes(np.kind)) return null;
    let cur: WidgetNode | undefined = np;
    while (cur) {
      if (cur === w) return null;
      cur = this.byPath.get(parentPath(cur.path));
    }
    if (beforePath === path) return null;
    const bt = beforePath ? this.byPath.get(beforePath) : null;
    if (beforePath && !bt) return null;
    const brObj = bt ? this.records[bt.recIdx] : null;
    const op = this.byPath.get(parentPath(path));
    if (op) op.children = op.children.filter((c) => c !== w);
    const npDescRecs = this.collectDescendants(np).map((d) => this.records[d.recIdx]);
    const npRec = this.records[np.recIdx];
    const rng = this.subtreeRange(path)!;
    const block = this.lines.slice(rng.a - 1, rng.b);
    const sub = [w, ...this.collectDescendants(w)];
    const oldPaths = sub.map((d) => d.path);
    const subRecs = sub.map((d) => this.records[d.recIdx]);
    if (brObj && subRecs.includes(brObj)) return null;
    this.lines.splice(rng.a - 1, rng.b - rng.a + 1);
    for (const r of [...subRecs].sort((a, b) => this.records.indexOf(b) - this.records.indexOf(a))) {
      this.records.splice(this.records.indexOf(r), 1);
    }
    this.reindexAll();
    let insertLine: number;
    let insertRecIdx: number;
    if (brObj) {
      insertLine = brObj.lineStart! - 1;
      insertRecIdx = this.records.indexOf(brObj);
    } else if (npDescRecs.length) {
      const last = npDescRecs.reduce((a, b) =>
        this.records.indexOf(a) > this.records.indexOf(b) ? a : b);
      insertLine = last.lineEnd!;
      insertRecIdx = this.records.indexOf(last) + 1;
    } else {
      insertLine = npRec.lineEnd!;
      insertRecIdx = this.records.indexOf(npRec) + 1;
    }
    this.lines.splice(insertLine, 0, ...block);
    this.records.splice(insertRecIdx, 0, ...subRecs);
    this.reindexAll();
    const seg = path.slice(path.lastIndexOf('.') + 1);
    let newPath = np.path + '.' + seg;
    let n = 1;
    while (this.byPath.has(newPath) && newPath !== path) {
      n++;
      newPath = np.path + '.' + seg + n;
    }
    const rename = (oldP: string) => (oldP === path ? newPath : newPath + oldP.slice(path.length));
    const renamed: { path: string; kind: WidgetKind; props: Record<string, string> }[] = [];
    for (let i = 0; i < sub.length; i++) {
      const d = sub[i];
      const rec = this.records.find((r) => r.cls === 'create' && r.argv?.[1] === oldPaths[i]);
      const nP = rename(oldPaths[i]);
      if (rec) {
        rec.argv[1] = nP;
        rec.text = argvToText(rec.argv);
        this.spliceLines(rec.lineStart!, rec.lineEnd!, rec.text.split('\n'));
      }
      this.byPath.delete(d.path);
      d.path = nP;
      this.byPath.set(nP, d);
      renamed.push({ path: nP, kind: d.kind, props: { ...d.props } });
    }
    this.reindexAll();
    if (brObj) {
      const bi = np.children.findIndex((c) => c.path === beforePath);
      np.children.splice(bi < 0 ? np.children.length : bi, 0, w);
    } else {
      np.children.push(w);
    }
    for (let i = 0; i < this.records.length; i++) {
      const rec = this.records[i];
      if (rec.cls === 'create' && rec.argv?.[1]) {
        const ww = this.byPath.get(rec.argv[1]);
        if (ww) ww.recIdx = i;
      }
    }
    if (this.selected && this.selected.startsWith(path)) this.selected = rename(this.selected);
    return { parent: np.path, before: brObj ? beforePath : null, nodes: renamed, root: newPath };
  }

  edges() {
    return collectEdges(this.widgets, this.records);
  }

  commandOf(path: string): string {
    const w = this.byPath.get(path);
    return w && w.recIdx >= 0 ? this.records[w.recIdx]?.text ?? '' : '';
  }
}
