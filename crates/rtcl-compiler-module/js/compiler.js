// compiler.js — browser/Node loader for the optional rtcl Tcl → wasm compiler
// module (pkg/rtcl_compiler.wasm).
//
// The compiler is an independent, zero-import wasm module with the shared rtcl
// numeric envelope ABI (docs/MODULARIZATION.md §3): alloc / rtcl_mod_exec /
// res_ptr / res_len / rtcl_module_abi.  This file has no Node-only imports so
// it runs unchanged in a browser worker/page and under Node.
//
// Usage:
//   import { loadCompilerModule } from "./compiler.js";
//   const cc = await loadCompilerModule(new URL("./pkg/rtcl_compiler.wasm", import.meta.url));
//   const { bytes, manifest } = cc.compile("set x [expr {1 + 2}]");
//   const { bytes } = cc.compile("proc add {a b} { expr {$a + $b} }", { unit: "fn" });
//   const { bytes } = cc.compileModule(src, { name: "math" });

const textDecoder = new TextDecoder("utf-8", { fatal: true });
const textEncoder = new TextEncoder();
export const COMPILER_MODULE_ABI = 1;

function toU8(x) {
    if (x instanceof Uint8Array) return x;
    if (x instanceof ArrayBuffer) return new Uint8Array(x);
    if (ArrayBuffer.isView(x)) return new Uint8Array(x.buffer, x.byteOffset, x.byteLength);
    throw new TypeError("expected bytes");
}

function isBytesLike(x) {
    return x instanceof ArrayBuffer || ArrayBuffer.isView(x);
}

function encodeEnvelope(words) {
    const encoded = words.map((w) => textEncoder.encode(String(w)));
    let size = 4;
    for (const b of encoded) size += 4 + b.length;
    const out = new Uint8Array(size);
    const view = new DataView(out.buffer);
    view.setUint32(0, encoded.length, true);
    let pos = 4;
    for (const b of encoded) {
        view.setUint32(pos, b.length, true);
        pos += 4;
        out.set(b, pos);
        pos += b.length;
    }
    return out;
}

function decodeEnvelope(bytes) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (bytes.length < 8) throw new Error("compiler module: truncated result envelope");
    const tag = view.getUint32(0, true);
    const count = view.getUint32(4, true);
    let pos = 8;
    const fields = [];
    for (let i = 0; i < count; i++) {
        if (pos + 4 > bytes.length) throw new Error("compiler module: truncated result record");
        const len = view.getUint32(pos, true);
        pos += 4;
        if (pos + len > bytes.length) throw new Error("compiler module: result record out of bounds");
        fields.push(bytes.slice(pos, pos + len));
        pos += len;
    }
    if (tag === 1) {
        const code = fields[0] ? textDecoder.decode(fields[0]) : "EERROR";
        const msg = fields[1] ? textDecoder.decode(fields[1]) : "compiler module error";
        const err = new Error(`compiler module: ${msg} (${code})`);
        err.moduleCode = code;
        throw err;
    }
    if (tag !== 0) throw new Error(`compiler module: unknown result tag ${tag}`);
    return fields;
}

export class TowasmCompiler {
    constructor(exports) {
        for (const name of ["rtcl_module_abi", "alloc", "rtcl_mod_exec", "res_ptr", "res_len"]) {
            if (typeof exports[name] !== "function") {
                throw new Error(`compiler module: missing export '${name}'`);
            }
        }
        if (!(exports.memory instanceof WebAssembly.Memory)) {
            throw new Error("compiler module: missing memory export");
        }
        const abi = Number(exports.rtcl_module_abi()) | 0;
        if (abi !== COMPILER_MODULE_ABI) {
            throw new Error(
                `compiler module: ABI mismatch (module=${abi}, expected=${COMPILER_MODULE_ABI})`,
            );
        }
        this.exports = exports;
        this.moduleAbi = abi;
    }

