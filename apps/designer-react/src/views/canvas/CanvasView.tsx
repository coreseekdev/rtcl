// views/canvas/CanvasView.tsx —— 中央画布：ui-runtime 活体渲染 + 选中覆盖层
//
// R1：只读预览（点击选中联动）；R3 接插入模式/设计模式/编辑命令。
// 运行时复用仓库 ui-runtime.js（op 渲染器，单一事实源）。

import { useEffect, useRef, useState } from 'react';
import { createUiRuntime, registerDomRenderers, injectUiStyles, type Runtime } from '@rtcl/ui-runtime';
import { attachUiBridge, dispatchEvent, exec, initBridge } from '@/core/bridge';
import { attachProjection, detachProjection, selectPath, useDesigner } from '@/store/designer-store';

export function CanvasView() {
  const scrollRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLDivElement>(null);
  const overlayRef = useRef<HTMLDivElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const tagRef = useRef<HTMLDivElement>(null);
  const runtimeRef = useRef<Runtime | null>(null);
  const [ready, setReady] = useState(false);
  const ir = useDesigner((s) => s.ir);
  const selected = useDesigner((s) => s.selected);

  // 初始化 runtime（挂载一次；StrictMode 双效应下复用既有实例）
  useEffect(() => {
    let cancelled = false;
    injectUiStyles();
    void (async () => {
      await initBridge();
      if (cancelled || !canvasRef.current) return;
      if (runtimeRef.current) {
        // 二次效应：复用实例，仅重挂桥
        attachUiBridge({
          applyOps: (ops) => runtimeRef.current!.applyOps(ops),
          fire: () => undefined,
          commitModel: () => undefined,
        });
        setReady(true);
        return;
      }
      const runtime = createUiRuntime(canvasRef.current, {
        fire: (path, event, detail) => {
          try {
            dispatchEvent(
              detail === undefined
                ? `::ui::fire ${path} ${event}`
                : `::ui::fire ${path} ${event} ${detail}`,
            );
          } catch (e) {
            console.error('[canvas] fire', e);
          }
        },
        commitModel: (path, value) => {
          try {
            dispatchEvent(`ui::model set ${path} "${JSON.stringify(value).replace(/\\/g, '\\\\').replace(/"/g, '\\"').replace(/\$/g, '\\$').replace(/\[/g, '\\[')}"`);
          } catch (e) {
            console.error('[canvas] commit', e);
          }
        },
        onError: (m) => console.error('[ui-runtime]', m),
      });
      registerDomRenderers(runtime);
      runtimeRef.current = runtime;
      attachUiBridge({
        applyOps: (ops) => runtime.applyOps(ops),
        fire: () => undefined,
        commitModel: () => undefined,
      });
      // CQRS 投影注入：store 全量重放当前模型（op 序列 = rebuildOps）
      attachProjection({
        reset: () => {
          // 双通道清理：Tcl 字典（design_load 时 Tcl 侧建的）+ runtime
          // 注册表（JS 侧插入的）——漏清会撞 "already exists"（旧版实锤）
          try {
            exec('foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }');
          } catch { /* wasm 未就绪 */ }
          runtime.applyOps(runtime.paths().map((p) => ({ op: 'delete', path: p })));
        },
        apply: (ops) => runtime.applyOps(ops),
        exec: (tcl) => { exec(tcl); },
      });
      if (!cancelled) setReady(true);
    })();
    return () => {
      cancelled = true;
      attachUiBridge(null);
      detachProjection();
    };
  }, []);

  // 点击命中：data-ui-path 祖先 → 选中总线
  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;
    const onClick = (ev: MouseEvent) => {
      const target = (ev.target as HTMLElement).closest('[data-ui-path]') as HTMLElement | null;
      selectPath(target ? target.dataset.uiPath ?? null : null);
    };
    el.addEventListener('click', onClick);
    return () => el.removeEventListener('click', onClick);
  }, []);

  // 选中覆盖层绘制
  useEffect(() => {
    const draw = () => {
      const box = boxRef.current;
      const tag = tagRef.current;
      const overlay = overlayRef.current;
      const canvas = canvasRef.current;
      if (!box || !tag || !overlay || !canvas) return;
      if (!selected) {
        box.hidden = true;
        return;
      }
      const el = canvas.querySelector(`[data-ui-path="${selected}"]`);
      if (!el) {
        box.hidden = true;
        return;
      }
      const r = el.getBoundingClientRect();
      const o = overlay.getBoundingClientRect();
      box.style.left = `${r.left - o.left - 2}px`;
      box.style.top = `${r.top - o.top - 2}px`;
      box.style.width = `${r.width + 4}px`;
      box.style.height = `${r.height + 4}px`;
      tag.textContent = selected;
      box.hidden = false;
    };
    draw();
    const vp = scrollRef.current;
    vp?.addEventListener('scroll', draw);
    window.addEventListener('resize', draw);
    return () => {
      vp?.removeEventListener('scroll', draw);
      window.removeEventListener('resize', draw);
    };
  }, [selected, ir]);

  return (
    <>
      <div className="stage-viewport" ref={scrollRef}>
        <div className="stage-art-board">
          <div className="stage-canvas" ref={canvasRef} />
        </div>
      </div>
      <div className="stage-overlay" ref={overlayRef}>
        <div className="sel-box" ref={boxRef} hidden>
          <div className="sel-name" ref={tagRef} />
        </div>
      </div>
    </>
  );
}
