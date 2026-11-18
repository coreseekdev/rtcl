// core/commands.ts —— CQRS 命令注册表（写侧）与分发总线
//
// 每条命令 = 元数据（分组/描述/args schema，即 Agent 词表与导出器
// 输入）+ apply（校验 → Model 变更 → 活体 op 投影）。UI 只 dispatch。

import { Model, argvToText, quoteWord } from './model';
import { CONTAINER_KINDS, parentPath } from './ir-parse';
import type { IRRecord, WidgetKind, WidgetNode } from './types';

/** 活体投影（CanvasView 注入；测试用记录器）。
 *
 * 命令一律以 **Tcl 词表命令**执行（ui::* / ::ui::on）：Tcl 侧校验 +
 * widgets dict 同步 + _ui 桥 op 自动回流画布。JS 直写 runtime op 会
 * 造成 Tcl dict 失同步（wire.add 实锤：undo 后 unknown widget）。
 * reset = Tcl destroy 全量 + runtime 注册表清空。 */
export interface Projection {
  reset(): void | Promise<void>;
  exec(tcl: string): void | Promise<void>;
}

/** 命令执行上下文（依赖注入，core 不 import wasm/DOM）。 */
export interface CommandCtx {
  model: Model;
  projection: Projection;
  /** 设计加载：wasm design_load（store 注入；worker 化后为异步）。 */
  loadIR(script: string): { records: IRRecord[] } | Promise<{ records: IRRecord[] }>;
  flash(msg: string): void;
}

export type CommandGroup = 'surface' | 'widget' | 'layout' | 'wire' | 'project' | 'selection' | 'history';

export interface CommandDef {
  name: string;
  group: CommandGroup;
  description: string;
  /** 参数 JSON Schema（R4 暴露给 Agent）。 */
  args: Record<string, unknown>;
  apply(ctx: CommandCtx, args: Record<string, unknown>): unknown | Promise<unknown>;
}

const KIND_TEXT_DEFAULTS: Partial<Record<WidgetKind, string>> = {
  Text: '文本',
  Button: '按钮',
};

const RECREATE_OPTS = new Set(['command', 'path', 'schema', 'rowactions']);

