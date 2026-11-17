// core/types.ts —— 设计器领域类型（CQRS Model 的公共形状）
// 与旧版 ir.js 的行表模型同构；R2 起由 core/model.ts 持有。

/** design_load 返回的单条记录（docs/UI-DESIGNER.md §3）。 */
export interface IRRecord {
  line: number;
  start: number;
  end: number;
  text: string;
  argv: string[];
  /** 由前端分类：create / model / on / other */
  cls?: 'create' | 'model' | 'on' | 'other';
  /** create 记录的组件 kind（CamelCase，如 Button） */
  kind?: string | null;
  /** 行表模型：记录占据的行区间（1-based，含端点） */
  lineStart?: number;
  lineEnd?: number;
  /** 是否来自根源脚本（0/false = 函数体展开，组件函数模型） */
  root?: boolean | number;
  /** 展开记录的来源 proc 名 / 定义行（源文件行号） */
  defProc?: string;
  defLine?: number;
}

export type WidgetKind =
  | 'Surface' | 'Row' | 'Column' | 'Card' | 'Tabs' | 'Divider'
  | 'Text' | 'Image' | 'Icon' | 'Button' | 'Field' | 'Checkbox'
  | 'Slider' | 'Choice' | 'Datetime' | 'Table' | 'Chart' | 'Log'
  | 'Kv' | 'Tree' | 'Diff' | 'Confirm' | 'Form' | 'Trace';

/** 设计器组件节点（路径即层级）。 */
export interface WidgetNode {
  path: string;
  kind: WidgetKind;
  props: Record<string, string>;
  /** 行表记录下标；函数展开组件为 -1（无行表记录） */
  recIdx: number;
  children: WidgetNode[];
  /** root = 顶层命令生成；function = 函数体展开（实例，只读编辑） */
  origin?: 'root' | 'function';
  /** 函数体内行号（origin=function 时的定义位置提示） */
  bodyLine?: number;
  /** 定义该实例的 proc 名（origin=function） */
  defProc?: string;
  /** 定义行（源文件行号，origin=function） */
  defLine?: number;
  /** 调用行（根记录行号） */
  callLine?: number;
}

/** catalog 内省形状：kind → 选项 → {kind, meta, default}。 */
export interface CatalogOption {
  kind: string;
  meta: unknown;
  default: unknown;
}
export type Catalog = Record<string, Record<string, CatalogOption>>;

export interface EventEdge {
  path: string;
  event: string;
  handler: string;
}
