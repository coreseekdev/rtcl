// store/designer-store.ts —— Model → React 投影（CQRS 读侧桥）
//
// 权威状态在 core/model.ts（写侧由 CommandBus 独占）；本文件是
// useSyncExternalStore 适配层 + 命令分发入口。视图只读 state + dispatch。

import { useSyncExternalStore } from 'react';
import { catalogJson, designLoad, initBridge } from '@/core/bridge';
import { CommandBus, rebuildOps, type Projection } from '@/core/commands';
import { Model } from '@/core/model';
import type { ModelView } from '@/core/model';
import type { Catalog } from '@/core/types';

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
  /** 变更版本号（useSyncExternalStore 的变更信号） */
  version: number;
  script: string;
  ir: ModelView | null;
  catalog: Catalog | null;
  selected: string | null;
  meta: string;
}

const model = new Model();
let bus: CommandBus | null = null;

// 投影占位：Canvas 挂载前 op 丢弃（挂载后 rebuildCanvas 全量重放）
let projection: Projection = { reset() {}, apply() {}, exec() {} };

let state: DesignerState = {
  status: 'loading',
  version: 0,
  script: DEMO_SCRIPT,
  ir: null,
  catalog: null,
  selected: null,
  meta: '',
};

const listeners = new Set<() => void>();

function bump(patch: Partial<DesignerState> = {}) {
  state = {
    ...state,
    ...patch,
    version: state.version + 1,
    ir: model.view(),
    selected: model.selected,
  };
  listeners.forEach((l) => l());
}

export function getState(): DesignerState {
  return state;
}

export function getModel(): Model {
  return model;
}

export function subscribe(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function useDesigner<T>(sel: (s: DesignerState) => T): T {
  return useSyncExternalStore(subscribe, () => sel(state));
}

/** 命令分发（UI 唯一写入口）。 */
export function dispatch(name: string, args: Record<string, unknown> = {}) {
  if (!bus) return { ok: false, error: 'wasm 尚未就绪' };
  const r = bus.dispatch(name, args);
  bump();
  return r;
}

/** Canvas 挂载后注入活体投影，并全量重放当前模型。 */
export function attachProjection(p: Projection): void {
  projection = p;
  if (model.records.length) {
    projection.reset();
    projection.apply(rebuildOps(model));
  }
}

export function detachProjection(): void {
  projection = { reset() {}, apply() {}, exec() {} };
}

export function selectPath(path: string | null) {
  dispatch('selection.set', { path });
}

export function setScript(script: string) {
  state = { ...state, script };
  listeners.forEach((l) => l());
}

/** 载入脚本（命令通道）。 */
export function loadScript(script: string) {
  return dispatch('project.load', { script });
}

export async function boot(): Promise<void> {
  try {
    await initBridge();
    const catalog = catalogJson();
    bus = new CommandBus(model, {
      reset: () => projection.reset(),
      apply: (ops) => projection.apply(ops),
      exec: (tcl) => projection.exec(tcl),
    }, {
      flash: (m) => { state = { ...state, meta: m }; },
      onChange: () => bump(),
      loadIR: (s) => designLoad(s),
    });
    bump({ catalog, status: 'ready' });
    dispatch('project.load', { script: DEMO_SCRIPT });
  } catch (e) {
    bump({ status: 'error', error: String((e as Error)?.message ?? e) });
  }
}
