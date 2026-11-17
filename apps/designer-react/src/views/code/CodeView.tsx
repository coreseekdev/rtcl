// views/code/CodeView.tsx —— 代码视图（活行表 + 函数关联）
//
// 函数关联（组件函数模型）：选中 ƒ 实例 → 高亮其**定义行**（proc 体内）；
// 调用行注解 `→ proc NAME @行N · ×实例数`；proc 体视觉分组（左描边）；
// 点击定义行 → 选中对应实例。

import { useMemo } from 'react';
import { useDesigner, selectPath } from '@/store/designer-store';
import { parentPath } from '@/core/ir-parse';
import type { ModelView } from '@/core/model';

const esc = (s: string) =>
  s.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' })[c]!);

function tint(line: string): string {
  let s = esc(line);
  if (/^\s*#/.test(line)) return `<span class="c-com">${s}</span>`;
  s = s.replace(/"([^"]*)"/g, '<span class="c-str">"$1"</span>');
  s = s.replace(/(^|\s)(ui::[a-z]+)/g, '$1<span class="c-cmd">$2</span>');
  s = s.replace(/(^|\s)(-[a-z]+)/g, '$1<span class="c-opt">$2</span>');
  return s;
}

interface CodeAnnot {
  /** 行号旁紧凑徽标（ƒ×2 / →6） */
  badge: string;
  /** 完整说明（tooltip） */
  title: string;
  call?: boolean;
}

interface CodeMeta {
  /** 行号 → 注解（调用行/定义行头） */
  annot: Map<number, CodeAnnot>;
  /** 行号 → 是否为 proc 体（视觉分组） */
  inProc: Set<number>;
  /** 定义行号 → 实例 path 列表（点行反向选中/轮换） */
  defLineToPaths: Map<number, string[]>;
}

/** 实例数 = defProc 相同、且父节点不属于同一 proc 的展开组件（即每次调用的子树根）。 */
function instanceCount(ir: ModelView, name: string): number {
  let n = 0;
  for (const w of ir.widgets) {
    if (w.defProc !== name) continue;
    const parent = ir.byPath.get(parentPath(w.path));
    if (!parent || parent.defProc !== name) n++;
  }
  return n;
}

function buildMeta(ir: ModelView): CodeMeta {
  const annot = new Map<number, CodeAnnot>();
  const inProc = new Set<number>();
  const defLineToPaths = new Map<number, string[]>();

  // proc 记录：行区间 + 名 + 实例数
  const procs = ir.records.filter((r) => r.cls === 'other' && r.argv[0] === 'proc' && r.argv.length >= 2);
  for (const p of procs) {
    const name = String(p.argv[1]);
    const count = instanceCount(ir, name);
    const start = p.lineStart ?? 1;
    const end = p.lineEnd ?? start;
    for (let ln = start; ln <= end; ln++) inProc.add(ln);
    annot.set(start, {
      badge: count ? `ƒ×${count}` : 'ƒ',
      title: `proc ${name}${count ? ` · ${count} 个实例` : ''} · 函数定义（点体内行选中实例）`,
    });
  }

  // 调用行：根记录 argv[0] 命中 proc 名 → 注解（→ 定义行）
  const procByName = new Map(procs.map((p) => [String(p.argv[1]), p]));
  for (const rec of ir.records) {
    if (rec.cls !== 'other' || rec.argv[0] === 'proc') continue;
    const p = procByName.get(String(rec.argv[0]));
    if (!p) continue;
    const count = instanceCount(ir, String(rec.argv[0]));
    annot.set(rec.lineStart ?? 1, {
      badge: `→${p.lineStart}`,
      title: `调用 proc ${rec.argv[0]}（定义行 ${p.lineStart}）${count ? ` · ${count} 个实例` : ''}`,
      call: true,
    });
  }

  // 定义行 → 实例（同一行可被多次调用展开）
  for (const w of ir.widgets) {
    if (w.origin !== 'function' || w.defLine === undefined) continue;
    const list = defLineToPaths.get(w.defLine);
    if (list) {
      if (!list.includes(w.path)) list.push(w.path);
    } else {
      defLineToPaths.set(w.defLine, [w.path]);
    }
  }
  return { annot, inProc, defLineToPaths };
}

export function CodeView() {
  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);
  const meta = useMemo(() => (ir ? buildMeta(ir) : null), [ir]);

  const selectedRange = useMemo(() => {
    if (!ir || !selected) return null;
    const w = ir.byPath.get(selected);
    if (!w) return null;
    // 函数实例：高亮定义行区间（rec 文本行数）
    if (w.origin === 'function') {
      const rec = ir.expanded.find((r) => r.argv[1] === w.path);
      if (!rec || rec.defLine === undefined) return null;
      return [rec.defLine, rec.defLine + rec.text.split('\n').length - 1] as const;
    }
    const rec = ir.records[w.recIdx];
    return rec ? ([rec.lineStart ?? 0, rec.lineEnd ?? 0] as const) : null;
  }, [ir, selected]);

  if (!ir || !meta) return <div className="tl-note p-4">加载中…</div>;
  const nPad = String(ir.lines.length).length;
  return (
    <div className="code-view">
      {ir.lines.map((line, i) => {
        const ln = i + 1;
        const on = selectedRange && ln >= selectedRange[0] && ln <= selectedRange[1];
        const annot = meta.annot.get(ln);
        return (
          <div
            key={i}
            className={'code-row' + (on ? ' on' : '') + (meta.inProc.has(ln) ? ' code-in-proc' : '')}
            onClick={() => {
              // 定义行 → 选中实例（同一行多次展开时点击轮换）
              const insts = meta.defLineToPaths.get(ln);
              if (insts && insts.length) {
                const cur = selected ? insts.indexOf(selected) : -1;
                selectPath(insts[(cur + 1) % insts.length]);
                return;
              }
              // 根记录行 → 选中对应组件
              const hit = ir.widgets.find((w) => {
                if (w.origin !== 'root') return false;
                const rec = ir.records[w.recIdx];
                return rec && ln >= (rec.lineStart ?? 0) && ln <= (rec.lineEnd ?? 0);
              });
              selectPath(hit ? hit.path : null);
            }}
          >
            <span className="code-no">{String(ln).padStart(nPad, ' ')}</span>
            {annot && (
              <span className={'code-badge' + (annot.call ? ' call' : '')} title={annot.title}>
                {annot.badge}
              </span>
            )}
            <span className="code-tx" dangerouslySetInnerHTML={{ __html: tint(line) || '&nbsp;' }} />
          </div>
        );
      })}
    </div>
  );
}
