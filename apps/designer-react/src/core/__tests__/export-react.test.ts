// core/__tests__/export-react.test.ts —— 导出包结构/交互绑定验收
import { describe, expect, it } from 'vitest';
import { Model } from '../model';
import { exportReactFiles } from '../export-react';
import type { IRRecord } from '../types';

/** 最小 Tcl 分词（与 design_load 记录同形）。 */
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
        if (line[i] === '\\' && i + 1 < line.length) {
          s += line[i + 1];
          i += 2;
        } else {
          s += line[i];
          i++;
        }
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
          if (depth === 0) {
            i++;
            break;
          }
          depth--;
        }
        s += line[i];
        i++;
      }
      words.push(s);
    } else {
      let s = '';
      while (i < line.length && !/\s/.test(line[i])) {
        s += line[i];
        i++;
      }
      words.push(s);
    }
  }
  return words;
}

function mkRecords(script: string): IRRecord[] {
  const lines = script.split('\n');
  const enc = new TextEncoder();
  const records: IRRecord[] = [];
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

const SCRIPT = `ui::surface .a -title A
ui::button .a.refresh -text 刷新 -command @refresh
ui::surface .b -title B
ui::row .b.row
ui::button .b.ok -text 确定
ui::on .b.ok click {do_ok 1}
ui::model set /x 1`;

function loadModel(): Model {
  const m = new Model();
  m.load(mkRecords(SCRIPT), SCRIPT);
  return m;
}

const FRAMES = {
  '.a': { x: 8, y: 8, w: 320, h: 200, z: 5 },
  '.b': { x: 400, y: 8, w: 320, h: 200, z: 6, ws: 1, collapsed: true },
};

describe('exportReactFiles', () => {
  it('画布模式：Desktop/Window + 帧属性 + 工作区', () => {
    const files = exportReactFiles(loadModel(), { layout: 'canvas', bg: '#222222', surfaces: FRAMES });
    const app = files['src/App.tsx'];
    expect(app).toContain('<Desktop workspaces={2}>');
    expect(app).toContain('<Window id=".a" title="A" x={8} y={8} width={320} height={200} z={5}>');
    // ws=1 + collapsed → ws 属性与 minimized 简写
    expect(app).toContain('<Window id=".b" title="B" x={400} y={8} width={320} height={200} z={6} ws={1} minimized>');
    expect(files['src/wm.tsx']).toContain('export function Desktop');
    expect(files['src/wm.tsx']).toContain('export function Window');
    // 画布模式 Window 已提供画框：surface 不再包一层（避免双标题/双边框）
    expect(app).not.toContain('className="surface-title"');
    expect(files['src/index.css']).toContain('.win-resize');
    expect(files['src/index.css']).toContain('.ws-bar');
    expect(files['src/index.css']).toContain('--world-bg: #222222');
  });

  it('交互：-command 与 ui::on 绑定到 runAll，并生成 commands.ts', () => {
    const files = exportReactFiles(loadModel(), { layout: 'canvas', surfaces: FRAMES });
    const app = files['src/App.tsx'];
    expect(app).toContain('import { runAll } from \'./commands\';');
    expect(app).toContain(
      'onClick={() => runAll(["refresh"], { path: ".a.refresh", event: \'click\' })}',
    );
    expect(app).toContain('onClick={() => runAll(["cmd1"], { path: ".b.ok", event: \'click\' })}');
    const cmd = files['src/commands.ts'];
    expect(cmd).toContain('"refresh": (ctx) =>');
    expect(cmd).toContain('"cmd1": (ctx) =>');
    expect(cmd).toContain('"cmd1": "do_ok 1"');
    expect(cmd).toContain('export function runAll');
  });

  it('流式模式：不生成 wm.tsx/Desktop，但保留交互绑定', () => {
    const files = exportReactFiles(loadModel(), { layout: 'flow' });
    expect(files['src/wm.tsx']).toBeUndefined();
    const app = files['src/App.tsx'];
    expect(app).not.toContain('<Desktop');
    expect(app).toContain('className="board"');
    expect(app).toContain('runAll(["refresh"]');
  });
});

// ── L1 数据/交互组件（Tree/Chart/Trace/Confirm/Form/Table 行动作）──
const L1_SCRIPT = `ui::surface .s -title 数据
ui::tree .s.tree -path /tree
ui::chart .s.chart -vegalite {{"data":{"name":"/rate"},"mark":"bar","encoding":{"x":{"field":"t"},"y":{"field":"v","type":"quantitative"}}}}
ui::trace .s.trace -path /trace
ui::confirm .s.confirm -danger true -preview {{"count":3}} -command @confirmOk
ui::on .s.confirm cancel {confirmCancel}
ui::form .s.form -path /params -schema {{"type":"object","properties":{"window":{"type":"string","title":"Window"},"threshold":{"type":"number"}},"required":["window"]}} -command @submit
ui::table .s.table -path /pods -columns {name status} -rowactions {open {openRow} del {delRow}}
ui::on .s.table rowclick {rowClick}
ui::model set /tree/a/b 1
ui::model set /rate/0 {{"t":"00","v":0.21}}
ui::model set /trace/0 {{"name":"root","start_ms":0,"dur_ms":100,"children":[{"name":"db","start_ms":10,"dur_ms":40}]}}
ui::model set /pods/0 {{"name":"api","status":"Running"}}`;

function l1Files(): Record<string, string> {
  const m = new Model();
  m.load(mkRecords(L1_SCRIPT), L1_SCRIPT);
  return exportReactFiles(m, { layout: 'flow' });
}

describe('exportReactFiles · L1 数据/交互组件', () => {
  it('Tree/Chart/Trace/Confirm/Form 映射到运行时组件', () => {
    const app = l1Files()['src/App.tsx'];
    expect(app).toContain('import { useData, resolvePath, setModel, asLines, asRecord, asRows } from \'./data\';');
    expect(app).toContain('const data = useData();');
    expect(app).toContain('<TreeView value={resolvePath(data, "/tree")} />');
    expect(app).toContain('<ChartView spec={{"data":{"name":"/rate"},"mark":"bar"');
    expect(app).toContain('<TraceView spans={resolvePath(data, "/trace")} />');
    expect(app).toContain('<ConfirmView danger={true} preview={{"count":3}}');
    expect(app).toContain('event: \'ok\'');
    expect(app).toContain('event: \'cancel\'');
    expect(app).toContain('<FormView schema={{"type":"object"');
    expect(app).toContain('initial={asRecord(resolvePath(data, "/params"))}');
    expect(app).toContain('onFieldChange={(k, v) => setModel("/params" + "/" + k, v)}');
    expect(app).toContain('event: \'commit\'');
  });

  it('Table 行动作/行点击绑定 row<action> 与 rowclick', () => {
    const app = l1Files()['src/App.tsx'];
    expect(app).toContain('className="row-action"');
    expect(app).toContain('event: \'rowopen\', detail: i');
    expect(app).toContain('event: \'rowdel\', detail: i');
    expect(app).toContain('event: \'rowclick\', detail: i');
    const cmd = l1Files()['src/commands.ts'];
    expect(cmd).toContain('"confirmOk"');
    expect(cmd).toContain('"submit"');
    expect(cmd).toContain('"openRow"');
    expect(cmd).toContain('"delRow"');
    expect(cmd).toContain('"rowClick"');
  });

  it('ui.tsx 导出数据组件运行时', () => {
    const ui = l1Files()['src/components/ui.tsx'];
    for (const name of ['TreeView', 'ChartView', 'TraceView', 'ConfirmView', 'FormView']) {
      expect(ui).toContain(`export function ${name}`);
    }
    const css = l1Files()['src/index.css'];
    expect(css).toContain('.tree-row');
    expect(css).toContain('.trace-bar');
    expect(css).toContain('.form-field');
  });

  it('data.ts 提供响应式 model（useData/setModel/resolvePath）', () => {
    const files = l1Files();
    const data = files['src/data.ts'];
    expect(data).toContain('export function useData');
    expect(data).toContain('export function setModel');
    expect(data).toContain('export function resolvePath');
    expect(data).toContain('__model');
    expect(files['src/commands.ts']).toContain("import { setModel } from './data'");
  });
});
