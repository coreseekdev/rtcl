// templates/index.ts —— 模板清单（复用 www/designer/templates 单一事实源）
import sentry from '@templates/sentry.tcl?raw';
import elk from '@templates/elk.tcl?raw';
import splunk from '@templates/splunk.tcl?raw';
import jupyter from '@templates/jupyter.tcl?raw';
import designerShell from '@templates/designer-shell.tcl?raw';
import designerSelfhost from '@templates/designer-selfhost.tcl?raw';

export interface Template {
  id: string;
  label: string;
  script: string;
}

export const TEMPLATES: Template[] = [
  { id: 'sentry', label: 'Sentry-like · 问题列表+钻取', script: sentry },
  { id: 'elk', label: 'ELK-like · 日志流+直方图', script: elk },
  { id: 'splunk', label: 'Splunk-like · 搜索+统计', script: splunk },
  { id: 'jupyter', label: 'Jupyter-like · notebook 富输出', script: jupyter },
  { id: 'designer-shell', label: '自举 · 设计器壳层 sketch（本项目描述自身）', script: designerShell },
  { id: 'designer-selfhost', label: '自举 · 设计模式组合稿（topbar/桌面窗，可交互）', script: designerSelfhost },
];
