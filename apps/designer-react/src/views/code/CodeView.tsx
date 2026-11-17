// views/code/CodeView.tsx —— 代码视图（活行表 + 选中行高亮）
import { useMemo } from 'react';
import { useDesigner } from '@/store/designer-store';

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

export function CodeView() {
  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);

  const selectedRange = useMemo(() => {
    if (!ir || !selected) return null;
    const w = ir.byPath.get(selected);
    if (!w) return null;
    const rec = ir.records[w.recIdx];
    return rec ? [rec.lineStart ?? 0, rec.lineEnd ?? 0] : null;
  }, [ir, selected]);

  if (!ir) return <div className="tl-note p-4">加载中…</div>;
  const nPad = String(ir.lines.length).length;
  return (
    <div className="code-view">
      {ir.lines.map((line, i) => {
        const ln = i + 1;
        const on = selectedRange && ln >= selectedRange[0] && ln <= selectedRange[1];
        return (
          <div key={i} className={'code-row' + (on ? ' on' : '')}>
            <span className="code-no">{String(ln).padStart(nPad, ' ')}</span>
            <span className="code-tx" dangerouslySetInnerHTML={{ __html: tint(line) || '&nbsp;' }} />
          </div>
        );
      })}
    </div>
  );
}
