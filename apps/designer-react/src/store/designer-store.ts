// store/designer-store.ts —— Model → React 投影（CQRS 读侧桥）
//
// R1：只读演示（load demo → IR → 视图）。R2 起由 core/model.ts 持有
// 权威状态，本文件退化为 useSyncExternalStore 适配层。

import { useSyncExternalStore } from 'react';
import { catalogJson, designLoad, initBridge } from '@/core/bridge';
import { parseIR, type ParsedIR } from '@/core/ir-parse';
import type { Catalog, IRRecord } from '@/core/types';

export const DEMO_SCRIPT = `# 设计器（React 版）演示：运维看板
ui::surface .s -title 运维看板
ui::row .s.head
ui::text .s.head.title -text 集群概览 -variant h3 -weight 1
ui::button .s.head.refresh -text "⟳ 刷新"
ui::row .s.body
ui::kv .s.body.info -path /info -keys {cluster nodes version} -weight 1
ui::table .s.body.pods -path /pods -columns {name status age} -weight 1
ui::model set /info/cluster prod-east
ui::model set /info/nodes 12
ui::model set /info/version v1.4.2
ui::model set /pods/0 {{"name":"api-7f9","status":"Running","age":"3h"}}
ui::model set /pods/1 {{"name":"db-1x2","status":"Pending","age":"12m"}}
`;

export interface DesignerState {
  status: 'loading' | 'ready' | 'error';
  error?: string;
  script: string;
  ir: ParsedIR | null;
  catalog: Catalog | null;
  selected: string | null;
}

let state: DesignerState = {
  status: 'loading',
  script: DEMO_SCRIPT,
  ir: null,
  catalog: null,
  selected: null,
};

const listeners = new Set<() => void>();

function setState(patch: Partial<DesignerState>) {
  state = { ...state, ...patch };
  listeners.forEach((l) => l());
}

export function getState(): DesignerState {
  return state;
}

export function subscribe(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function useDesigner<T>(sel: (s: DesignerState) => T): T {
  return useSyncExternalStore(subscribe, () => sel(state));
}

export function selectPath(path: string | null) {
  setState({ selected: path });
}

export function setScript(script: string) {
  setState({ script });
}

/** 载入脚本：design_load（capture→IR）→ 解析行表模型。 */
export function loadScript(script: string): { records: IRRecord[] } {
  const { records } = designLoad(script);
  const ir = parseIR(records, script);
  setState({ script, ir, selected: null, status: 'ready' });
  return { records };
}

export async function boot(): Promise<void> {
  try {
    await initBridge();
    const catalog = catalogJson();
    setState({ catalog });
    loadScript(DEMO_SCRIPT);
  } catch (e) {
    setState({ status: 'error', error: String((e as Error)?.message ?? e) });
  }
}
