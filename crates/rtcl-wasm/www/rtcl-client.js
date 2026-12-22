// rtcl-client.js — safe browser/Node wrapper around the rtcl Worker.
//
// The Tcl VM lives only inside rtcl-worker.js. Callers never receive a raw
// RtclHandle or wasm exports: every call is an async message. A wasm trap or
// stack overflow can only poison that worker; this client rejects the failed
// call, drops the dead worker, and optionally respawns a fresh one for the
// next request. Default per-call timeout terminates a hung worker.
//
// Usage (browser):
//   import { RtclWorkerClient } from './rtcl-client.js';
//   const rtcl = await RtclWorkerClient.create({ stepBudget: 5_000_000 });
//   const out = await rtcl.exec('expr {6 * 7}'); // "42"
//   console.log(await rtcl.resourceStats());
//   await rtcl.terminate();
//
// Node worker_threads:
//   import { Worker } from 'node:worker_threads';
//   const rtcl = await RtclWorkerClient.create({
//     workerFactory: (url, opts) => new Worker(url, opts),
//   });

const DEFAULT_WORKER_URL = new URL('./rtcl-worker.js', import.meta.url);

export class RtclWorkerError extends Error {
  constructor(message, { code = 'RTCL_WORKER_ERROR', fatal = false, output = '', cause } = {}) {
    super(message, cause === undefined ? undefined : { cause });
    this.name = 'RtclWorkerError';
    this.code = code;
    this.fatal = fatal;
    this.output = output;
  }
}

export class RtclWorkerClient {
  #workerUrl;
  #workerFactory;
  #workerOptions;
  #timeoutMs;
  #autoRespawn;
  #defaults;
  #worker = null;
  #generation = 0;
  #nextId = 1;
  #pending = new Map();
  #outputListeners = new Set();
  #readyPromise = null;
  #readyInfo = null;
  #spawnPromise = null;
  #dead = false;
  #closed = false;
  #lastError = null;
  #state = 'starting';

