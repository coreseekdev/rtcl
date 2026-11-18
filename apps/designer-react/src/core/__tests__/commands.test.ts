// core/__tests__/commands.test.ts —— CQRS 写侧验收（移植旧版八条）
import { describe, expect, it } from 'vitest';
import { CommandBus, toRuntimeProps, type Projection } from '../commands';
import { Model } from '../model';
import { parseIR } from '../ir-parse';
import type { IRRecord } from '../types';

// ── 测试夹具：Tcl 单行命令的最小分词（引号/大括号词） ─────────────
function splitWords(line: string): string[] {
  const words: string[] = [];
  let i = 0;
  while (i < line.length) {
    while (i < line.length && /\s/.test(line[i])) i++;
    if (i >= line.length) break;
    if (line[i] === '"') {
      let s = '';
      i++;
      while (i < line.length && line[i] !== '"') {
        if (line[i] === '\\' && i + 1 < line.length) { s += line[i + 1]; i += 2; } else { s += line[i]; i++; }
      }
      i++;
      words.push(s);
    } else if (line[i] === '{') {
      let depth = 0;
      let s = '';
      i++;
      while (i < line.length) {
        if (line[i] === '{') depth++;
        if (line[i] === '}') {
          if (depth === 0) { i++; break; }
          depth--;
        }
        s += line[i];
        i++;
      }
      words.push(s);
    } else {
      let s = '';
      while (i < line.length && !/\s/.test(line[i])) { s += line[i]; i++; }
      words.push(s);
    }
  }
  return words;
}

/** 构造与 design_load 同形的记录（含 UTF-8 字节 span）。 */
function mkRecords(script: string): IRRecord[] {
  const lines = script.split('\n');
  const records: IRRecord[] = [];
  const enc = new TextEncoder();
  let byteOff = 0;
  for (let i = 0; i < lines.length; i++) {
    const ln = lines[i];
    const trimmed = ln.trim();
    if (trimmed && !trimmed.startsWith('#')) {
      records.push({
        line: i + 1,
        start: byteOff,
        end: byteOff + enc.encode(ln).length,
        text: ln,
        argv: splitWords(ln),
      });
    }
    byteOff += enc.encode(ln).length + 1;
  }
  return records;
}

class FakeProjection implements Projection {
  execs: string[] = [];
  resets = 0;
  reset() { this.resets++; this.execs = []; }
  exec(tcl: string) { this.execs.push(tcl); }
}

const SCRIPT = `# 演示看板
ui::surface .s -title 运维看板
ui::row .s.head
ui::text .s.head.title -text 集群概览 -variant h3 -weight 1
ui::button .s.head.refresh -text "⟳ 刷新"
ui::row .s.body
ui::kv .s.body.info -path /info -keys {cluster nodes version} -weight 1
ui::table .s.body.pods -path /pods -columns {name status age} -weight 1
ui::model set /info/cluster prod-east
`;

async function setup() {
  const model = new Model();
  const proj = new FakeProjection();
  const flashes: string[] = [];
  const bus = new CommandBus(model, proj, {
    flash: (m) => flashes.push(m),
    onChange: () => undefined,
    loadIR: (script) => ({ records: mkRecords(script) }),
  });
  await bus.dispatch('project.load', { script: SCRIPT });
  return { model, proj, bus, flashes };
}

