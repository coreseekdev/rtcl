// app/shell/Topbar.tsx —— CDE 顶栏：全局 bar + 工作区切换 + 缩放条 + 统一菜单
import { useEffect, useRef, useState } from 'react';
import { LayoutGrid, Maximize2, Menu, Minus, MousePointer2, Plus } from 'lucide-react';
import { AgentPanel } from './AgentPanel';
import {
  useDesigner,
  loadScript,
  resetToDemo,
  getState,
  getModel,
  getBundle,
  loadBundleJson,
  renameWorkspace,
  resetLayout,
  setActiveWorkspace,
  setChromeOpacity,
  setWorldBg,
  setWorldLayout,
  zoomBy,
  resetZoom,
  fitContent,
  arrangeSurfaceIcons,
  undo,
  redo,
  createSurface,
  toggleDesignMode,
  exportProject,
  queueScriptAfterReload,
  downloadReactProject,
  flash,
} from '@/store/designer-store';
import type { WorldLayout } from '@/core/world';
import { TEMPLATES } from '@/templates';

const COLOR_PRESETS = [
  '#1e1f1c', '#292b28', '#494c47', '#6b6f68', '#9aa39a', '#d8dad7', '#e8eae6', '#f3f5f2',
  '#ffffff', '#1f2a36', '#3a4654', '#2b4a6b', '#2b6cb8', '#7aa7d8', '#a8b8c8', '#5d6b7a',
  '#2f5d50', '#4a8f4a', '#c9a227', '#e7c46a', '#b06a3a', '#a3342d', '#8a6d1f', '#6b4a8a',
];

