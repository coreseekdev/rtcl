// app/shell/Topbar.tsx —— 顶栏（全部动作走 CQRS 命令）
import { useRef, useState } from 'react';
import { MousePointer2, Plus, SlidersHorizontal } from 'lucide-react';
import { Button } from '@/ui/button';
import {
  useDesigner,
  loadScript,
  resetToDemo,
  DEMO_SCRIPT,
  getState,
  getModel,
  getBundle,
  loadBundleJson,
  renameWorkspace,
  resetLayout,
  setActiveWorkspace,
  setChromeOpacity,
  undo,
  redo,
  createSurface,
  toggleDesignMode,
  exportProject,
  downloadReactProject,
  setScript,
  flash,
} from '@/store/designer-store';
import { TEMPLATES } from '@/templates';

export function Topbar() {
  const status = useDesigner((s) => s.status);
  const ir = useDesigner((s) => s.ir);
  const meta = useDesigner((s) => s.meta);
  const designMode = useDesigner((s) => s.designMode);
  const version = useDesigner((s) => s.version);
  const chrome = useDesigner((s) => s.chrome);
  const world = useDesigner((s) => s.world);
  const [tplOpen, setTplOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const bundleFileRef = useRef<HTMLInputElement>(null);
  const surfaces = ir ? ir.widgets.filter((w) => w.kind === 'Surface').length : 0;
  const model = getModel();
  void version;

  return (
    <header className="topbar">
      <div className="tb-left">
        <button className="tb-logo" title="rtcl 设计器">
          <span className="tb-logo-mark">r</span>
          <span className="tb-logo-name">rtcl 设计器</span>
        </button>
        <div className="tb-tools">
          <button
            className={'tb-tool' + (designMode ? ' on' : '')}
            title="设计模式：画布点击只选中，不触发组件事件"
            onClick={toggleDesignMode}
          >
            <MousePointer2 size={14} />
          </button>
          <button className="tb-tool" title="新建窗体（多 surface 并存设计）" onClick={() => createSurface()}>
            <Plus size={14} />
          </button>
        </div>
        <div className="ws-switch" title="CDE 虚拟工作区（各自独立画布视角）">
          {world.workspaces.map((ws) => (
            <button
              key={ws.id}
              className={'ws-btn' + (ws.id === world.activeWorkspace ? ' on' : '')}
              title={ws.name}
              onClick={() => setActiveWorkspace(ws.id)}
              onDoubleClick={() => {
                const name = window.prompt('工作区名称', ws.name);
                if (name) renameWorkspace(ws.id, name);
              }}
            >
              {ws.id + 1}
            </button>
          ))}
        </div>
      </div>
      <div className="tb-center">
        <span className="tb-project">未命名</span>
        <span className="tb-meta">
          {meta ||
            (status === 'ready' && ir
              ? `${ir.records.length} 条记录 · ${ir.widgets.length} 组件 · ${surfaces} 窗体`
              : status)}
        </span>
      </div>
      <div className="tb-right">
        <span className={`tb-meta ${status === 'ready' ? 'text-foreground' : ''}`}>
          {status === 'ready' ? 'ready' : status}
        </span>
        <button
          className="tb-agent"
          title="Agent 工作状态 · 点击复制 Agent 词表"
          onClick={() => {
            const api = (window as unknown as { designer?: { prompt?: () => string } }).designer;
            const p = api?.prompt?.() ?? '';
            navigator.clipboard?.writeText(p).then(
              () => flash(`Agent 词表已复制（${p.length} 字节）`),
              () => flash('Agent 词表复制失败'),
            );
          }}
        >
          <span className={'dot ' + status} />
          Agent
        </button>
        <div style={{ position: 'relative' }}>
          <button className="tb-agent" title="工具面板透明度（CDE 式）" onClick={() => setSettingsOpen((v) => !v)}>
            <SlidersHorizontal size={13} />
            面板
          </button>
          {settingsOpen && (
            <div className="tb-pop">
              <div className="tb-pop-title">
                工具面板透明度 <b>{Math.round(chrome.opacity * 100)}%</b>
              </div>
              <input
                type="range"
                min={50}
                max={100}
                step={1}
                value={Math.round(chrome.opacity * 100)}
                onChange={(e) => setChromeOpacity(Number(e.target.value) / 100)}
              />
              <div className="tb-pop-hint">面板背景变透，文字保持清晰；设置随 bundle 保存。</div>
            </div>
          )}
        </div>
        <div className="tb-group">
          <button className="tb-icon" disabled={!model.canUndo()} title="撤销 (Ctrl+Z)" onClick={undo}>↶</button>
          <button className="tb-icon" disabled={!model.canRedo()} title="重做 (Ctrl+Shift+Z)" onClick={redo}>↷</button>
        </div>
        <Button
          variant="outline"
          size="md"
          title="catalog → JSON（检视器/调色板数据源）"
          onClick={() => console.info('[catalog]', getState().catalog)}
        >
          catalog
        </Button>
        <div style={{ position: 'relative' }}>
          <Button variant="outline" size="md" title="应用模板" onClick={() => setTplOpen((v) => !v)}>
            模板
          </Button>
          {tplOpen && (
            <div
              className="flex flex-col rounded-lg border border-border-strong bg-panel p-1"
              style={{ position: 'absolute', top: 30, right: 0, zIndex: 20, minWidth: 220, boxShadow: '0 4px 14px rgba(0,0,0,0.10)' }}
            >
              {TEMPLATES.map((t) => (
                <button
                  key={t.id}
                  className="rounded-md px-2.5 py-1.5 text-left text-[11px] hover:bg-hover"
                  onClick={() => {
                    setTplOpen(false);
                    setScript(t.script);
                    const r = loadScript(t.script);
                    flash(r.ok ? `已载入模板 ${t.id}` : `模板载入失败：${r.error}`);
                  }}
                >
                  {t.label}
                </button>
              ))}
              <div className="my-1 border-t border-border" />
              <button
                className="rounded-md px-2.5 py-1.5 text-left text-[11px] hover:bg-hover"
                onClick={() => {
                  setTplOpen(false);
                  const text = JSON.stringify(getBundle(), null, 2);
                  const blob = new Blob([text], { type: 'application/json' });
                  const a = document.createElement('a');
                  a.href = URL.createObjectURL(blob);
                  a.download = 'project.bundle.json';
                  a.click();
                  URL.revokeObjectURL(a.href);
                  flash(`已导出 bundle.json（${(text.length / 1024).toFixed(1)} KiB）`);
                }}
              >
                导出 bundle.json（脚本 + 画板 + 布局）
              </button>
              <button
                className="rounded-md px-2.5 py-1.5 text-left text-[11px] hover:bg-hover"
                onClick={() => {
                  setTplOpen(false);
                  bundleFileRef.current?.click();
                }}
              >
                导入 bundle.json…
              </button>
              <div className="my-1 border-t border-border" />
              <button
                className="rounded-md px-2.5 py-1.5 text-left text-[11px] hover:bg-hover"
                onClick={() => {
                  setTplOpen(false);
                  resetLayout();
                  flash('已重置工具窗口布局（CDE 默认排布）');
                }}
              >
                重置工具窗口布局
              </button>
              <button
                className="rounded-md px-2.5 py-1.5 text-left text-[11px] hover:bg-hover"
                onClick={() => {
                  setTplOpen(false);
                  setScript(DEMO_SCRIPT);
                  const r = resetToDemo();
                  flash(r.ok ? '已重置为演示脚本（本地存档已清空）' : `重置失败：${r.error}`);
                }}
              >
                重置为演示（清空本地存档）
              </button>
            </div>
          )}
        </div>
        <input
          ref={bundleFileRef}
          type="file"
          accept=".json,application/json"
          style={{ display: 'none' }}
          onChange={async (e) => {
            const f = e.target.files?.[0];
            if (!f) return;
            const text = await f.text();
            const r = loadBundleJson(text);
            flash(r.ok ? `已载入 bundle：${f.name}` : `bundle 载入失败：${r.error}`);
            e.target.value = '';
          }}
        />
        <Button
          variant="outline"
          size="md"
          title="splice 回 .tcl（下载 + 复制）"
          onClick={() => {
            const text = exportProject();
            const blob = new Blob([text], { type: 'text/x-tcl' });
            const a = document.createElement('a');
            a.href = URL.createObjectURL(blob);
            a.download = 'designer-export.tcl';
            a.click();
            URL.revokeObjectURL(a.href);
            navigator.clipboard?.writeText(text).then(
              () => flash(`导出 ${text.length} 字节（已复制）`),
              () => flash(`导出 ${text.length} 字节`),
            );
          }}
        >
          导出
        </Button>
        <Button variant="outline" size="md" title="导出 React + Tailwind 项目（zip）" onClick={downloadReactProject}>
          导出 React
        </Button>
        <Button
          variant="primary"
          size="md"
          title="载入脚本：capture → IR → 活体渲染"
          onClick={() => {
            const r = loadScript(getState().script);
            flash(r.ok ? `载入 ${(r.result as { records: number })?.records ?? ''} 条记录` : `载入失败：${r.error}`);
          }}
        >
          载入
        </Button>
      </div>
    </header>
  );
}
