// app/App.tsx —— 全屏 World 画布 + 浮动 dock（CDE）+ 全局快捷键
// CQRS：本组件只读 store + 发命令；不持有领域状态。

import { useEffect } from 'react';
import { boot, useDesigner, deleteSelected, undo, redo, cancelInsert } from '@/store/designer-store';
import { SHELL_CONFIG, shellCssVars } from './shell.config';
import { Topbar } from './shell/Topbar';
import { CenterStage } from './shell/CenterStage';
import { Tools } from './shell/Tools';
import { ShellHost } from './shell/ShellHost';

export default function App() {
  const status = useDesigner((s) => s.status);
  const error = useDesigner((s) => s.error);
  const selected = useDesigner((s) => s.selected);
  const insertKind = useDesigner((s) => s.insertKind);
  const chrome = useDesigner((s) => s.chrome);
  // 真自举：?shell=design → chrome 由 designer.tcl（设计数据）渲染
  const shellFromDesign = typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('shell') === 'design';

  useEffect(() => {
    void boot();
  }, []);

  // 全局快捷键
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      const tag = (document.activeElement as HTMLElement | null)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
      if (ev.key === 'Escape') {
        cancelInsert();
        return;
      }
      if ((ev.key === 'Delete' || ev.key === 'Backspace') && selected) {
        ev.preventDefault();
        deleteSelected();
        return;
      }
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'z') {
        ev.preventDefault();
        if (ev.shiftKey) redo();
        else undo();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [selected]);

  return (
    <div className="shell" style={shellCssVars(SHELL_CONFIG, chrome) as React.CSSProperties}>
      {/* World 画布铺满全屏；以下 chrome 全部浮在画布之上 */}
      <CenterStage />
      {shellFromDesign ? (
        <ShellHost />
      ) : (
        <>
          <Topbar />
          <Tools />
        </>
      )}
      {insertKind && (
        <div className="insert-banner">插入 {insertKind}：点画布容器或对象树容器行（Esc 取消）</div>
      )}
      {status === 'error' && (
        <div
          className="rounded bg-[#fdf3f2] px-3 py-1 text-[11px] text-[#a3342d]"
          style={{ position: 'fixed', left: 8, bottom: 8, zIndex: 50 }}
        >
          wasm 初始化失败：{error}
        </div>
      )}
    </div>
  );
}
