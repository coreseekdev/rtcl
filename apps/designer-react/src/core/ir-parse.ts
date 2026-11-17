// core/ir-parse.ts —— IR 记录的纯函数解析（与旧版 ir.js 同语义）
// R2 的 Model 与 R1 的只读投影共用；不含任何 DOM/React 依赖。

import type { IRRecord, WidgetNode, WidgetKind } from './types';

const CREATE_KINDS = new Set([
  'surface', 'row', 'column', 'card', 'tabs', 'divider', 'text', 'image',
  'icon', 'button', 'field', 'checkbox', 'slider', 'choice', 'datetime',
  'table', 'chart', 'log', 'kv', 'tree', 'diff', 'confirm', 'form', 'trace',
]);

export const CONTAINER_KINDS = new Set<WidgetKind>(['Surface', 'Row', 'Column', 'Card', 'Tabs']);

export function parentPath(path: string): string {
  const i = path.lastIndexOf('.');
  return i <= 0 ? '' : path.slice(0, i);
}

/** UTF-8 字节偏移 → JS 字符索引（capture span 是 Rust &str 语义）。 */
export function utf8ByteToCharIndex(src: string, byteOff: number): number {
  let bytes = 0;
  let i = 0;
  while (i < src.length && bytes < byteOff) {
    const cp = src.codePointAt(i)!;
    bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    i += cp > 0xffff ? 2 : 1;
  }
  return i;
}

export function lineOfOffset(src: string, off: number): number {
  let n = 1;
  for (let i = 0; i < off && i < src.length; i++) {
    if (src.charCodeAt(i) === 10) n++;
  }
  return n;
}

function kindOf(cmd: string): WidgetKind | null {
  if (!cmd.startsWith('ui::')) return null;
  const k = cmd.slice(4);
  if (!CREATE_KINDS.has(k)) return null;
  return (k[0].toUpperCase() + k.slice(1)) as WidgetKind;
}

export function classify(argv: string[]): IRRecord['cls'] {
  const cmd = argv[0] ?? '';
  if (kindOf(cmd)) return 'create';
  if (cmd === 'ui::model') return 'model';
  if (cmd === 'ui::on') return 'on';
  return 'other';
}

/** argv[2..] 的 -opt value 平摊（best-effort，Tcl 侧才是真校验）。 */
export function parseProps(argv: string[]): Record<string, string> {
  const props: Record<string, string> = {};
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (typeof a === 'string' && a.startsWith('-') && a.length > 1) {
      const v = argv[i + 1];
      if (v !== undefined && !(typeof v === 'string' && v.startsWith('-') && v.length > 1)) {
        props[a.slice(1)] = v;
        i++;
      } else {
        props[a.slice(1)] = '';
      }
    }
  }
  return props;
}

/** 从记录构建 widget 树（parseIR 与 Model.restore 共用）。 */
/** 从记录构建 widget 树（含函数展开实例；执行序即树序）。 */
export function buildWidgets(records: IRRecord[], expanded: IRRecord[] = []): {
  widgets: WidgetNode[];
  byPath: Map<string, WidgetNode>;
} {
  const widgets: WidgetNode[] = [];
  const byPath = new Map<string, WidgetNode>();
  const add = (rec: IRRecord, recIdx: number, origin: 'root' | 'function') => {
    if (rec.cls !== 'create') return;
    const path = rec.argv[1];
    if (!path || !path.startsWith('.')) return;
    if (byPath.has(path)) return; // 同名（重复实例路径冲突）防御
    const node: WidgetNode = {
      path,
      kind: rec.kind as WidgetKind,
      props: parseProps(rec.argv),
      recIdx,
      children: [],
      origin,
    };
    if (origin === 'function') node.bodyLine = rec.line;
    widgets.push(node);
    byPath.set(path, node);
  };
  for (let i = 0; i < records.length; i++) add(records[i], i, 'root');
  for (const rec of expanded) add(rec, -1, 'function');
  for (const w of widgets) {
    const p = byPath.get(parentPath(w.path));
    if (p && p !== w) p.children.push(w);
  }
  return { widgets, byPath };
}

export interface ParsedIR {
  lines: string[];
  /** 行表记录（仅根源脚本，可编辑/可 splice） */
  records: IRRecord[];
  widgets: WidgetNode[];
  byPath: Map<string, WidgetNode>;
  /** 函数展开记录（实例来源，origin=function 的组件据此定位） */
  expanded: IRRecord[];
}

