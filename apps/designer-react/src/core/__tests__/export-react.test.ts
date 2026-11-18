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
