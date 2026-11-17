// core/commands.ts —— CQRS 命令注册表（写侧）与分发总线
//
// 每条命令 = 元数据（分组/描述/args schema，即 Agent 词表与导出器
// 输入）+ apply（校验 → Model 变更 → 活体 op 投影）。UI 只 dispatch。

import { Model, argvToText, quoteWord, toRuntimeProps } from './model';
import { CONTAINER_KINDS, parentPath } from './ir-parse';
import type { IRRecord, WidgetKind, WidgetNode } from './types';

/** 活体画布投影（CanvasView 注入；测试用记录器）。 */
export interface Projection {
  /** 清空画布（runtime 注册表 + DOM）。 */
  reset(): void;
  /** 应用 op 批次（ui-runtime 契约）。 */
  apply(ops: unknown[]): void;
  /** 执行 Tcl（ui::on 注册等）。 */
  exec(tcl: string): void;
}

/** 命令执行上下文（依赖注入，core 不 import wasm/DOM）。 */
export interface CommandCtx {
  model: Model;
  projection: Projection;
  /** 设计加载：wasm design_load（store 注入）。 */
  loadIR(script: string): { records: IRRecord[] };
  flash(msg: string): void;
}

export type CommandGroup = 'surface' | 'widget' | 'layout' | 'wire' | 'project' | 'selection' | 'history';

export interface CommandDef {
  name: string;
  group: CommandGroup;
  description: string;
  /** 参数 JSON Schema（R4 暴露给 Agent）。 */
  args: Record<string, unknown>;
  apply(ctx: CommandCtx, args: Record<string, unknown>): unknown;
}

const KIND_TEXT_DEFAULTS: Partial<Record<WidgetKind, string>> = {
  Text: '文本',
  Button: '按钮',
};

const RECREATE_OPTS = new Set(['command', 'path', 'schema', 'rowactions']);

/** 由当前 Model 全量重建画布 op 序列（undo/重载投影用）。 */
export function rebuildOps(model: Model): unknown[] {
  const ops: unknown[] = [];
  const dfs = (w: WidgetNode) => {
    ops.push({ op: 'create', path: w.path, type: w.kind, props: toRuntimeProps(w.props) });
    w.children.forEach(dfs);
  };
  for (const w of model.widgets.filter((x) => !x.path.includes('.', 1))) dfs(w);
  for (const rec of model.records) {
    if (rec.cls === 'model' && rec.argv[1] === 'set') {
      const path = rec.argv[2];
      let value: unknown = rec.argv[3] ?? '';
      try { value = JSON.parse(String(value)); } catch { /* 保留原串 */ }
      ops.push({ op: 'model', sub: 'set', path, value });
    }
  }
  return ops;
}

/** 下一序号路径（button1/button2…）。 */
function nextPath(model: Model, parent: string, base: string): string {
  let n = 1;
  while (model.byPath.has(`${parent}.${base}${n}`)) n++;
  return `${parent}.${base}${n}`;
}

/** 兄弟序后继（DOM before 定位）。 */
function nextSibling(model: Model, w: WidgetNode): string | undefined {
  const p = model.byPath.get(parentPath(w.path));
  if (!p) return undefined;
  const i = p.children.indexOf(w);
  return p.children[i + 1]?.path;
}

function replaySubtree(ctx: CommandCtx, nodes: { path: string; kind: WidgetKind; props: Record<string, string> }[], root: string, before: string | null) {
  ctx.projection.apply([{ op: 'delete', path: root }]);
  for (const nd of nodes) {
    const isRoot = nd.path === root;
    ctx.projection.apply([
      { op: 'create', path: nd.path, type: nd.kind, props: toRuntimeProps(nd.props), before: isRoot ? before ?? undefined : undefined },
    ]);
  }
}

