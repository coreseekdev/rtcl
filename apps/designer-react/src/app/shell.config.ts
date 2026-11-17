// app/shell.config.ts —— 壳层配置（tab 集 + 尺寸默认值；R6 自举第一级）
//
// 实际尺寸/折叠态在 bundle.chrome（store）里，App 经 CSS 变量注入。
// 下一级（R6-2）是把本文件换成 Tcl 子集（ui::row .shell ... -width 308）
// 经 project.load 载入——壳层即 IR（docs/UI-DESIGNER-REACT.md §8）。

import { DEFAULT_CHROME, type ChromeState } from '@/core/world';

export interface ShellTab {
  id: string;
  label: string;
}

export interface ShellConfig {
  /** 顶栏高度（px，固定不参与缩放） */
  topbar: number;
  /** 左栏宽度（px）+ tab 集 */
  left: { width: number; tabs: ShellTab[] };
  /** 右栏宽度（px） */
  right: { width: number };
  /** 底栏高度（px）+ tab 集 */
  bottom: { height: number; tabs: ShellTab[] };
}

export const SHELL_CONFIG: ShellConfig = {
  topbar: 48,
  left: {
    width: DEFAULT_CHROME.left.width,
    tabs: [
      { id: 'tree', label: '结构' },
      { id: 'palette', label: '组件' },
      { id: 'script', label: '脚本' },
    ],
  },
  right: { width: DEFAULT_CHROME.right.width },
  bottom: {
    height: DEFAULT_CHROME.bottom.height,
    tabs: [
      { id: 'code', label: '代码' },
      { id: 'layout', label: '布局模式' },
      { id: 'wire', label: '事件连线' },
    ],
  },
};

/** 折叠后的图标瓦片尺寸（CDE 传统：64×64 icon tile） */
export const RAIL = 64;

/** chrome 状态 → CSS 变量（App 注入；画布全屏，dock 浮动在画布上）。 */
export function shellCssVars(cfg: ShellConfig, chrome: ChromeState): Record<string, string> {
  const rightCollapsed = chrome.minimap.collapsed && chrome.inspector.collapsed;
  const leftW = chrome.left.collapsed ? RAIL : chrome.left.width;
  const rightW = rightCollapsed ? RAIL : chrome.right.width;
  const bottomH = chrome.bottom.collapsed ? RAIL : chrome.bottom.height;
  const bottomOffset = chrome.bottom.collapsed ? 8 : bottomH + 16;
  return {
    '--shell-topbar': `${cfg.topbar}px`,
    '--left-dock': `${leftW}px`,
    '--right-dock': `${rightW}px`,
    '--bottom-dock': `${bottomH}px`,
    '--dock-bottom-offset': `${bottomOffset}px`,
    '--hud-bottom': `${chrome.bottom.collapsed ? 16 : bottomH + 16}px`,
    '--free-left': `${leftW + 16}px`,
    '--chrome-alpha': String(chrome.opacity),
  };
}