describe('CQRS 写侧', () => {
  it('project.load：IR 解析 + 树 + I1 无编辑恒等', async () => {
    const { model } = await setup();
    expect(model.widgets.length).toBe(7);
    expect(model.byPath.get('.s.head.title')?.kind).toBe('Text');
    expect(model.byPath.get('.s')?.children.map((c) => c.path)).toEqual(['.s.head', '.s.body']);
    expect(model.serialize()).toBe(SCRIPT);
  });

  it('widget.create：路径自动编号 + 行追加 + create op', async () => {
    const { model, proj, bus } = await setup();
    proj.execs = [];
    const r = await bus.dispatch('widget.create', { parent: '.s.body', kind: 'Button' });
    expect(r.ok).toBe(true);
    expect(r.result).toBe('.s.body.button1');
    expect(model.byPath.has('.s.body.button1')).toBe(true);
    expect(model.byPath.get('.s.body.button1')!.origin).toBe('root');
    expect(model.lines.at(-1)).toBe('ui::button .s.body.button1 -text "按钮"');
    expect(proj.execs).toContain('ui::button .s.body.button1 -text "按钮"');
    // I1：未触碰行原文保留
    expect(model.lines.slice(0, SCRIPT.split('\n').length)).toEqual(SCRIPT.split('\n'));
  });

  it('widget.setProp：只重写触碰行', async () => {
    const { model, bus } = await setup();
    const before = model.lines.slice();
    await bus.dispatch('widget.setProp', { path: '.s.head.title', opt: 'text', value: '总览' });
    const rec = model.byPath.get('.s.head.title')!;
    expect(model.records[rec.recIdx].text).toContain('-text "总览"');
    expect(model.lines.filter((l, i) => l !== before[i]).length).toBe(1);
  });

  it('widget.setProp：事件面选项走重建（delete+create）', async () => {
    const { proj, bus } = await setup();
    proj.execs = [];
    await bus.dispatch('widget.setProp', { path: '.s.head.refresh', opt: 'path', value: '/clicked' });
    expect(proj.execs[0]).toBe('ui::destroy .s.head.refresh');
    expect(proj.execs[1]).toContain('-path /clicked');
  });

  it('widget.delete：子树行移除 + 三处一致', async () => {
    const { model, bus } = await setup();
    await bus.dispatch('widget.delete', { path: '.s.body' });
    expect(model.byPath.has('.s.body')).toBe(false);
    expect(model.byPath.has('.s.body.info')).toBe(false);
    expect(model.lines.some((l) => l.includes('.s.body.info'))).toBe(false);
    expect(model.lines.some((l) => l.includes('.s.head'))).toBe(true);
  });

  it('widget.move：块对调 + gap 注释保留', async () => {
    const { model, bus } = await setup();
    // 在 body 与 head 之间插注释（gap 保真）
    const lines = model.lines.slice();
    lines.splice(lines.indexOf('ui::row .s.body'), 0, '# 分隔注释');
    model.lines = lines;
    model.reindexAll();
    const i = model.lines.indexOf('ui::row .s.body');
    await bus.dispatch('widget.move', { path: '.s.body', dir: 'up' });
    expect(model.lines.indexOf('ui::row .s.body')).toBeLessThan(model.lines.indexOf('ui::row .s.head'));
    expect(model.lines.includes('# 分隔注释')).toBe(true);
    expect(model.lines.length).toBe(lines.length);
    void i;
  });

  it('widget.reparent：路径整树重命名 + 行搬移', async () => {
    const { model, proj, bus } = await setup();
    proj.execs = [];
    const r = await bus.dispatch('widget.reparent', { path: '.s.body.info', parent: '.s.head', before: null });
    expect(r.ok).toBe(true);
    expect(model.byPath.has('.s.head.info')).toBe(true);
    expect(model.byPath.has('.s.body.info')).toBe(false);
    expect(model.byPath.get('.s.head')!.children.map((c) => c.path)).toContain('.s.head.info');
    expect(model.lines.some((l) => l.includes('ui::kv .s.head.info'))).toBe(true);
    // 同父 before 移动保持原名
    await bus.dispatch('widget.reparent', { path: '.s.head.info', parent: '.s.head', before: '.s.head.title' });
    expect(model.byPath.get('.s.head')!.children[0].path).toBe('.s.head.info');
    // 环拒绝：把自己移进自己 → result null，树不变
    const cyc = await bus.dispatch('widget.reparent', { path: '.s.head', parent: '.s.head', before: null });
    expect(cyc.result).toBeNull();
    expect(model.byPath.get('.s.head')!.children[0].path).toBe('.s.head.info');
  });

  it('history：undo/redo 链恢复 widget 数与行表', async () => {
    const { model, bus } = await setup();
    await bus.dispatch('widget.create', { parent: '.s.body', kind: 'Text' });
    expect(model.widgets.length).toBe(8);
    await bus.dispatch('widget.delete', { path: '.s.body.text1' });
    expect(model.widgets.length).toBe(7);
    await bus.dispatch('history.undo');
    expect(model.widgets.length).toBe(8);
    expect(model.byPath.has('.s.body.text1')).toBe(true);
    await bus.dispatch('history.redo');
    expect(model.widgets.length).toBe(7);
    await bus.dispatch('history.undo');
    expect(model.serialize()).toBe(SCRIPT + '\nui::text .s.body.text1 -text "文本"');
  });

  it('wire.add：ui::on 行 + Tcl 注册', async () => {
    const { model, proj, bus } = await setup();
    proj.execs = [];
    await bus.dispatch('wire.add', { path: '.s.head.refresh', event: 'click', handler: 'onRefresh' });
    expect(model.lines.at(-1)).toBe('ui::on .s.head.refresh click onRefresh');
    expect(proj.execs[0]).toBe('::ui::on .s.head.refresh click onRefresh');
  });

  it('layout.align：容器主轴/交叉轴（非容器拒绝）', async () => {
    const { model, proj, bus } = await setup();
    proj.execs = [];
    const r = await bus.dispatch('layout.align', { path: '.s.body', justify: 'between' });
    expect(r.ok).toBe(true);
    expect(proj.execs[0]).toBe('ui::configure .s.body -justify between');
    expect(model.byPath.get('.s.body')!.props.justify).toBe('between');
    expect((await bus.dispatch('layout.align', { path: '.s.body', items: 'center' })).ok).toBe(true);
    // 非容器拒绝
    expect((await bus.dispatch('layout.align', { path: '.s.head.title', items: 'center' })).ok).toBe(false);
  });

  it('surface.create：多窗体编号 + 尺寸参数', async () => {
    const { model, proj, bus } = await setup();
    proj.execs = [];
    const r = await bus.dispatch('surface.create', { width: '480', height: '320' });
    expect(r.result).toBe('.s2');
    expect(proj.execs[0]).toContain('-width 480');
    expect(proj.execs[0]).toContain('-height 320');
    expect(model.byPath.get('.s2')!.props.width).toBe('480');
  });

  it('surface.create：多窗体编号', async () => {
    const { model, bus } = await setup();
    expect((await bus.dispatch('surface.create', {})).result).toBe('.s2');
    expect((await bus.dispatch('surface.create', {})).result).toBe('.s3');
    expect(model.widgets.filter((w) => w.kind === 'Surface').length).toBe(3);
  });

  it('双源 IR：函数展开实例（origin=function）进树不进行表', async () => {
    const src = `proc card {path} {
  ui::card $path
  ui::text $path.t -text Hi
}
ui::surface .s -title T
card .s.a`;
    // 模拟 capture：root 记录 + 函数体展开记录（root=false）
    const rootRecs = mkRecords('ui::surface .s -title T\ncard .s.a');
    rootRecs.forEach((r) => { r.root = true; });
    const expanded = [
      { line: 2, start: 0, end: 0, root: false, text: 'ui::card .s.a', argv: ['ui::card', '.s.a'] },
      { line: 3, start: 0, end: 0, root: false, text: 'ui::text .s.a.t -text Hi', argv: ['ui::text', '.s.a.t', '-text', 'Hi'] },
    ] as IRRecord[];
    const parsed = parseIR([...rootRecs, ...expanded], src);
    expect(parsed.records.length).toBe(2);            // 行表仅 root
    expect(parsed.expanded.length).toBe(2);           // 展开记录单列
    expect(parsed.byPath.has('.s.a')).toBe(true);
    expect(parsed.byPath.get('.s.a')!.origin).toBe('function');
    expect(parsed.byPath.get('.s.a.t')!.origin).toBe('function');
    expect(parsed.byPath.get('.s.a')!.recIdx).toBe(-1);
  });

  it('函数关联：展开记录推导 defProc/defLine/callLine', async () => {
    const src = 'proc card {path} {\n  ui::card $path\n}\nui::surface .s\ncard .s.a';
    const rootRecs = [
      { line: 1, start: 0, end: 40, root: 1, text: 'proc card {path} {\n  ui::card $path\n}', argv: ['proc', 'card', 'path', '\n  ui::card $path\n'] },
      { line: 4, start: 41, end: 60, root: 1, text: 'ui::surface .s', argv: ['ui::surface', '.s'] },
      { line: 5, start: 61, end: 74, root: 1, text: 'card .s.a', argv: ['card', '.s.a'] },
    ] as IRRecord[];
    const expanded = [
      { line: 2, start: 0, end: 0, root: 0, text: 'ui::card $path', argv: ['ui::card', '.s.a'] },
    ] as IRRecord[];
    const parsed = parseIR([...rootRecs, ...expanded], src);
    const w = parsed.byPath.get('.s.a')!;
    expect(w.origin).toBe('function');
    expect(w.defProc).toBe('card');
    expect(w.defLine).toBe(2);      // proc lineStart 1 + 匹配行偏移 1
    expect(w.callLine).toBe(5);     // 调用行
  });

  it('函数关联：proc 体内调用（无根记录）的 callLine 按源行定位', async () => {
    const src = 'proc card {path} {\n  ui::card $path\n}\nproc dash {} {\n  card .s.a\n}\ndash';
    const cardBody = 'proc card {path} {\n  ui::card $path\n}';
    const dashBody = 'proc dash {} {\n  card .s.a\n}';
    const dashCallStart = src.lastIndexOf('\ndash') + 1;
    const rootRecs = [
      { line: 1, start: 0, root: 1, text: cardBody, argv: ['proc', 'card', 'path', '\n  ui::card $path\n'] },
      { line: 4, start: src.indexOf('proc dash'), root: 1, text: dashBody, argv: ['proc', 'dash', '', '\n  card .s.a\n'] },
      { line: 7, start: dashCallStart, root: 1, text: 'dash', argv: ['dash'] },
    ] as IRRecord[];
    const expanded = [
      { line: 2, start: 0, root: 0, text: 'ui::card $path', argv: ['ui::card', '.s.a'] },
    ] as IRRecord[];
    const parsed = parseIR([...rootRecs, ...expanded], src);
    const w = parsed.byPath.get('.s.a')!;
    expect(w.defProc).toBe('card');
    expect(w.defLine).toBe(2);
    expect(w.callLine).toBe(5);     // 调用发生在 dash 体内，只能按「proc 名 + 路径」定位
  });

  it('component.extract：子树 → proc + 调用行（行表手术）', async () => {
    const { model, bus } = await setup();
    const r = await bus.dispatch('component.extract', { path: '.s.head', name: 'headBar' });
    expect(r.ok).toBe(true);
    const text = model.serialize();
    expect(text).toContain('proc headBar {path} {');
    expect(text).toContain('headBar .s.head');
    expect(text).toContain('ui::text $path.title');   // 子路径参数化
    // 原顶层子命令已移入函数体（顶层不再出现）
    expect(text.split('\n').filter((l) => l === 'ui::row .s.head').length).toBe(0);
    // 根 surface 仍在顶层
    expect(text).toContain('ui::surface .s -title 运维看板');
  });

  it('函数实例守卫：setProp 运行时改不进行表', async () => {
    const src = 'ui::surface .s\ncard .s.a';
    const rootRecs = mkRecords(src);
    rootRecs.forEach((r) => { r.root = true; });
    const expanded = [
      { line: 1, start: 0, end: 0, root: false, text: 'ui::card .s.a', argv: ['ui::card', '.s.a'] },
    ] as IRRecord[];
    const m = new Model();
    m.load([...rootRecs, ...expanded], src);
    const bus2 = new CommandBus(m, new FakeProjection(), {
      flash: () => undefined, onChange: () => undefined,
      loadIR: () => ({ records: [...rootRecs, ...expanded] }),
    });
    const before = m.serialize();
    const r = await bus2.dispatch('widget.setProp', { path: '.s.a', opt: 'weight', value: '2' });
    expect(r.ok).toBe(true);
    expect(m.serialize()).toBe(before);               // 行表未动
  });

  it('toRuntimeProps：path→bind / json 解析 / list 拆分', async () => {
    const p = toRuntimeProps({ path: '/pods', columns: 'name status age', vegalite: '{"mark":"bar"}', weight: '1' });
    expect(p.bind).toBe('/pods');
    expect(p.columns).toEqual(['name', 'status', 'age']);
    expect(p.vegalite).toEqual({ mark: 'bar' });
    expect(p.weight).toBe('1');
  });

});