export const COMMANDS: CommandDef[] = [
  {
    name: 'selection.set',
    group: 'selection',
    description: '选中组件（path 为空 = 取消选中）',
    args: { type: 'object', properties: { path: { type: ['string', 'null'] } } },
    apply(ctx, args) {
      ctx.model.select((args.path as string | null) ?? null);
      return ctx.model.selected;
    },
  },
  {
    name: 'history.undo',
    group: 'history',
    description: '撤销（快照栈回退，≤50 步）',
    args: { type: 'object', properties: {} },
    apply(ctx) {
      const snap = ctx.model.popUndo();
      if (!snap) return false;
      ctx.model.restore(snap);
      ctx.projection.reset();
      ctx.projection.apply(rebuildOps(ctx.model));
      return true;
    },
  },
  {
    name: 'history.redo',
    group: 'history',
    description: '重做',
    args: { type: 'object', properties: {} },
    apply(ctx) {
      const snap = ctx.model.popRedo();
      if (!snap) return false;
      ctx.model.restore(snap);
      ctx.projection.reset();
      ctx.projection.apply(rebuildOps(ctx.model));
      return true;
    },
  },
  {
    name: 'project.load',
    group: 'project',
    description: '载入 Tcl 脚本：capture → IR → 活体渲染',
    args: { type: 'object', properties: { script: { type: 'string' } }, required: ['script'] },
    apply(ctx, args) {
      const script = String(args.script ?? '');
      ctx.projection.reset();
      // loadIR = wasm design_load：eval 期间的 op 经 _ui 桥**已活体应用**
      // （桥接层保证），此处不再重复 rebuildOps（会撞 already exists）
      const { records } = ctx.loadIR(script);
      ctx.model.load(records, script);
      return { records: records.length, widgets: ctx.model.widgets.length };
    },
  },
  {
    name: 'project.serialize',
    group: 'project',
    description: '导出当前项目为 .tcl（行表 join；无编辑恒等）',
    args: { type: 'object', properties: {} },
    apply(ctx) {
      return ctx.model.serialize();
    },
  },
  {
    name: 'surface.create',
    group: 'surface',
    description: '新建窗体（.s/.s2 自动编号）',
    args: { type: 'object', properties: { title: { type: 'string' } } },
    apply(ctx, args) {
      const m = ctx.model;
      let n = 1;
      let path = '.s';
      while (m.byPath.has(path)) { n++; path = '.s' + n; }
      const title = String(args.title ?? `窗体 ${n}`);
      m.snapshot();
      const argv = ['ui::surface', path, '-title', title];
      ctx.projection.apply([{ op: 'create', path, type: 'Surface', props: toRuntimeProps({ title }) }]);
      m.appendWidget(argv);
      m.select(path);
      return path;
    },
  },
  {
    name: 'widget.create',
    group: 'widget',
    description: '在容器内插入组件（路径自动编号）',
    args: {
      type: 'object',
      properties: {
        parent: { type: 'string', description: '目标容器路径（Surface/Row/Column/Card/Tabs）' },
        kind: { type: 'string', description: '组件 kind（catalog 键，如 Button）' },
        props: { type: 'object', description: '初始选项（源选项名，如 text）' },
      },
      required: ['parent', 'kind'],
    },
    apply(ctx, args) {
      const m = ctx.model;
      const parent = String(args.parent ?? '');
      const kind = String(args.kind ?? '') as WidgetKind;
      const p = m.byPath.get(parent);
      if (!p) throw new Error(`容器不存在：${parent}`);
      if (!CONTAINER_KINDS.has(p.kind)) throw new Error(`非容器：${parent}（${p.kind}）`);
      const base = kind.toLowerCase();
      const path = nextPath(m, parent, base);
      const props: Record<string, string> = { ...(args.props as Record<string, string> | undefined) };
      if (KIND_TEXT_DEFAULTS[kind] && !('text' in props)) props.text = KIND_TEXT_DEFAULTS[kind]!;
      const argv = ['ui::' + base, path];
      for (const [k, v] of Object.entries(props)) argv.push('-' + k, String(v));
      m.snapshot();
      ctx.projection.apply([{ op: 'create', path, type: kind, props: toRuntimeProps(props) }]);
      m.appendWidget(argv);
      m.select(path);
      return path;
    },
  },
  {
    name: 'widget.setProp',
    group: 'widget',
    description: '修改组件选项（检视器/布局编辑）；事件面选项走重建',
    args: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        opt: { type: 'string' },
        value: { type: 'string' },
      },
      required: ['path', 'opt', 'value'],
    },
    apply(ctx, args) {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const opt = String(args.opt ?? '');
      const value = String(args.value ?? '');
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      m.snapshot();
      if (RECREATE_OPTS.has(opt)) {
        const props = { ...w.props, [opt]: value };
        const before = nextSibling(m, w);
        ctx.projection.apply([{ op: 'delete', path }]);
        ctx.projection.apply([{ op: 'create', path, type: w.kind, props: toRuntimeProps(props), before }]);
        // 记录行全量重写（保持原选项序 + 追加新选项）
        const rec = m.records[w.recIdx];
        const argv = [rec.argv[0], rec.argv[1]];
        const seen = new Set<string>();
        for (let i = 2; i < rec.argv.length; i += 2) {
          const o = rec.argv[i];
          if (typeof o === 'string' && o.startsWith('-')) {
            const k = o.slice(1);
            seen.add(k);
            if (k in props) argv.push(o, props[k]);
            else if (i + 1 < rec.argv.length) argv.push(o, rec.argv[i + 1]);
            else argv.push(o);
          }
        }
        for (const [k, v] of Object.entries(props)) {
          if (!seen.has(k) && v !== '') argv.push('-' + k, v);
        }
        w.props = props;
        rec.argv = argv;
        rec.text = argvToText(argv);
        m.spliceLines(rec.lineStart!, rec.lineEnd!, [rec.text]);
        rec.lineEnd = rec.lineStart;
      } else {
        ctx.projection.apply([{ op: 'set', path, props: toRuntimeProps({ [opt]: value }) }]);
        m.setProp(path, opt, value);
      }
      return value;
    },
  },
  {
    name: 'widget.delete',
    group: 'widget',
    description: '删除组件（子树一并删除）',
    args: { type: 'object', properties: { path: { type: 'string' } }, required: ['path'] },
    apply(ctx, args) {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      if (w.kind === 'Surface') throw new Error('根窗体不可删除');
      m.snapshot();
      ctx.projection.apply([{ op: 'delete', path }]);
      m.deleteWidget(path);
      return path;
    },
  },
  {
    name: 'widget.move',
    group: 'widget',
    description: '兄弟序上移/下移（子树块对调，gap 注释保留）',
    args: {
      type: 'object',
      properties: { path: { type: 'string' }, dir: { enum: ['up', 'down'] } },
      required: ['path', 'dir'],
    },
    apply(ctx, args) {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const dir = String(args.dir ?? 'up') as 'up' | 'down';
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      const parent = m.byPath.get(parentPath(path));
      if (!parent) throw new Error('根窗体不重排');
      const i = parent.children.indexOf(w);
      const neighbor = parent.children[i + (dir === 'up' ? -1 : 1)];
      if (!neighbor) return false;
      const nodes = [w, ...m.collectDescendants(w)].map((n) => ({
        path: n.path, kind: n.kind, props: { ...n.props },
      }));
      m.snapshot();
      if (!m.moveBlock(path, dir)) return false;
      const post = parent.children;
      const before = dir === 'up' ? neighbor.path : post[post.indexOf(w) + 1]?.path;
      replaySubtree(ctx, nodes, path, before ?? null);
      return true;
    },
  },
  {
    name: 'widget.reparent',
    group: 'widget',
    description: '跨父移动（树 DnD）：子树搬运 + 路径整树重命名',
    args: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        parent: { type: 'string', description: '新父容器路径' },
        before: { type: ['string', 'null'], description: '插到该兄弟前（空=追加）' },
      },
      required: ['path', 'parent'],
    },
    apply(ctx, args) {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const parent = String(args.parent ?? '');
      const before = (args.before as string | null) ?? null;
      m.snapshot();
      const res = m.reparent(path, parent, before);
      if (!res) {
        m.popUndo(); // 回滚本次快照（未变更）
        return null;
      }
      replaySubtree(ctx, res.nodes, res.root, res.before);
      m.select(res.root);
      return { path: res.root, parent: res.parent };
    },
  },
  {
    name: 'wire.add',
    group: 'wire',
    description: '添加事件边（生成 ui::on 行 + Tcl 侧注册）',
    args: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        event: { type: 'string' },
        handler: { type: 'string', description: 'proc 名或脚本' },
      },
      required: ['path', 'event', 'handler'],
    },
    apply(ctx, args) {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const event = String(args.event ?? '');
      const handler = String(args.handler ?? '');
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      if (!event || !handler) throw new Error('event/handler 不能为空');
      m.snapshot();
      m.appendRaw(['ui::on', path, event, handler], 'on');
      const script = /^[A-Za-z_][\w:]*$/.test(handler) ? handler : '{' + handler + '}';
      ctx.projection.exec(`::ui::on ${path} ${event} ${script}`);
      return { path, event, handler };
    },
  },
];