/** design_load 记录 + 源文本 → 行表模型（行号以文本实数推导）。 */
export function parseIR(json: IRRecord[], source: string): ParsedIR {
  const lines = source.split('\n');
  // 双源：root 记录 → 行表（可编辑）；非 root ui::* → 函数展开实例
  // design.tcl to_json 输出 root 为数字 0/1（兼容 boolean）
  const isRoot = (r: IRRecord) => r.root !== false && r.root !== 0;
  const rootJson = json.filter(isRoot);
  const expanded = json
    .filter((r) => !isRoot(r))
    .map((r) => {
      const rec = { ...r };
      rec.cls = classify(rec.argv);
      rec.kind = rec.cls === 'create' ? kindOf(rec.argv[0] ?? '') : null;
      rec.text = (rec.text ?? '').replace(/\n+$/, '');
      return rec;
    });
  const records = rootJson.map((r) => ({ ...r }));
  for (const rec of records) {
    rec.cls = classify(rec.argv);
    rec.kind = rec.cls === 'create' ? kindOf(rec.argv[0] ?? '') : null;
    rec.text = (rec.text ?? '').replace(/\n+$/, '');
    rec.lineStart = lineOfOffset(source, utf8ByteToCharIndex(source, rec.start));
    rec.lineEnd = rec.lineStart + rec.text.split('\n').length - 1;
  }
  // 函数关联（代码侧"surface ↔ proc"）：展开记录 → 定义 proc/定义行；
  // 定义行 = proc 记录 lineStart + proc 文本内匹配行偏移（body 文本在
  // proc 命令 span 内）；调用行 = 源行中「proc 名 + 实例根路径」的调用
  // （proc 体内的调用不是根命令，捕获不到记录，需按文本定位）。
  const procs = records.filter(
    (r) => r.cls === 'other' && r.argv[0] === 'proc' && r.argv.length >= 2,
  );
  for (const rec of expanded) {
    for (const p of procs) {
      const idx = p.text.split('\n').findIndex((l) => l.trim() === rec.text.trim());
      if (idx >= 0) {
        rec.defProc = String(p.argv[1]);
        rec.defLine = (p.lineStart ?? 1) + idx;
        break;
      }
    }
  }
  const { widgets, byPath } = buildWidgets(records, expanded);
  const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const instanceRoot = (w: WidgetNode): string => {
    let cur = w;
    for (;;) {
      const p = byPath.get(parentPath(cur.path));
      if (!p || p.defProc !== w.defProc) return cur.path;
      cur = p;
    }
  };
  for (const w of widgets) {
    if (w.origin !== 'function') continue;
    const rec = expanded.find((r) => r.argv[1] === w.path);
    if (!rec) continue;
    w.defProc = rec.defProc;
    w.defLine = rec.defLine;
    // ① 无参调用（如 dashboard）：根记录 argv[0] 即 proc 名
    const call = records.find((r) => r.argv[0] === rec.defProc);
    if (call) w.callLine = call.lineStart;
    // ② 带路径调用（如 metricCard .s.cpu …）：按「proc 名 + 实例根路径」定位源行
    if (rec.defProc) {
      const rootPath = instanceRoot(w);
      const re = new RegExp(
        '^\\s*' + escapeRe(rec.defProc) + '\\s+' + escapeRe(rootPath) + '(\\s|$)',
      );
      const idx = lines.findIndex((l) => re.test(l));
      if (idx >= 0) w.callLine = idx + 1;
    }
  }
  return { lines, records, widgets, byPath, expanded };
}

/** 记录的创建命令文本（copy-as / 导出用）。 */
export function commandOf(records: IRRecord[], recIdx: number): string {
  return records[recIdx]?.text ?? '';
}

/** 事件边枚举（-command 内联边 + ui::on 声明边）。 */
export function collectEdges(widgets: WidgetNode[], records: IRRecord[]) {
  const out: { path: string; event: string; handler: string }[] = [];
  for (const w of widgets) {
    const c = w.props.command;
    if (c !== undefined && c !== '') out.push({ path: w.path, event: 'command', handler: c });
  }
  for (const rec of records) {
    if (rec.cls === 'on' && rec.argv.length >= 4) {
      out.push({ path: rec.argv[1], event: rec.argv[2], handler: rec.argv[3] });
    }
  }
  return out;
}
