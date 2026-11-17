// views/script/ScriptView.tsx —— 脚本 tab（可编辑源 → 载入重投影）
import { useEffect, useRef } from 'react';
import { useDesigner, setScript, getState } from '@/store/designer-store';

export function ScriptView() {
  const script = useDesigner((s) => s.script);
  const ir = useDesigner((s) => s.ir);
  const ta = useRef<HTMLTextAreaElement>(null);

  // 行表 → textarea 同步（非聚焦时；与旧版纪律一致）
  useEffect(() => {
    if (!ir) return;
    const el = ta.current;
    if (el && document.activeElement !== el) {
      const text = ir.lines.join('\n');
      if (text !== el.value) el.value = text;
      if (getState().script !== text) setScript(text);
    }
  }, [ir]);

  return (
    <div className="script-view">
      <div className="script-actions">
        <span className="hint">编辑后点顶栏「载入」重投影</span>
      </div>
      <textarea
        ref={ta}
        className="script-input"
        spellCheck={false}
        defaultValue={script}
        onChange={(e) => setScript(e.target.value)}
      />
    </div>
  );
}
