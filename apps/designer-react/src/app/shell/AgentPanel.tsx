// shell/AgentPanel.tsx —— Agent 面板：Chat | Search 合并，共用同一记录样式
//
// 两者都是 append-only：Chat 追加消息，Search 追加查询与结果。
// Chat 支持 /invoke {name,args} 执行设计器命令、/search 关键词 跳转搜索。
import { useRef, useState } from 'react';
import { MessageSquare, Search as SearchIcon, X } from 'lucide-react';
import { getState, selectPath } from '@/store/designer-store';

type Tab = 'chat' | 'search';

interface ResultItem {
  label: string;
  path?: string;
  command?: string;
}

interface Entry {
  id: number;
  kind: 'user' | 'assistant' | 'result';
  text: string;
  items?: ResultItem[];
}

let seq = 0;
const mk = (e: Omit<Entry, 'id'>): Entry => ({ ...e, id: seq++ });

export function AgentPanel({ onClose }: { onClose: () => void }) {
  const [tab, setTab] = useState<Tab>('chat');
  const [chat, setChat] = useState<Entry[]>([
    mk({
      kind: 'assistant',
      text: 'Chat 就绪：输入追加消息；/invoke {name,args} 执行命令；/search 关键词 搜索。',
    }),
  ]);
  const [search, setSearch] = useState<Entry[]>([]);
  const [input, setInput] = useState('');
  const listRef = useRef<HTMLDivElement>(null);

  const append = (which: Tab, e: Omit<Entry, 'id'>) => {
    const entry = mk(e);
    if (which === 'chat') setChat((v) => [...v, entry]);
    else setSearch((v) => [...v, entry]);
    requestAnimationFrame(() => {
      const el = listRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    });
  };

  const runSearch = (q: string) => {
    const needle = q.toLowerCase();
    const st = getState();
    const widgets = (st.ir?.widgets ?? [])
      .filter(
        (w) =>
          w.path.toLowerCase().includes(needle) ||
          w.kind.toLowerCase().includes(needle) ||
          Object.values(w.props).some((v) => String(v).toLowerCase().includes(needle)),
      )
      .slice(0, 30);
    const api = (window as unknown as { designer?: { catalog?: () => { name: string; description: string }[] } })
      .designer;
    const cmds = (api?.catalog?.() ?? [])
      .filter((c) => c.name.toLowerCase().includes(needle) || c.description.toLowerCase().includes(needle))
      .slice(0, 15);
    append('search', { kind: 'user', text: q });
    append('search', {
      kind: 'result',
      text: `${widgets.length} 个组件 · ${cmds.length} 条命令`,
      items: [
        ...widgets.map((w) => ({ label: `${w.kind}  ${w.path}`, path: w.path })),
        ...cmds.map((c) => ({ label: `${c.name} — ${c.description}`, command: c.name })),
      ],
    });
  };

  const submit = () => {
    const text = input.trim();
    if (!text) return;
    setInput('');
    if (tab === 'search') {
      runSearch(text);
      return;
    }
    append('chat', { kind: 'user', text });
    if (text.startsWith('/search ')) {
      const q = text.slice('/search '.length).trim();
      setTab('search');
      runSearch(q);
      return;
    }
    if (text.startsWith('/invoke ')) {
      try {
        const cmd = JSON.parse(text.slice('/invoke '.length)) as {
          name: string;
          args?: Record<string, unknown>;
        };
        const api = (window as unknown as { designer?: { invoke: (n: string, a?: Record<string, unknown>) => { ok: boolean; result?: unknown; error?: string } } }).designer;
        const r = api?.invoke(cmd.name, cmd.args ?? {});
        append('chat', {
          kind: 'assistant',
          text: `${cmd.name} → ${r?.ok ? 'ok' : 'fail'} ${
            r?.result !== undefined ? JSON.stringify(r.result) : (r?.error ?? '')
          }`,
        });
      } catch (e) {
        append('chat', { kind: 'assistant', text: `/invoke 解析失败：${String(e)}` });
      }
      return;
    }
    append('chat', {
      kind: 'assistant',
      text: `（Agent 后端未接入）已记录 ${text.length} 字。可用 /invoke {name,args} 执行设计器命令，/search 关键词 搜索。`,
    });
  };

  const entries = tab === 'chat' ? chat : search;

  return (
    <div className="agent-pop">
      <div className="agent-head">
        <div className="agent-tabs">
          <button className={tab === 'chat' ? 'on' : ''} onClick={() => setTab('chat')}>
            <MessageSquare size={12} /> Chat <span className="cnt">{chat.length}</span>
          </button>
          <button className={tab === 'search' ? 'on' : ''} onClick={() => setTab('search')}>
            <SearchIcon size={12} /> Search <span className="cnt">{search.length}</span>
          </button>
        </div>
        <button className="panel-collapse" title="关闭 Agent 面板" onClick={onClose}>
          <X size={13} />
        </button>
      </div>

      <div className="agent-list" ref={listRef}>
        {entries.length === 0 && <div className="agent-empty">输入关键词搜索组件/命令。</div>}
        {entries.map((e) => (
          <div key={e.id} className={'agent-entry ' + e.kind}>
            <div className="agent-role">{e.kind === 'user' ? '你' : e.kind === 'assistant' ? 'Agent' : '结果'}</div>
            <div className="agent-text">{e.text}</div>
            {e.items && e.items.length > 0 && (
              <div className="agent-items">
                {e.items.map((it, i) => (
                  <button
                    key={i}
                    className="agent-item"
                    onClick={() => {
                      if (it.path) selectPath(it.path);
                      else if (it.command) {
                        setTab('chat');
                        setInput(`/invoke ${JSON.stringify({ name: it.command, args: {} })}`);
                      }
                    }}
                    title={it.path ? `选中 ${it.path}` : '填入 Chat 命令'}
                  >
                    {it.label}
                  </button>
                ))}
              </div>
            )}
          </div>
        ))}
      </div>

      <div className="agent-input">
        <input
          value={input}
          placeholder={tab === 'chat' ? '消息或 /invoke {name,args} / /search 关键词' : '搜索组件路径/kind/props 或命令'}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') submit();
          }}
        />
        <button onClick={submit}>追加</button>
      </div>
    </div>
  );
}
