// app/shell/ShellHost.tsx —— 真自举：壳层 chrome 由 designer.tcl（设计数据）渲染
//
// 载入 shell/designer.tcl（design_load）→ _ui ops（仅 .shell.* 前缀，
// bridge 分流）→ 本组件的 ui-runtime 实例 → 屏幕固定 chrome
// （dock top/bottom/left/right + x/y 兜底）。
// 按钮 -command @name 经 unknown→_host 桥执行 store.installHostHandlers
// 注册的真实 TS handler（undo/工作区/缩放/面板切换/面板开关）。
// 活数据：/tree /inspView /meta/* /map/* 由 store.designSync 写入 worker
// 模型；本实例与画布实例各自订阅，因此 chrome 面板与画布同步。

import { useEffect, useRef, useState } from 'react';
import { attachShellOpsHandler, exec as execTcl, isReady } from '@/core/bridge';
import { createUiRuntime, registerDomRenderers, injectUiStyles } from '@rtcl/ui-runtime';
import shellDesignRaw from '@/shell/designer.tcl?raw';
import { SHELL_THEME_CSS } from './shell-theme';

const SHELL_PREFIX = '.shell';

interface ChromeFrame {
  path: string;
  dock?: string;
  x: number;
  y: number;
  w: number;
  h: number;
  z: number;
}

interface RuntimeLike {
  applyOps(ops: unknown[]): void;
}

export function ShellHost() {
  const rootRef = useRef<HTMLDivElement>(null);
  const runtimeRef = useRef<RuntimeLike | null>(null);
  const framesRef = useRef<ChromeFrame[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [, setTick] = useState(0);

  // dock → 屏幕固定定位（窗口尺寸作为布局输入）
  const applyChrome = () => {
    const root = rootRef.current;
    if (!root) return;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    for (const f of framesRef.current) {
      const el = root.querySelector('[data-ui-path="' + f.path + '"]') as HTMLElement | null;
      if (!el) continue;
      el.style.position = 'absolute';
      el.style.margin = '0';
      el.style.overflow = 'hidden';
      el.style.zIndex = String(200 + f.z);
      el.style.background = '#fbfdfa';
      el.style.border = '1px solid #d8dad7';
      switch (f.dock) {
        case 'top':
          el.style.left = '0px';
          el.style.top = '0px';
          el.style.width = '100%';
          el.style.height = f.h + 'px';
          break;
        case 'bottom':
          el.style.left = '0px';
          el.style.bottom = '0px';
          el.style.top = 'auto';
          el.style.width = '100%';
          el.style.height = f.h + 'px';
          break;
        case 'left':
          el.style.left = '0px';
          el.style.top = '48px';
          el.style.width = f.w + 'px';
          el.style.height = Math.max(0, vh - 48) + 'px';
          break;
        case 'right':
          el.style.left = Math.max(0, vw - f.w) + 'px';
          el.style.top = '48px';
          el.style.width = f.w + 'px';
          el.style.height = Math.max(0, vh - 48) + 'px';
          break;
        default:
          el.style.left = Math.min(f.x, Math.max(0, vw - f.w)) + 'px';
          el.style.top = Math.min(f.y, Math.max(0, vh - f.h)) + 'px';
          el.style.width = f.w + 'px';
          el.style.height = f.h + 'px';
      }
    }
  };

  useEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    let cancelled = false;
    injectUiStyles();
    const runtime = createUiRuntime(root, {
      fire: (path: string, event: string, detail?: string | number) => {
        // chrome 按钮不受设计模式门闩（壳层永远是“活”的）
        void execTcl(
          detail === undefined
            ? '::ui::fire ' + path + ' ' + event
            : '::ui::fire ' + path + ' ' + event + ' ' + detail,
        ).catch((e: unknown) => console.error('[shell] fire', e));
      },
      commitModel: (path: string, value: unknown) => {
        void execTcl('ui::model set ' + path + ' ' + JSON.stringify(JSON.stringify(value))).catch((e: unknown) => console.error(e));
      },
      onError: (m: string) => {
        console.error('[shell-runtime]', m);
        (window as unknown as { __shellErrs?: string[] }).__shellErrs = [
          ...((window as unknown as { __shellErrs?: string[] }).__shellErrs ?? []),
          m,
        ].slice(-6);
      },
    });
    registerDomRenderers(runtime);
    runtimeRef.current = runtime as unknown as RuntimeLike;
    (window as unknown as { __shellRuntime?: unknown }).__shellRuntime = runtime;

    attachShellOpsHandler((shellOps: unknown[]) => {
      runtime.applyOps(shellOps);
      const w = window as unknown as { __shellApplied?: number; __shellPaths?: string[] };
      w.__shellApplied = (w.__shellApplied ?? 0) + 1;
      w.__shellPaths = runtime.paths();
      console.error('[shell-runtime] applied', shellOps.length, 'paths:', runtime.paths().length);
      // 收集 chrome 帧（create ops 携带 x/y/width/height/z/dock props）
      for (const op of shellOps as Array<{ op: string; path?: string; type?: string; props?: Record<string, unknown> }>) {
        if (op.op !== 'create' || !op.path || op.type !== 'Surface') continue;
        const props = op.props ?? {};
        framesRef.current = framesRef.current.filter((f) => f.path !== op.path);
        framesRef.current.push({
          path: op.path,
          dock: String(props.dock ?? 'none'),
          x: Number(props.x ?? 0),
          y: Number(props.y ?? 0),
          w: Number(props.width ?? 300),
          h: Number(props.height ?? 200),
          z: Number(props.z ?? 0),
        });
      }
      requestAnimationFrame(() => applyChrome());
    });

    // 等 bridge/worker 就绪（boot 异步 init）再载入壳层设计
    const waitReady = async () => {
      for (let i = 0; i < 150 && !cancelled; i++) {
        if (isReady()) return true;
        await new Promise((r) => setTimeout(r, 100));
      }
      return false;
    };
    void (async () => {
      if (!(await waitReady())) {
        console.error('[shell] bridge 未就绪');
        return;
      }
      // 清除上次残留的 .shell.* 组件（壳层重入）
      await execTcl('foreach p [dict keys $::ui::widgets] { if {[string match ".shell.*" $p]} { catch {ui::destroy $p} } }');
      await execTcl(shellDesignRaw);
      if (!cancelled) {
        setLoaded(true);
        requestAnimationFrame(() => applyChrome());
        const onResize = () => applyChrome();
        window.addEventListener('resize', onResize);
        (root as HTMLElement & { __onResize?: () => void }).__onResize = onResize;
      }
    })().catch((e: unknown) => {
      console.error('[shell] load', e);
      root.dataset.shellError = String((e as Error)?.message ?? e);
    });

    return () => {
      cancelled = true;
      attachShellOpsHandler(null);
      const onResize = (root as HTMLElement & { __onResize?: () => void }).__onResize;
      if (onResize) window.removeEventListener('resize', onResize);
    };
  }, []);

  // 窗口尺寸变化由 runtime 外部重放：这里仅标记（applyChrome 依赖 window）
  useEffect(() => {
    const onResize = () => {
      applyChrome();
      setTick((t) => t + 1);
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  return (
    <div
      ref={rootRef}
      className="shell-host"
      style={{ position: 'fixed', inset: 0, zIndex: 200, pointerEvents: 'none' }}
      data-shell-loaded={loaded ? '1' : '0'}
    >
      <style>{SHELL_THEME_CSS}</style>
    </div>
  );
}