/** 下一序号路径（button1/button2…）。 */
function nextPath(model: Model, parent: string, base: string): string {
  let n = 1;
  while (model.byPath.has(`${parent}.${base}${n}`)) n++;
  return `${parent}.${base}${n}`;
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
    apply: async (ctx) => {
      const snap = ctx.model.popUndo();
      if (!snap) return false;
      ctx.model.restore(snap);
      await ctx.projection.reset();
      await ctx.projection.exec(ctx.model.serialize());   // Tcl 全量重放（dict 重建）
      return true;
    },
  },
  {
    name: 'history.redo',
    group: 'history',
    description: '重做',
    args: { type: 'object', properties: {} },
    apply: async (ctx) => {
      const snap = ctx.model.popRedo();
      if (!snap) return false;
      ctx.model.restore(snap);
      await ctx.projection.reset();
      await ctx.projection.exec(ctx.model.serialize());
      return true;
    },
  },
  {
    name: 'project.load',
    group: 'project',
    description: '载入 Tcl 脚本：capture → IR → 活体渲染',
    args: { type: 'object', properties: { script: { type: 'string' } }, required: ['script'] },
    apply: async (ctx, args) => {
      const script = String(args.script ?? '');
      await ctx.projection.reset();
      // loadIR = wasm design_load：eval 期间的 op 经 _ui 桥**已活体应用**
      // （桥接层保证），此处不再重复 rebuildOps（会撞 already exists）
      const { records } = await ctx.loadIR(script);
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
    name: 'layout.align',
    group: 'layout',
    description: '容器对齐：justify（主轴 start/center/end/between）/ items（交叉轴 start/center/end/stretch）',
    args: {
      type: 'object',
      properties: {
        path: { type: 'string', description: '容器路径' },
        justify: { enum: ['start', 'center', 'end', 'between'], description: '主轴分布' },
        items: { enum: ['start', 'center', 'end', 'stretch'], description: '交叉轴对齐' },
      },
      required: ['path'],
    },
    apply: async (ctx, args) => {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      if (!CONTAINER_KINDS.has(w.kind)) throw new Error(`非容器：${path}（${w.kind}）`);
      const justify = args.justify !== undefined ? String(args.justify) : undefined;
      const items = args.items !== undefined ? String(args.items) : undefined;
      if (justify === undefined && items === undefined) throw new Error('需提供 justify 或 items');
      m.snapshot();
      for (const [opt, value] of [['justify', justify], ['items', items]] as const) {
        if (value === undefined) continue;
        await ctx.projection.exec(argvToText(['ui::configure', path, '-' + opt, value]));
        m.setProp(path, opt, value);
      }
      return { path, justify, items };
    },
  },
  {
    name: 'surface.create',
    group: 'surface',
    description: '新建窗体（.s/.s2 自动编号）',
    args: {
      type: 'object',
      properties: {
        title: { type: 'string' },
        width: { type: 'string', description: '窗体宽度（px 或 %）' },
        height: { type: 'string', description: '窗体高度' },
      },
    },
    apply: async (ctx, args) => {
      const m = ctx.model;
      let n = 1;
      let path = '.s';
      while (m.byPath.has(path)) { n++; path = '.s' + n; }
      const title = String(args.title ?? `窗体 ${n}`);
      m.snapshot();
      const argv = ['ui::surface', path, '-title', title];
      if (args.width !== undefined) argv.push('-width', String(args.width));
      if (args.height !== undefined) argv.push('-height', String(args.height));
      await ctx.projection.exec(argvToText(argv));         // Tcl 词表（校验+dict+op）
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
    apply: async (ctx, args) => {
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
      await ctx.projection.exec(argvToText(argv));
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
    apply: async (ctx, args) => {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const opt = String(args.opt ?? '');
      const value = String(args.value ?? '');
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      // 函数展开实例：无行表记录——运行时生效，持久化需改函数定义
      if (w.origin === 'function') {
        await ctx.projection.exec(argvToText(['ui::configure', path, '-' + opt, value]));
        ctx.flash('运行时已改（函数生成组件，持久化请改函数定义）');
        return value;
      }
      m.snapshot();
      if (RECREATE_OPTS.has(opt)) {
        const props = { ...w.props, [opt]: value };
        // 重建命令文本（词表 create；DOM 位置由 before 定位在 runtime 侧
        // 不可用——v1 重建追加到容器末尾，行序不变）
        const argvCreate = ['ui::' + w.kind.toLowerCase(), path];
        for (const [k, v] of Object.entries(props)) argvCreate.push('-' + k, String(v));
        await ctx.projection.exec(`ui::destroy ${path}`);
        await ctx.projection.exec(argvToText(argvCreate));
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
        await ctx.projection.exec(argvToText(['ui::configure', path, '-' + opt, value]));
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
    apply: async (ctx, args) => {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      // Surface 可删除（CDE 关窗）：组合自举稿时需要拆掉分件脚手架；
      // 世界画框由 syncWorld 的 pruneFrames 收敛。
      m.snapshot();
      await ctx.projection.exec(`ui::destroy ${path}`);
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
    apply: async (ctx, args) => {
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
      await ctx.projection.exec(`ui::destroy ${path}`);
      for (const nd of nodes) {
        const argv = ['ui::' + nd.kind.toLowerCase(), nd.path];
        for (const [k, v] of Object.entries(nd.props)) argv.push('-' + k, String(v));
        await ctx.projection.exec(argvToText(argv));
      }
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
    apply: async (ctx, args) => {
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
      await ctx.projection.exec(`ui::destroy ${path}`);
      for (const nd of res.nodes) {
        const argv = ['ui::' + nd.kind.toLowerCase(), nd.path];
        for (const [k, v] of Object.entries(nd.props)) argv.push('-' + k, String(v));
        await ctx.projection.exec(argvToText(argv));
      }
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
    apply: async (ctx, args) => {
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
      await ctx.projection.exec(`::ui::on ${path} ${event} ${script}`);
      return { path, event, handler };
    },
  },
  {
    name: 'component.extract',
    group: 'widget',
    description: '子树提取为可复用组件函数（proc NAME {path}），原位替换为调用行；surface 同样适用（窗体即函数）',
    args: {
      type: 'object',
      properties: {
        path: { type: 'string', description: '子树根路径（容器或 surface）' },
        name: { type: 'string', description: 'Tcl 标识符（如 metricCard）' },
      },
      required: ['path', 'name'],
    },
    apply: async (ctx, args) => {
      const m = ctx.model;
      const path = String(args.path ?? '');
      const name = String(args.name ?? '').trim();
      if (!/^[A-Za-z_][\w:]*$/.test(name)) throw new Error('name 需为合法 Tcl 标识符');
      const w = m.byPath.get(path);
      if (!w) throw new Error(`组件不存在：${path}`);
      if (w.origin === 'function') throw new Error('函数生成组件不可再提取（请改其定义）');
      const sub = [w, ...m.collectDescendants(w)];
      if (sub.some((d) => d.origin === 'function')) throw new Error('子树含函数实例，暂不支持混合提取');
      const recs = sub
        .map((d) => ({ d, rec: m.records[d.recIdx] }))
        .filter((x) => x.rec);
      if (!recs.length) throw new Error('子树无行表记录');
      // 行区间连续性校验（含其他命令的稀疏子树不支持）
      const minL = Math.min(...recs.map((x) => x.rec.lineStart!));
      const maxL = Math.max(...recs.map((x) => x.rec.lineEnd!));
      if (maxL - minL + 1 !== recs.length) {
        throw new Error('子树行不连续（区间内混有其他命令），请先整理脚本');
      }
      // 函数体：argv[1] 前缀参数化（$path 裸词，勿走 quoteWord 转义）
      const body: string[] = [];
      for (const { rec } of recs) {
        const argv = rec.argv.slice();
        if (argv[1] && argv[1].startsWith(path)) argv[1] = '$path' + argv[1].slice(path.length);
        const rest = argv.slice(2).map(quoteWord).join(' ');
        body.push(`  ${argv[0]} ${argv[1]}${rest ? ' ' + rest : ''}`);
      }
      const procLines = [
        `# 组件函数（component.extract 提取：${path} → ${name}；path 为实例路径参数）`,
        `proc ${name} {path} {`,
        ...body,
        '}',
      ];
      const callLine = `${name} ${path}`;
      m.snapshot();
      m.spliceLines(minL, maxL, [callLine]);
      // proc 定义插在调用行**之前**（Tcl 运行时序：先定义后调用）
      m.lines.splice(minL - 1, 0, ...procLines);
      // 重投影：Tcl 全量重放（函数定义 + 调用；实例经 capture 展开重建）
      const script = m.serialize();
      await ctx.projection.reset();
      const { records } = await ctx.loadIR(script);
      m.load(records, script);
      return { name, path, call: callLine };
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
    private hooks: {
      flash: (m: string) => void;
      onChange: () => void;
      loadIR: (s: string) => { records: IRRecord[] } | Promise<{ records: IRRecord[] }>;
    },
  ) {
    for (const def of COMMANDS) this.byName.set(def.name, def);
  }

  catalog(): CommandCatalogEntry[] {
    return [...this.byName.values()].map(({ name, group, description, args }) => ({ name, group, description, args }));
  }

  async dispatch(name: string, args: Record<string, unknown> = {}): Promise<{ ok: boolean; result?: unknown; error?: string }> {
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
      const result = await def.apply(ctx, args);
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
