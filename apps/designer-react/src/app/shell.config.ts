// app/shell.config.ts —— 壳层布局配置（R6 自举第一级）
//
// 四栏骨架的尺寸/面板/tab 集从此处声明，App 经 CSS 变量注入。下一级
// （R6-2）是把本文件换成 Tcl 子集（ui::row .shell ... -width 308）经
// project.load 载入——壳层即 IR（docs/UI-DESIGNER-REACT.md §8）。

export interface ShellTab {
  id: string;
  label: string;
}

export interface ShellConfig {
  /** 顶栏高度（px） */
  topbar: number;
  /** 左栏宽度（px）+ tab 集 */
  left: { width: number; tabs: ShellTab[] };
  /** 右栏宽度（px） */
  right: { width: number };
  /** 底栏高度（px）+ tab 集 */
  bottom: { height: number; tabs: ShellTab[] };
}

export const SHELL_CONFIG: ShellConfig = {
  topbar: 46,
  left: {
    width: 308,
    tabs: [
      { id: 'tree', label: '结构' },
      { id: 'palette', label: '组件' },
      { id: 'script', label: '脚本' },
    ],
  },
  right: { width: 204 },
  bottom: {
    height: 220,
    tabs: [
      { id: 'code', label: '代码' },
      { id: 'layout', label: '布局模式' },
      { id: 'wire', label: '事件连线' },
    ],
  },
};

/** config → CSS 变量（App 注入；改 config 即改壳层）。 */
export function shellCssVars(cfg: ShellConfig): Record<string, string> {
  return {
    '--shell-topbar': `${cfg.topbar}px`,
    '--shell-left': `${cfg.left.width}px`,
    '--shell-right': `${cfg.right.width}px`,
    '--shell-bottom': `${cfg.bottom.height}px`,
  };
}
