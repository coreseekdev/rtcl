// 第三方模块声明：仓库既有运行时（JS 无类型），别名见 vite.config.ts。
declare module '@rtcl/ui-runtime' {
  export interface Runtime {
    applyOps(ops: unknown[]): void;
    registerRenderer(type: string, r: unknown): void;
    modelGet(path: string): unknown;
    hasWidget(path: string): boolean;
    paths(): string[];
  }
  export function createUiRuntime(
    root: HTMLElement,
    opts?: {
      fire?: (path: string, event: string, detail?: string | number) => void;
      commitModel?: (path: string, value: unknown) => void;
      onError?: (m: string) => void;
    },
  ): Runtime;
  export function registerDomRenderers(runtime: Runtime): void;
  export function injectUiStyles(): void;
}

declare module '@rtcl/regexpmod' {
  export function makeRegexpMod(): unknown;
}

declare module '@rtcl/wasm' {
  const init: (input?: unknown) => Promise<unknown>;
  export default init;
  export class RtclHandle {
    constructor();
    exec(script: string): string;
    dispatch_event(script: string): void;
    design_load(script: string): string;
    design_catalog_json(): string;
    set_output_handler(fn: (s: string) => void): void;
    register_command(name: string, fn: (arg: string) => string): void;
    register_module(name: string, mod: unknown): void;
  }
}

declare module '*.tcl?raw' {
  const text: string;
  export default text;
}

declare module '*?raw' {
  const content: string;
  export default content;
}

declare module '@rtcl/wasm?raw' {
  const content: string;
  export default content;
}

declare module '@rtcl/regexpmod?raw' {
  const content: string;
  export default content;
}

declare module '@rtcl/ui-runtime?raw' {
  const content: string;
  export default content;
}
