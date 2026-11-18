// views/code/CodeView.tsx —— 代码视图（活行表 + 函数关联 + 双向编辑）
//
// 只读态：行号/函数徽标/点击定义行选中实例。
// 编辑态：textarea 直接改 Tcl；自动/手动应用 → project.load 重投影，
// 设计改动在未 dirty 时同步回编辑框（双向同步）。
import { useEffect, useMemo, useRef, useState } from 'react';
import { useDesigner, selectPath, loadScript, queueScriptAfterReload } from '@/store/designer-store';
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
  badge: string;
  title: string;
  call?: boolean;
}

interface CodeMeta {
  annot: Map<number, CodeAnnot>;
  inProc: Set<number>;
  defLineToPaths: Map<number, string[]>;
}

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

  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState('');
  const [auto, setAuto] = useState(false);
  const [err, setErr] = useState('');
  const [trap, setTrap] = useState(false);
  const dirtyRef = useRef(false);
  const applyingRef = useRef(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const apply = async (text = draft) => {
    if (applyingRef.current) return false;
    // 手动应用先取消待触发的自动应用，避免连续两次 project.load
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    applyingRef.current = true;
    try {
      const r = await loadScript(text);
      if (r.ok) {
        dirtyRef.current = false;
        setErr('');
        setTrap(false);
        return true;
      }
      const msg = String(r.error);
      const isTrap = /unreachable|recursive use|panicked/i.test(msg);
      setTrap(isTrap);
      setErr(isTrap ? `${msg}（解释器异常，可重建 worker 恢复）` : msg);
      return false;
    } finally {
      applyingRef.current = false;
    }
  };

  // 设计侧改动 → 编辑框（未 dirty 时同步；dirty 时以用户输入为准）
  useEffect(() => {
    if (editing && !dirtyRef.current && ir) setDraft(ir.lines.join('\n'));
  }, [ir, editing]);

  // 自动应用（防抖）
  useEffect(() => {
    if (!editing || !auto || !dirtyRef.current) return;
    if (timerRef.current) clearTimeout(timerRef.current);
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      void apply(draft);
    }, 700);
    return () => {
      if (timerRef.current) clearTimeout(timerRef.current);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [draft, editing, auto]);

  const startEdit = () => {
    if (!ir) return;
    setDraft(ir.lines.join('\n'));
    setErr('');
    setTrap(false);
    dirtyRef.current = false;
    setEditing(true);
  };

  const exitEdit = async () => {
    if (dirtyRef.current && !(await apply())) return;
    setEditing(false);
  };

  const selectedRange = useMemo(() => {
    if (!ir || !selected) return null;
    const w = ir.byPath.get(selected);
    if (!w) return null;
    if (w.origin === 'function') {
      const rec = ir.expanded.find((r) => r.argv[1] === w.path);
      if (!rec || rec.defLine === undefined) return null;
      return [rec.defLine, rec.defLine + rec.text.split('\n').length - 1] as const;
    }
    const rec = ir.records[w.recIdx];
    return rec ? ([rec.lineStart ?? 0, rec.lineEnd ?? 0] as const) : null;
  }, [ir, selected]);

  if (!ir || !meta) return <div className="tl-note p-4">加载中…</div>;

  const bar = (
    <div className="code-bar">
      <button onClick={() => (editing ? void exitEdit() : startEdit())}>
        {editing ? '退出编辑' : '编辑代码'}
      </button>
      {editing && (
        <>
          <button onClick={() => void apply()}>应用 (Ctrl+Enter)</button>
          <label className="code-auto">
            <input type="checkbox" checked={auto} onChange={(e) => setAuto(e.target.checked)} />
            自动应用
          </label>
          <span className="code-hint">代码 ↔ 设计双向：应用后重投影；设计改动会同步回代码</span>
          {err && (
            <span className="code-err" title={err}>
              {err}
            </span>
          )}
          {trap && (
            <button onClick={() => void queueScriptAfterReload(draft)} title="重建 worker（全新解释器）并载入当前草稿">
              重建解释器
            </button>
          )}
        </>
      )}
    </div>
  );

  if (editing) {
    return (
      <div className="code-view editing">
        {bar}
        <textarea
          className="code-editor"
          spellCheck={false}
          value={draft}
          onChange={(e) => {
            dirtyRef.current = true;
            setDraft(e.target.value);
            setErr('');
            setTrap(false);
          }}
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
              e.preventDefault();
              void apply();
            }
          }}
        />
      </div>
    );
  }

  const nPad = String(ir.lines.length).length;
  return (
    <div className="code-view">
      {bar}
      <div className="code-rows">
        {ir.lines.map((line, i) => {
        const ln = i + 1;
        const on = selectedRange && ln >= selectedRange[0] && ln <= selectedRange[1];
        const annot = meta.annot.get(ln);
        return (
          <div
            key={i}
            className={'code-row' + (on ? ' on' : '') + (meta.inProc.has(ln) ? ' code-in-proc' : '')}
            onClick={() => {
              const insts = meta.defLineToPaths.get(ln);
              if (insts && insts.length) {
                const cur = selected ? insts.indexOf(selected) : -1;
                selectPath(insts[(cur + 1) % insts.length]);
                return;
              }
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
    </div>
  );
}
