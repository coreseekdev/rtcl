// views/wire/WireView.tsx —— 事件连线（二部图 + 添加边）
import { useState } from 'react';
import { Button } from '@/ui/button';
import { Input, Select } from '@/ui/primitives';
import { collectEdges } from '@/core/ir-parse';
import { useDesigner, addWire, selectPath } from '@/store/designer-store';

const KIND_EVENTS: Record<string, string[]> = {
  Button: ['click'],
  Field: ['commit'],
  Checkbox: ['commit'],
  Table: ['rowclick'],
  Log: ['lineclick'],
  Tree: ['nodeclick'],
  Confirm: ['ok', 'cancel'],
  Form: ['commit'],
};

const handlerLabel = (h: string) => {
  const s = String(h).trim();
  return /^[A-Za-z_][\w:]*$/.test(s) ? s : s.replace(/\s+/g, ' ').slice(0, 24) + (s.length > 24 ? '…' : '');
};

const NODE_H = 30;

export function WireView() {
  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);
  const [event, setEvent] = useState('click');
  const [handler, setHandler] = useState('');

  if (!ir) return <div className="tl-note">加载中…</div>;
  const edges = collectEdges(ir.widgets, ir.records);
  const left = [...new Set(edges.map((e) => e.path + ' · ' + e.event))];
  const right = [...new Set(edges.map((e) => handlerLabel(e.handler)))];
  const w = selected ? ir.byPath.get(selected) : null;
  const events = w ? KIND_EVENTS[w.kind] ?? ['click'] : ['click'];

  return (
    <div>
      {edges.length === 0 && !w && (
        <div className="tl-note">尚无事件边：选中组件后用下方表单添加（-command / ui::on）</div>
      )}
      <div className="flex items-start">
        <div className="flex w-[260px] shrink-0 flex-col gap-1">
          {left.map((l) => (
            <div
              key={l}
              className="flex h-[26px] cursor-pointer items-center overflow-hidden text-ellipsis whitespace-nowrap rounded-md border border-border-strong bg-panel px-2 font-mono text-[10px] hover:bg-hover"
              onClick={() => selectPath(l.split(' · ')[0])}
            >
              {l}
            </div>
          ))}
        </div>
        <svg width={260} height={Math.max(left.length, right.length, 1) * NODE_H} className="overflow-visible">
          {edges.map((e, i) => {
            const li = left.indexOf(e.path + ' · ' + e.event);
            const ri = right.indexOf(handlerLabel(e.handler));
            if (li < 0 || ri < 0) return null;
            const x1 = 0;
            const y1 = li * NODE_H + NODE_H / 2;
            const x2 = 260;
            const y2 = ri * NODE_H + NODE_H / 2;
            return (
              <path
                key={i}
                d={`M ${x1} ${y1} C ${x1 + 90} ${y1}, ${x2 - 90} ${y2}, ${x2} ${y2}`}
                fill="none"
                stroke={selected && e.path === selected ? '#2b6cb8' : '#c9cbc7'}
                strokeWidth={selected && e.path === selected ? 2 : 1.5}
                className="cursor-pointer"
                onClick={() => selectPath(e.path)}
              />
            );
          })}
        </svg>
        <div className="flex w-[200px] shrink-0 flex-col gap-1">
          {right.map((r) => (
            <div key={r} className="flex h-[26px] items-center overflow-hidden text-ellipsis whitespace-nowrap rounded-md border border-border-strong bg-panel px-2 font-mono text-[10px] text-[#2b6cb8]">
              {r}
            </div>
          ))}
        </div>
      </div>
      {w && (
        <div className="mt-2.5 flex items-center gap-2 border-t border-border pt-2">
          <Select value={event} onChange={(e) => setEvent(e.target.value)} className="w-24">
            {events.map((ev) => (
              <option key={ev} value={ev}>{ev}</option>
            ))}
          </Select>
          <Input placeholder="handler（proc 名或脚本）" value={handler} onChange={(e) => setHandler(e.target.value)} className="w-56" />
          <Button
            size="sm"
            variant="outline"
            onClick={() => {
              if (!handler.trim()) return;
              addWire(w.path, event, handler.trim());
              setHandler('');
            }}
          >
            + 添加边
          </Button>
        </div>
      )}
    </div>
  );
}
