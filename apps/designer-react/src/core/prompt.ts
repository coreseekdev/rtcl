// core/prompt.ts —— 命令目录 → LLM prompt 片段（R4：AI 暴露面）
//
// 设计器把两组词表暴露给 Agent：
//   ① 命令目录（designer::* 语义，JSON Schema）——结构编辑
//   ② ui::* 组件词表（catalog）——整体设计（Tcl 脚本 → project.load）
// 生成的片段可直接拼进系统提示词；catalogJson() 供外部工具消费。

import type { CommandCatalogEntry } from './commands';
import type { Catalog } from './types';

export function commandCatalogJson(cmds: CommandCatalogEntry[]): string {
  return JSON.stringify(cmds, null, 2);
}

export function buildAgentPrompt(cmds: CommandCatalogEntry[], catalog: Catalog | null): string {
  const groups = [...new Set(cmds.map((c) => c.group))];
  const lines: string[] = [];
  lines.push('# rtcl 设计器 Agent 词表');
  lines.push('');
  lines.push('两种工作方式：');
  lines.push('A. 结构编辑命令（window.designer.invoke / designer.tcl 桥，JSON 参数）：');
  for (const g of groups) {
    lines.push(`## ${g}`);
    for (const c of cmds.filter((x) => x.group === g)) {
      const props = Object.keys((c.args as { properties?: Record<string, unknown> }).properties ?? {});
      lines.push(`- ${c.name}(${props.join(', ')}) — ${c.description}`);
    }
  }
  lines.push('');
  lines.push('B. 整体设计：生成 Tcl 脚本（ui::* 词表），经 project.load 载入。');
  if (catalog) {
    lines.push('组件词表（kind → 选项）：');
    for (const [kind, opts] of Object.entries(catalog)) {
      const ks = Object.keys(opts).map((k) => '-' + k);
      lines.push(`- ${kind}: ${ks.join(' ')}`);
    }
  }
  lines.push('');
  lines.push('C. 组件函数（surface/widget 即函数，可复用；编辑选「提取为组件」自动生成）：');
  lines.push('proc metricCard {path title value} {');
  lines.push('  ui::card $path -weight 1');
  lines.push('  ui::text $path.t -text $title -variant caption');
  lines.push('  ui::text $path.v -text $value -variant h2');
  lines.push('}');
  lines.push('proc dashboard {} {');
  lines.push('  ui::surface .s -title 看板');
  lines.push('  metricCard .s.cpu CPU 62%');
  lines.push('  metricCard .s.mem MEM 48%');
  lines.push('}');
  lines.push('dashboard');
  lines.push('');
  lines.push('示例（整体设计）：');
  lines.push('ui::surface .s -title 看板');
  lines.push('ui::row .s.head');
  lines.push('ui::text .s.head.title -text 概览 -variant h3 -weight 1');
  lines.push('ui::table .s.rows -path /rows -columns {name value} -weight 1');
  lines.push('ui::model set /rows/0 {{"name":"a","value":1}}');
  return lines.join('\n');
}
