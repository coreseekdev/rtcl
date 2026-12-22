export interface RtclWorkerClientOptions {
  workerUrl?: string | URL;
  workerFactory?: (url: string | URL, options: { type: string }) => WorkerLike;
  workerOptions?: { type?: string };
  /** Per-call timeout in ms; 0 disables. Default 30000. */
  timeoutMs?: number;
  /** Respawn a fresh worker after a fatal trap/exit. Default true. */
  autoRespawn?: boolean;
  /** Applied after worker ready; 0 means unlimited for stepBudget. */
  stepBudget?: number;
  recursionLimit?: number;
  rawStrings?: boolean;
}

export interface WorkerLike {
  postMessage(message: unknown, transfer?: unknown[]): void;
  terminate?: () => void | Promise<unknown>;
  on?: (event: string, listener: (...args: any[]) => void) => void;
  addEventListener?: (event: string, listener: (event: any) => void) => void;
}

export interface ResourceStats {
  abiVersion: number;
  cmdCount: number;
  stepBudget: number | null;
  stepsUsed: number;
  stepBudgetRemaining: number | null;
  recursionLimit: number;
  callDepth: number;
  nestDepth: number;
  stackBudgetBytes: number;
  stackUsedBytes: number;
  tclLimitActive: number;
  tclLimitExceeded: number;
  tclCommandLimit: number | null;
  tclTimeLimitMs: number | null;
  memoryPages: number;
  memoryBytes: number;
  jitCallInFlight: boolean;
  jitStats: string | null;
  issues: string[];
}

export interface RuntimeModuleInfo {
  name: string;
  loaded: boolean;
}

export declare class RtclWorkerError extends Error {
  constructor(
    message: string,
    options?: { code?: string; fatal?: boolean; output?: string; cause?: unknown },
  );
  code: string;
  fatal: boolean;
  output: string;
}

export declare class RtclWorkerClient {
  constructor(options?: RtclWorkerClientOptions);
  static create(options?: RtclWorkerClientOptions): Promise<RtclWorkerClient>;
  readonly state: string;
  readonly readyInfo: { fs: string | null; abiVersion: number | null } | null;
  ready(): Promise<{ fs: string | null; abiVersion: number | null }>;
  onOutput(callback: (text: string) => void): () => void;
  exec(script: string, options?: { timeoutMs?: number }): Promise<string>;
  isComplete(script: string): Promise<boolean>;
  setStepBudget(steps: number): Promise<void>;
  setRecursionLimit(depth: number): Promise<void>;
  setRawStrings(enabled: boolean): Promise<void>;
  resourceStats(): Promise<ResourceStats>;
  runtimeModules(): Promise<RuntimeModuleInfo[]>;
  restart(): Promise<void>;
  terminate(): Promise<void>;
}

export default RtclWorkerClient;
