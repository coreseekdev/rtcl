// app/shell.config.ts —— 壳层配置（tab 集 + topbar 高度；R6 自举第一级）
//
// 工具窗口几何/折叠态在 bundle.chrome（store）里，由 ToolWindow 内联注入。
// 下一级（R6-2）是把本文件换成 Tcl 子集经 project.load 载入——壳层即 IR。

import type { ChromeState } from '@/core/world';

export interface ShellTab {
  id: string;
  label: string;
}

export interface ShellConfig {
  /** 顶栏高度（px，固定不参与缩放） */
  topbar: number;
  /** 左工具 tab 集 */
  left: { tabs: ShellTab[] };
  /** 底工具 tab 集 */
  bottom: { tabs: ShellTab[] };
}

export const SHELL_CONFIG: ShellConfig = {
  topbar: 48,
  left: {
    tabs: [
      { id: 'tree', label: '结构' },
      { id: 'palette', label: '组件' },
      { id: 'script', label: '脚本' },
    ],
  },
  bottom: {
    tabs: [
      { id: 'code', label: '代码' },
      { id: 'layout', label: '布局模式' },
      { id: 'wire', label: '事件连线' },
    ],
  },
};

/** chrome 状态 → CSS 变量（工具窗口坐标由 ToolWindow 内联注入）。 */
export function shellCssVars(cfg: ShellConfig, chrome: ChromeState): Record<string, string> {
  return {
    '--shell-topbar': `${cfg.topbar}px`,
    '--chrome-alpha': String(chrome.opacity),
  };
}