  constructor(options = {}) {
    this.#workerUrl = options.workerUrl ?? DEFAULT_WORKER_URL;
    const factory =
      options.workerFactory ??
      ((url, opts) => {
        if (typeof Worker !== 'function') {
          throw new RtclWorkerError(
            'RtclWorkerClient: Worker is unavailable; pass workerFactory',
            { code: 'NO_WORKER' },
          );
        }
        return new Worker(url, opts);
      });
    this.#workerFactory = factory;
    this.#workerOptions = options.workerOptions ?? { type: 'module' };
    this.#timeoutMs = options.timeoutMs === undefined ? 30_000 : Number(options.timeoutMs);
    this.#autoRespawn = options.autoRespawn !== false;
    this.#defaults = {
      stepBudget: options.stepBudget,
      recursionLimit: options.recursionLimit,
      rawStrings: options.rawStrings,
    };
    this._startWorker();
  }

  static async create(options = {}) {
    const client = new RtclWorkerClient(options);
    await client.ready();
    return client;
  }

  get state() {
    return this.#state;
  }

  get readyInfo() {
    return this.#readyInfo;
  }

  ready() {
    if (this.#closed) {
      return Promise.reject(new RtclWorkerError('client is closed', { code: 'CLOSED' }));
    }
    return this.#readyPromise;
  }

  onOutput(callback) {
    if (typeof callback !== 'function') throw new TypeError('onOutput expects a function');
    this.#outputListeners.add(callback);
    return () => this.#outputListeners.delete(callback);
  }

  _emitOutput(text) {
    if (!text) return;
    for (const cb of this.#outputListeners) {
      try {
        cb(String(text));
      } catch {
        /* listener errors must not break the RPC channel */
      }
    }
  }

  _startWorker() {
    const generation = ++this.#generation;
    this.#state = 'starting';
    this.#dead = false;
    this.#lastError = null;
    let resolveReady;
    let rejectReady;
    this.#readyPromise = new Promise((resolve, reject) => {
      resolveReady = resolve;
      rejectReady = reject;
    });
    this.#readyInfo = null;

    let worker;
    try {
      worker = this.#workerFactory(this.#workerUrl, this.#workerOptions);
    } catch (e) {
      this.#state = 'dead';
      this.#dead = true;
      this.#lastError = new RtclWorkerError(String(e && e.message || e), {
        code: 'WORKER_START',
        fatal: true,
        cause: e,
      });
      rejectReady(this.#lastError);
      return this.#readyPromise;
    }
    this.#worker = worker;
    this.#spawnPromise = null;

    const onMessage = (data) => {
      if (generation !== this.#generation) return;
      this._handleMessage(worker, data, resolveReady, rejectReady);
    };
    if (typeof worker.on === 'function') {
      worker.on('message', onMessage);
      worker.on('error', (e) => this._failWorker(worker, generation, e, 'WORKER_CRASH'));
      worker.on('exit', (code) => {
        if (generation !== this.#generation || this.#closed) return;
        this._failWorker(
          worker,
          generation,
          new RtclWorkerError(`worker exited unexpectedly (${code})`, {
            code: 'WORKER_EXIT',
            fatal: true,
          }),
          'WORKER_EXIT',
        );
      });
    } else if (typeof worker.addEventListener === 'function') {
      worker.addEventListener('message', (ev) => onMessage(ev.data));
      worker.addEventListener('error', (ev) =>
        this._failWorker(
          worker,
          generation,
          ev.error || new Error(ev.message || 'worker error'),
          'WORKER_CRASH',
        ),
      );
      worker.addEventListener('messageerror', () =>
        this._failWorker(worker, generation, new Error('worker messageerror'), 'WORKER_CRASH'),
      );
    }
    return this.#readyPromise;
  }

  async _handleMessage(worker, msg, resolveReady, rejectReady) {
    if (!msg || typeof msg !== 'object') return;
    if (msg.type === 'ready') {
      if (this.#state === 'ready') return;
      this.#readyInfo = { fs: msg.fs ?? null, abiVersion: msg.abiVersion ?? null };
      try {
        await this._applyDefaults();
        if (worker !== this.#worker || this.#dead) return;
        this.#state = 'ready';
        resolveReady(this.#readyInfo);
      } catch (e) {
        rejectReady(e);
        this._failWorker(worker, this.#generation, e, 'INIT_FAILED');
      }
      return;
    }
    if (msg.type === 'init-error') {
      const err = new RtclWorkerError(String(msg.error || 'worker init failed'), {
        code: 'INIT_ERROR',
        fatal: true,
      });
      rejectReady(err);
      this._failWorker(worker, this.#generation, err, 'INIT_ERROR');
      return;
    }
    if (msg.id === undefined) return;
    const entry = this.#pending.get(msg.id);
    if (!entry) return;
    this.#pending.delete(msg.id);
    clearTimeout(entry.timer);
    this._emitOutput(msg.output);
    if (msg.fatal) {
      const err = new RtclWorkerError(String(msg.error || 'wasm trap'), {
        code: 'TRAP',
        fatal: true,
        output: msg.output || '',
      });
      entry.reject(err);
      this._failWorker(worker, this.#generation, err, 'TRAP');
      return;
    }
    if (msg.ok) {
      entry.resolve(msg.result);
    } else {
      entry.reject(
        new RtclWorkerError(String(msg.error || 'Tcl error'), {
          code: 'TCL_ERROR',
          fatal: false,
          output: msg.output || '',
        }),
      );
    }
  }

  async _applyDefaults() {
    const d = this.#defaults;
    if (d.stepBudget !== undefined) {
      await this._request('setStepBudget', { steps: Number(d.stepBudget) >>> 0 }, 0);
    }
    if (d.recursionLimit !== undefined) {
      await this._request('setRecursionLimit', { depth: Number(d.recursionLimit) >>> 0 }, 0);
    }
    if (d.rawStrings !== undefined) {
      await this._request('setRawStrings', { enabled: Boolean(d.rawStrings) }, 0);
    }
  }

  _failWorker(worker, generation, cause, code = 'WORKER_DEAD', terminate = true) {
    if (generation === this.#generation) {
      const err =
        cause instanceof RtclWorkerError
          ? cause
          : new RtclWorkerError(String(cause && cause.message || cause), {
              code,
              fatal: true,
              cause,
            });
      this.#dead = true;
      this.#state = 'dead';
      this.#lastError = err;
      this.#worker = null;
      this.#spawnPromise = null;
      for (const [, entry] of this.#pending) {
        clearTimeout(entry.timer);
        entry.reject(err);
      }
      this.#pending.clear();
    }
    if (terminate && worker && typeof worker.terminate === 'function') {
      try {
        const r = worker.terminate();
        if (r && typeof r.catch === 'function') r.catch(() => {});
      } catch {
        /* already gone */
      }
    }
  }

  _request(op, payload = {}, timeoutMs = this.#timeoutMs) {
    if (this.#closed) {
      return Promise.reject(new RtclWorkerError('client is closed', { code: 'CLOSED' }));
    }
    const worker = this.#worker;
    if (!worker || this.#dead) {
      return Promise.reject(
        this.#lastError ||
          new RtclWorkerError('worker is not running', { code: 'WORKER_DEAD', fatal: true }),
      );
    }
    const id = this.#nextId++;
    return new Promise((resolve, reject) => {
      const timer =
        timeoutMs > 0
          ? setTimeout(() => {
              const entry = this.#pending.get(id);
              if (!entry) return;
              this.#pending.delete(id);
              const err = new RtclWorkerError(`worker call timed out after ${timeoutMs}ms`, {
                code: 'TIMEOUT',
                fatal: true,
              });
              entry.reject(err);
              this._failWorker(worker, this.#generation, err, 'TIMEOUT');
            }, timeoutMs)
          : null;
      this.#pending.set(id, { resolve, reject, timer });
      try {
        worker.postMessage({ id, op, ...payload });
      } catch (e) {
        if (timer) clearTimeout(timer);
        this.#pending.delete(id);
        reject(
          new RtclWorkerError(String(e && e.message || e), {
            code: 'WORKER_POST',
            fatal: true,
            cause: e,
          }),
        );
      }
    });
  }

  async _ensureWorker() {
    if (this.#closed) throw new RtclWorkerError('client is closed', { code: 'CLOSED' });
    if (!this.#dead && this.#worker) {
      await this.#readyPromise;
      return;
    }
    if (!this.#autoRespawn) {
      throw (
        this.#lastError ||
        new RtclWorkerError('worker is dead and autoRespawn is disabled', {
          code: 'WORKER_DEAD',
          fatal: true,
        })
      );
    }
    if (!this.#spawnPromise) {
      this.#spawnPromise = this._startWorker().catch((e) => {
        this.#spawnPromise = null;
        throw e;
      });
    }
    await this.#spawnPromise;
    if (this.#dead) throw this.#lastError;
  }

  async _call(op, payload = {}, opts = {}) {
    await this._ensureWorker();
    const timeoutMs =
      opts.timeoutMs === undefined ? this.#timeoutMs : Number(opts.timeoutMs);
    try {
      return await this._request(op, payload, timeoutMs);
    } catch (e) {
      if (e instanceof RtclWorkerError && e.fatal && !this.#autoRespawn) throw e;
      throw e;
    }
  }

  async exec(script, opts = {}) {
    return this._call('exec', { script: String(script) }, opts);
  }

  async isComplete(script) {
    return this._call('isComplete', { script: String(script) });
  }

  async setStepBudget(steps) {
    return this._call('setStepBudget', { steps: Number(steps) >>> 0 });
  }

  async setRecursionLimit(depth) {
    return this._call('setRecursionLimit', { depth: Number(depth) >>> 0 });
  }

  async setRawStrings(enabled) {
    return this._call('setRawStrings', { enabled: Boolean(enabled) });
  }

  async resourceStats() {
    return this._call('resourceStats', {});
  }

  async runtimeModules() {
    return this._call('runtimeModules', {});
  }

  async restart() {
    if (this.#closed) throw new RtclWorkerError('client is closed', { code: 'CLOSED' });
    const old = this.#worker;
    this.#worker = null;
    this.#dead = true;
    this.#spawnPromise = null;
    this.#state = 'restarting';
    const err = new RtclWorkerError('worker restarted', { code: 'RESTARTED', fatal: true });
    for (const [, entry] of this.#pending) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    this.#pending.clear();
    if (old && typeof old.terminate === 'function') {
      try {
        await Promise.resolve(old.terminate());
      } catch {
        /* ignore */
      }
    }
    return this._ensureWorker();
  }

  async terminate() {
    if (this.#closed) return;
    this.#closed = true;
    this.#state = 'closed';
    const old = this.#worker;
    this.#worker = null;
    this.#dead = true;
    this.#spawnPromise = null;
    const err = new RtclWorkerError('client closed', { code: 'CLOSED', fatal: true });
    for (const [, entry] of this.#pending) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    this.#pending.clear();
    if (old && typeof old.terminate === 'function') {
      try {
        await Promise.resolve(old.terminate());
      } catch {
        /* ignore */
      }
    }
  }
}

export default RtclWorkerClient;