export function Topbar() {
  const status = useDesigner((s) => s.status);
  const ir = useDesigner((s) => s.ir);
  const meta = useDesigner((s) => s.meta);
  const designMode = useDesigner((s) => s.designMode);
  const version = useDesigner((s) => s.version);
  const chrome = useDesigner((s) => s.chrome);
  const world = useDesigner((s) => s.world);
  const [menuOpen, setMenuOpen] = useState(false);
  const [agentOpen, setAgentOpen] = useState(false);
  const [colorOpen, setColorOpen] = useState(false);

  // host 桥：自举设计稿的 -command @agent/@color/@menu 打开本栏面板
  useEffect(() => {
    const onUi = (e: Event) => {
      const panel = (e as CustomEvent<{ panel?: string }>).detail?.panel;
      if (panel === 'agent') setAgentOpen((v) => !v);
      if (panel === 'color') setColorOpen((v) => !v);
      if (panel === 'menu') setMenuOpen((v) => !v);
    };
    window.addEventListener('rtcl:ui', onUi);
    return () => window.removeEventListener('rtcl:ui', onUi);
  }, []);
  const bundleFileRef = useRef<HTMLInputElement>(null);
  const surfaces = ir ? ir.widgets.filter((w) => w.kind === 'Surface').length : 0;
  const model = getModel();
  void version;

  const close = () => setMenuOpen(false);

  const copyAgentPrompt = () => {
    const api = (window as unknown as { designer?: { prompt?: () => string } }).designer;
    const p = api?.prompt?.() ?? '';
    navigator.clipboard?.writeText(p).then(
      () => flash(`Agent 词表已复制（${p.length} 字节）`),
      () => flash('Agent 词表复制失败'),
    );
  };

  const exportBundle = () => {
    const text = JSON.stringify(getBundle(), null, 2);
    const blob = new Blob([text], { type: 'application/json' });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = 'project.bundle.json';
    a.click();
    URL.revokeObjectURL(a.href);
    flash(`已导出 bundle.json（${(text.length / 1024).toFixed(1)} KiB）`);
  };

  const exportTcl = async () => {
    const text = await exportProject();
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
  };

  return (
    <header className="topbar">
      <div className="tb-left">
        <button className="tb-logo" title="rtcl 设计器">
          <span className="tb-logo-mark">r</span>
          <span className="tb-logo-name">rtcl 设计器</span>
        </button>
        <div className="tb-group">
          <button className="tb-icon" disabled={!model.canUndo()} title="撤销 (Ctrl+Z)" onClick={undo}>
            ↶
          </button>
          <button className="tb-icon" disabled={!model.canRedo()} title="重做 (Ctrl+Shift+Z)" onClick={redo}>
            ↷
          </button>
        </div>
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
        <button
          className="tb-tool"
          title="排列最小化窗口图标（CDE 桌面）"
          onClick={() => arrangeSurfaceIcons()}
        >
          <LayoutGrid size={14} />
        </button>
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
          className={'tb-agent' + (agentOpen ? ' on' : '')}
          title="Agent 面板（Chat | Search 合并，记录追加）"
          onClick={() => setAgentOpen((v) => !v)}
        >
          <span className={'dot ' + status} />
          Agent
        </button>

        {/* 画布缩放条（浅灰按钮，避免看起来像黑色块） */}
        <div className="tb-zoom" title="画布缩放">
          <button onClick={() => zoomBy(1 / 1.2)} title="缩小">
            <Minus size={13} />
          </button>
          <span className="zoom-val">{Math.round(world.camera.zoom * 100)}%</span>
          <button onClick={() => zoomBy(1.2)} title="放大">
            <Plus size={13} />
          </button>
          <button onClick={() => fitContent()} title="适配内容">
            <Maximize2 size={13} />
          </button>
          <button onClick={() => resetZoom()} title="100%" className="zoom-one">
            1:1
          </button>
          <div className="tb-color-wrap">
            <button
              className={'tb-color-swatch' + (colorOpen ? ' on' : '')}
              style={{ background: world.bg }}
              title={`画布背景色 ${world.bg}（点击选择）`}
              onClick={() => setColorOpen((v) => !v)}
            />
            {colorOpen && (
              <>
                <div className="tb-color-backdrop" onPointerDown={() => setColorOpen(false)} />
                <div className="tb-color-pop">
                  <div className="tb-color-head">
                    画布背景色 <b>{world.bg}</b>
                  </div>
                  <div className="tb-color-label">常用色</div>
                  <div className="tb-color-grid">
                    {COLOR_PRESETS.map((c) => (
                      <button
                        key={c}
                        className={'tb-color-cell' + (world.bg === c ? ' on' : '')}
                        style={{ background: c }}
                        title={c}
                        onClick={() => setWorldBg(c)}
                      />
                    ))}
                  </div>
                  <div className="tb-color-sep" />
                  <label className="tb-color-custom">
                    <span>自定义…（标准色盘）</span>
                    <input type="color" value={world.bg} onChange={(e) => setWorldBg(e.target.value)} />
                  </label>
                  <button className="tb-color-reset" onClick={() => setWorldBg('#494c47')}>
                    恢复默认深灰
                  </button>
                </div>
              </>
            )}
          </div>
        </div>

        {/* 统一 CDE 菜单（仅图标） */}
        <div style={{ position: 'relative' }}>
          <button
            className={'tb-menu-btn' + (menuOpen ? ' on' : '')}
            title="菜单（文件/模板/视图/工具）"
            onClick={() => setMenuOpen((v) => !v)}
          >
            <Menu size={14} />
          </button>
          {menuOpen && (
            <>
              <div className="tb-menu-backdrop" onPointerDown={close} />
              <div className="tb-menu-pop">
                <div className="tb-menu-label">文件</div>
                <button
                  className="tb-menu-item"
                  onClick={async () => {
                    close();
                    const r = await loadScript(await exportProject());
                    flash(r.ok ? `载入 ${(r.result as { records: number })?.records ?? ''} 条记录` : `载入失败：${r.error}`);
                  }}
                >
                  载入脚本（重投影）
                </button>
                <button
                  className="tb-menu-item"
                  onClick={() => {
                    close();
                    bundleFileRef.current?.click();
                  }}
                >
                  导入 bundle.json…
                </button>
                <button className="tb-menu-item" onClick={() => { close(); exportBundle(); }}>
                  导出 bundle.json（脚本 + 画板 + 布局）
                </button>
                <button className="tb-menu-item" onClick={() => { close(); void exportTcl(); }}>
                  导出 .tcl（下载 + 复制）
                </button>
                <button className="tb-menu-item" onClick={() => { close(); downloadReactProject(); }}>
                  导出 React + Tailwind 项目
                </button>

                <div className="tb-menu-sep" />
                <div className="tb-menu-label">模板</div>
                {TEMPLATES.map((t) => (
                  <button
                    key={t.id}
                    className="tb-menu-item"
                    onClick={async () => {
                      close();
                      // flaky wasm trap 韧性：立即重试一次；仍失败 →
                      // worker 原地重建（fresh 解释器）后载入模板
                      let r = await loadScript(t.script, { freshBoard: true });
                      if (!r.ok) r = await loadScript(t.script, { freshBoard: true });
                      if (!r.ok && /unreachable|recursive use|panicked/i.test(String(r.error))) {
                        await queueScriptAfterReload(t.script, { freshBoard: true });
                        return;
                      }
                      console.error('[load]', r.ok ? `模板 ${t.id} ok` : r.error);
                      flash(r.ok ? `已载入模板 ${t.id}` : `模板载入失败：${r.error}`);
                    }}
                  >
                    {t.label}
                  </button>
                ))}

                <div className="tb-menu-sep" />
                <div className="tb-menu-label">视图</div>
                <div className="tb-menu-slider">
                  <div className="tb-menu-slider-head">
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
                </div>
                <div className="tb-menu-sep" />
                <div className="tb-menu-label">画布布局（导出模式）</div>
                <div className="tb-menu-layout">
                  {([['auto', '自动'], ['canvas', '画布'], ['flow', '流式']] as const).map(([v, l]) => (
                    <button
                      key={v}
                      className={world.layout === v ? 'on' : ''}
                      title={
                        v === 'auto'
                          ? '自动：单窗体流式、多窗体画布'
                          : v === 'canvas'
                            ? '全屏画布、窗口绝对布局'
                            : '居中卡片流式'
                      }
                      onClick={() => setWorldLayout(v as WorldLayout)}
                    >
                      {l}
                    </button>
                  ))}
                </div>
                <button
                  className="tb-menu-item"
                  onClick={() => {
                    close();
                    // 以当前页面真实视口为准（store 的 viewport 可能滞后）
                    const vp = document.querySelector<HTMLElement>('.stage-viewport');
                    resetLayout(vp?.clientWidth, vp?.clientHeight);
                    flash('已重置工具窗口布局（CDE 默认排布）');
                  }}
                >
                  重置工具窗口布局
                </button>

                <div className="tb-menu-sep" />
                <div className="tb-menu-label">工具</div>
                <button className="tb-menu-item" onClick={() => { close(); copyAgentPrompt(); }}>
                  复制 Agent 词表
                </button>
                <button
                  className="tb-menu-item"
                  onClick={() => {
                    close();
                    const text = JSON.stringify(getState().catalog, null, 2);
                    navigator.clipboard?.writeText(text).then(
                      () => flash(`catalog 已复制（${text.length} 字节）`),
                      () => flash('catalog 复制失败'),
                    );
                  }}
                >
                  复制 catalog JSON
                </button>

                <div className="tb-menu-sep" />
                <button
                  className="tb-menu-item"
                  onClick={() => {
                    close();
                    window.location.reload();
                  }}
                >
                  重新加载页面（恢复解释器）
                </button>
                <button
                  className="tb-menu-item danger"
                  onClick={() => {
                    close();
                    resetToDemo();
                  }}
                >
                  重置为演示（清空本地存档并重载）
                </button>
              </div>
            </>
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
            const r = await loadBundleJson(text);
            flash(r.ok ? `已载入 bundle：${f.name}` : `bundle 载入失败：${r.error}`);
            e.target.value = '';
          }}
        />
      </div>
      {agentOpen && <AgentPanel onClose={() => setAgentOpen(false)} />}
    </header>
  );
}
