// views/canvas/CanvasView.tsx —— 画布：ui-runtime 活体渲染 + 选中覆盖层
// + 设计模式门闩 + 插入模式落点（与旧版对等，走 CQRS 命令）。

import { useEffect, useRef, useState } from 'react';
import { createUiRuntime, registerDomRenderers, injectUiStyles, type Runtime } from '@rtcl/ui-runtime';
import { attachUiBridge, dispatchEvent, exec, initBridge } from '@/core/bridge';
import {
  attachProjection,
  detachProjection,
  getState,
  insertAt,
  selectPath,
  useDesigner,
} from '@/store/designer-store';

const CONTAINERS = new Set(['Surface', 'Row', 'Column', 'Card', 'Tabs']);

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
  const designMode = useDesigner((s) => s.designMode);
  const insertKind = useDesigner((s) => s.insertKind);

  // 初始化 runtime（挂载一次；StrictMode 双效应下复用实例）
  useEffect(() => {
    let cancelled = false;
    injectUiStyles();
    void (async () => {
      await initBridge();
      if (cancelled || !canvasRef.current) return;
      if (runtimeRef.current) {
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
          if (getState().designMode) return; // 设计模式门闩
          try {
            dispatchEvent(
              detail === undefined ? `::ui::fire ${path} ${event}` : `::ui::fire ${path} ${event} ${detail}`,
            );
          } catch (e) {
            console.error('[canvas] fire', e);
          }
        },
        commitModel: (path, value) => {
          if (getState().designMode) return;
          try {
            // Tcl 双引号词转义（JSON.stringify 两次 = 引号词内 JSON）
            dispatchEvent(`ui::model set ${path} ${JSON.stringify(JSON.stringify(value))}`);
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
      attachProjection({
        reset: () => {
          try {
            exec('foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }');
          } catch {
            /* wasm 未就绪 */
          }
          runtime.applyOps(runtime.paths().map((p) => ({ op: 'delete', path: p })));
        },
        exec: (tcl) => {
          exec(tcl);
        },
      });
      if (!cancelled) setReady(true);
    })();
    return () => {
      cancelled = true;
      attachUiBridge(null);
      detachProjection();
    };
  }, []);

  // 插入模式：全部容器落点常亮虚线
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    canvas.classList.toggle('inserting', !!insertKind);
    const paths = new Set(
      (getState().ir?.widgets ?? []).filter((w) => CONTAINERS.has(w.kind)).map((w) => w.path),
    );
    for (const el of canvas.querySelectorAll<HTMLElement>('[data-ui-path]')) {
      el.classList.toggle('drop-target', !!insertKind && paths.has(el.dataset.uiPath ?? ''));
    }
  }, [insertKind, ir, ready]);

  // 点击命中：插入模式找最近容器落点；否则选中
  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;
    const onClick = (ev: MouseEvent) => {
      const target = (ev.target as HTMLElement).closest('[data-ui-path]') as HTMLElement | null;
      const s = getState();
      if (s.insertKind) {
        let node: HTMLElement | null = target;
        while (node) {
          const p = node.dataset?.uiPath;
          const w = p ? s.ir?.byPath.get(p) : undefined;
          if (p && w && CONTAINERS.has(w.kind)) {
            insertAt(p);
            ev.stopPropagation();
            return;
          }
          node = node.parentElement;
        }
        return;
      }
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
    const board = canvasRef.current?.parentElement;
    vp?.addEventListener('scroll', draw);
    board?.addEventListener('scroll', draw);
    window.addEventListener('resize', draw);
    return () => {
      vp?.removeEventListener('scroll', draw);
      board?.removeEventListener('scroll', draw);
      window.removeEventListener('resize', draw);
    };
  }, [selected, ir, ready, designMode]);

  // 选中项（尤其新建窗体）不在可视区时滚入视野
  useEffect(() => {
    if (!selected || !ready) return;
    const canvas = canvasRef.current;
    const board = canvas?.parentElement as HTMLElement | null;
    if (!canvas || !board) return;
    const el = canvas.querySelector<HTMLElement>(`[data-ui-path="${selected}"]`);
    if (!el) return;
    const er = el.getBoundingClientRect();
    const br = board.getBoundingClientRect();
    // 仅当选中项完全在可视区外时滚动（大组件部分可见时不打扰）
    if (er.bottom < br.top || er.top > br.bottom) {
      board.scrollTop += er.top < br.top ? er.top - br.top - 8 : er.bottom - br.bottom + 8;
    }
    if (er.right < br.left || er.left > br.right) {
      board.scrollLeft += er.left < br.left ? er.left - br.left - 8 : er.right - br.right + 8;
    }
  }, [selected, ready]);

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