    /** Call one numeric-envelope op and return raw result fields (Uint8Array[]). */
    call(op, args = []) {
        const input = encodeEnvelope([op, ...args]);
        const ptr = Number(this.exports.alloc(input.length)) >>> 0;
        if (ptr === 0) throw new Error(`compiler module: alloc(${input.length}) failed`);
        new Uint8Array(this.exports.memory.buffer, ptr, input.length).set(input);
        Number(this.exports.rtcl_mod_exec(ptr, input.length)) >>> 0;
        const rp = Number(this.exports.res_ptr()) >>> 0;
        const rl = Number(this.exports.res_len()) >>> 0;
        if (rp + rl > this.exports.memory.buffer.byteLength) {
            throw new Error("compiler module: result out of bounds");
        }
        const out = new Uint8Array(this.exports.memory.buffer, rp, rl).slice();
        return decodeEnvelope(out);
    }

    version() {
        const fields = this.call("version");
        return fields.length ? textDecoder.decode(fields[0]) : "";
    }

    /**
     * Compile Tcl source to an independent wasm module.
     * opts: { unit: "script"|"fn"|"module"|"app", name?: string, debug?: boolean }
     * Returns { bytes: Uint8Array, manifest: string, unit, name }.
     */
    compile(source, opts = {}) {
        if (typeof source !== "string") throw new TypeError("compile: source must be a string");
        const unit = opts.unit || "script";
        const name = opts.name === undefined ? "" : String(opts.name);
        const debug = opts.debug === true || opts.flags === "debug";
        const flags = debug ? "debug" : "";
        const fields = this.call("compile", [unit, name, flags, source]);
        if (fields.length < 2) throw new Error("compiler module: compile returned incomplete result");
        return {
            bytes: fields[0],
            manifest: textDecoder.decode(fields[1]),
            unit,
            name,
        };
    }

    /** Same as compile, but returns base64 text + manifest (for Tcl-world proxies). */
    compileBase64(source, opts = {}) {
        if (typeof source !== "string") throw new TypeError("compileBase64: source must be a string");
        const unit = opts.unit || "script";
        const name = opts.name === undefined ? "" : String(opts.name);
        const debug = opts.debug === true || opts.flags === "debug";
        const fields = this.call("compile-b64", [unit, name, debug ? "debug" : "", source]);
        return {
            base64: textDecoder.decode(fields[0]),
            manifest: textDecoder.decode(fields[1]),
            unit,
            name,
        };
    }

    compileScript(source, opts = {}) {
        return this.compile(source, { ...opts, unit: "script" });
    }

    compileFn(source, opts = {}) {
        return this.compile(source, { ...opts, unit: "fn" });
    }

    compileModule(source, opts = {}) {
        return this.compile(source, { ...opts, unit: "module" });
    }

    compileApp(source, opts = {}) {
        return this.compile(source, { ...opts, unit: "app" });
    }

    /** Compile and return a host-compiled WebAssembly.Module (validates bytes). */
    compileToModule(source, opts = {}) {
        const res = this.compile(source, opts);
        return { ...res, module: new WebAssembly.Module(res.bytes) };
    }
}

/**
 * Load the compiler wasm module.
 * `source` may be: WebAssembly.Module, WebAssembly.Instance, Uint8Array /
 * ArrayBuffer (raw wasm bytes), a URL/string/Request, or a Response.
 */
export async function loadCompilerModule(source) {
    if (source instanceof WebAssembly.Instance) return new TowasmCompiler(source.exports);
    if (source instanceof WebAssembly.Module) {
        return new TowasmCompiler(new WebAssembly.Instance(source, {}).exports);
    }
    if (isBytesLike(source)) {
        const mod = await WebAssembly.compile(toU8(source));
        return new TowasmCompiler(new WebAssembly.Instance(mod, {}).exports);
    }
    if (source instanceof Response) {
        try {
            const { instance } = await WebAssembly.instantiateStreaming(Promise.resolve(source), {});
            return new TowasmCompiler(instance.exports);
        } catch {
            const bytes = await source.arrayBuffer();
            const mod = await WebAssembly.compile(bytes);
            return new TowasmCompiler(new WebAssembly.Instance(mod, {}).exports);
        }
    }
    if (typeof source === "string" || source instanceof URL || source instanceof Request) {
        const res = await fetch(source);
        if (!res.ok) throw new Error(`fetch ${source}: HTTP ${res.status}`);
        const bytes = await res.arrayBuffer();
        const mod = await WebAssembly.compile(bytes);
        return new TowasmCompiler(new WebAssembly.Instance(mod, {}).exports);
    }
    throw new TypeError("loadCompilerModule: unsupported source (need bytes, URL, Response or Module)");
}