export interface CommandCatalogEntry {
  name: string;
  group: CommandGroup;
  description: string;
  args: Record<string, unknown>;
}

/** 命令总线：dispatch 校验 → apply → 变更通知（失败不落地）。 */
export class CommandBus {
  private byName = new Map<string, CommandDef>();

  constructor(
    private model: Model,
    private projection: Projection,
    private hooks: { flash: (m: string) => void; onChange: () => void; loadIR: (s: string) => { records: IRRecord[] } },
  ) {
    for (const def of COMMANDS) this.byName.set(def.name, def);
  }

  catalog(): CommandCatalogEntry[] {
    return [...this.byName.values()].map(({ name, group, description, args }) => ({ name, group, description, args }));
  }

  dispatch(name: string, args: Record<string, unknown> = {}): { ok: boolean; result?: unknown; error?: string } {
    const def = this.byName.get(name);
    if (!def) return { ok: false, error: `未知命令：${name}` };
    const required = (def.args as { required?: string[] }).required ?? [];
    for (const key of required) {
      if (args[key] === undefined) return { ok: false, error: `缺少参数：${key}` };
    }
    const ctx: CommandCtx = {
      model: this.model,
      projection: this.projection,
      loadIR: this.hooks.loadIR,
      flash: this.hooks.flash,
    };
    try {
      const result = def.apply(ctx, args);
      this.hooks.onChange();
      return { ok: true, result };
    } catch (e) {
      return { ok: false, error: String((e as Error)?.message ?? e) };
    }
  }
}

/** 词值转 Tcl 字面量（wire.add 的 handler 等外部注入用）。 */
export { quoteWord };
export { toRuntimeProps } from './model';
