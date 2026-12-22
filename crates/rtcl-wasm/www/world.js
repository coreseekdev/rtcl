// world.js — browser/Node world runtime for rtcl wasm worlds.
//
// Owns one RtclHandle (engine wasm), one or more wasm module packages loaded
// from deterministic stored zips (`rtcl.package` manifest), module epochs
// with atomic hot replacement, isolated output capture, portable Tcl state
// snapshots, and debug-symbol lookup for Tcl-built wasm.
//
// Reference design: specs/WASM-WORLD-2026-12.md. No Node-only imports so the
// same module runs in a browser worker / page and under Node tests.

const MANIFEST_NAME = "rtcl.package";
const MANIFEST_HEADER = "rtcl-package v1";
const ENGINE_ABI_DEFAULT = 0x00020000;

// ── Small utilities ────────────────────────────────────────────────────────

function toU8(x) {
    if (x instanceof Uint8Array) return x;
    if (x instanceof ArrayBuffer) return new Uint8Array(x);
    if (ArrayBuffer.isView(x)) return new Uint8Array(x.buffer, x.byteOffset, x.byteLength);
    throw new TypeError("expected bytes");
}

function align4(n) {
    return (n + 3) & ~3;
}

const textDecoder = new TextDecoder("utf-8");
const textDecoderFatal = new TextDecoder("utf-8", { fatal: true });

// FNV-1a 64-bit kept on two unsigned 32-bit lanes: hashing the 2MB stdlib
// package with BigInt per byte cost ~250ms in V8 (the dominant World.create
// cost).  The 64-bit prime 0x100000001b3 splits into hi=0x100, lo=0x1b3;
// both half-products fit exactly in a JS Number, so the result matches the
// Rust `fnv1a64` bit-for-bit without BigInt.
const FNV_OFFSET_LO = 0x84222325;
const FNV_OFFSET_HI = 0xcbf29ce4;
const FNV_PRIME_LO = 0x1b3;
const FNV_PRIME_HI = 0x100;

class Fnv64 {
    constructor() {
        this.lo = FNV_OFFSET_LO;
        this.hi = FNV_OFFSET_HI;
    }
    update(bytes) {
        let lo = this.lo;
        let hi = this.hi;
        for (let i = 0; i < bytes.length; i++) {
            lo = (lo ^ bytes[i]) >>> 0;
            // 64-bit multiply by 0x100000001b3 using 16-bit limbs so every
            // intermediate stays an exact int32/Number (no BigInt, no
            // floating floor/mod in the per-byte hot loop).
            const x0 = lo & 0xffff;
            const x1 = lo >>> 16;
            const p = x0 * FNV_PRIME_LO;
            const t = x1 * FNV_PRIME_LO + (p >>> 16);
            const newLo = (((t & 0xffff) << 16) | (p & 0xffff)) >>> 0;
            const newHi =
                ((t >>> 16) + Math.imul(hi, FNV_PRIME_LO) + Math.imul(lo, FNV_PRIME_HI)) >>> 0;
            lo = newLo;
            hi = newHi;
        }
        this.lo = lo;
        this.hi = hi;
        return this;
    }
    hex() {
        return this.hi.toString(16).padStart(8, "0") + this.lo.toString(16).padStart(8, "0");
    }
}

/** 32-bit FNV-1a hash (matches Rust `fnv1a32` used for direct-module op ids). */
export function fnv1a32(str) {
    let h = 0x811c9dc5;
    const bytes = typeof str === "string" ? new TextEncoder().encode(str) : str;
    for (let i = 0; i < bytes.length; i++) {
        h ^= bytes[i];
        h = Math.imul(h, 0x01000193) >>> 0;
    }
    return h >>> 0;
}

export function fnv1a64Hex(bytes) {
    return new Fnv64().update(toU8(bytes)).hex();
}

const CRC_TABLE = (() => {
    const t = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
        let c = n;
        for (let k = 0; k < 8; k++) {
            c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
        }
        t[n] = c >>> 0;
    }
    return t;
})();

export function crc32(bytes) {
    let crc = 0xffffffff;
    for (let i = 0; i < bytes.length; i++) {
        crc = CRC_TABLE[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
    }
    return (crc ^ 0xffffffff) >>> 0;
}

function writeU32(view, offset, v) {
    view.setUint32(offset, v >>> 0, true);
}

function writeU16(view, offset, v) {
    view.setUint16(offset, v & 0xffff, true);
}

function readU32(view, offset) {
    return view.getUint32(offset, true) >>> 0;
}

function readU16(view, offset) {
    return view.getUint16(offset, true) >>> 0;
}

function tokenDecode(s) {
    if (!s.includes("%")) return s;
    const bytes = [];
    const enc = new TextEncoder().encode(s);
    for (let i = 0; i < enc.length; i++) {
        if (enc[i] === 0x25 && i + 2 < enc.length) {
            const hex = String.fromCharCode(enc[i + 1], enc[i + 2]);
            if (/^[0-9a-fA-F]{2}$/.test(hex)) {
                bytes.push(parseInt(hex, 16));
                i += 2;
                continue;
            }
        }
        bytes.push(enc[i]);
    }
    return textDecoder.decode(new Uint8Array(bytes));
}

// ── Deterministic stored ZIP reader/writer (method 0 only) ──────────────────

/** Write a deterministic stored zip (zero mtime, UTF-8 names). */
export function writeStoredZip(entries) {
    const list = entries instanceof Map ? [...entries.entries()] : entries;
    const enc = new TextEncoder();
    const chunks = [];
    const central = [];
    let offset = 0;
    for (const [name, dataRaw] of list) {
        const data = toU8(dataRaw);
        const nameBytes = enc.encode(name);
        if (nameBytes.length > 0xffff) throw new Error("zip: entry name too long");
        const crc = crc32(data);
        if (data.length > 0xffffffff) throw new Error("zip: entry too large");
        const localOffset = offset;
        const local = new Uint8Array(30);
        const lv = new DataView(local.buffer);
        writeU32(lv, 0, 0x04034b50);
        writeU16(lv, 4, 20);
        writeU16(lv, 6, 0x0800);
        writeU16(lv, 8, 0);
        writeU16(lv, 10, 0);
        writeU16(lv, 12, 0);
        writeU32(lv, 14, crc);
        writeU32(lv, 18, data.length);
        writeU32(lv, 22, data.length);
        writeU16(lv, 26, nameBytes.length);
        writeU16(lv, 28, 0);
        chunks.push(local, nameBytes, data);
        offset += 30 + nameBytes.length + data.length;

        const cd = new Uint8Array(46);
        const cv = new DataView(cd.buffer);
        writeU32(cv, 0, 0x02014b50);
        writeU16(cv, 4, 20);
        writeU16(cv, 6, 20);
        writeU16(cv, 8, 0x0800);
        writeU16(cv, 10, 0);
        writeU16(cv, 12, 0);
        writeU16(cv, 14, 0);
        writeU32(cv, 16, crc);
        writeU32(cv, 20, data.length);
        writeU32(cv, 24, data.length);
        writeU16(cv, 28, nameBytes.length);
        writeU16(cv, 30, 0);
        writeU16(cv, 32, 0);
        writeU16(cv, 34, 0);
        writeU16(cv, 36, 0);
        writeU32(cv, 38, 0);
        writeU32(cv, 42, localOffset);
        central.push(cd, nameBytes);
    }
    const cdBytes = concatBytes(central);
    const eocd = new Uint8Array(22);
    const ev = new DataView(eocd.buffer);
    writeU32(ev, 0, 0x06054b50);
    writeU16(ev, 4, 0);
    writeU16(ev, 6, 0);
    writeU16(ev, 8, list.length);
    writeU16(ev, 10, list.length);
    writeU32(ev, 12, cdBytes.length);
    writeU32(ev, 16, offset);
    writeU16(ev, 20, 0);
    return concatBytes([...chunks, cdBytes, eocd]);
}

function concatBytes(parts) {
    let total = 0;
    for (const p of parts) total += p.length;
    const out = new Uint8Array(total);
    let pos = 0;
    for (const p of parts) {
        out.set(p, pos);
        pos += p.length;
    }
    return out;
}

/** Read a stored-method zip; rejects encrypted/compressed entries. */
export function readStoredZip(bytesRaw) {
    const bytes = toU8(bytesRaw);
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (bytes.length < 22) throw new Error("zip: file too short");
    let eocd = -1;
    const min = Math.max(0, bytes.length - 22 - 0xffff);
    for (let pos = bytes.length - 22; pos >= min; pos--) {
        if (readU32(view, pos) === 0x06054b50) {
            const commentLen = readU16(view, pos + 20);
            if (pos + 22 + commentLen === bytes.length) {
                eocd = pos;
                break;
            }
        }
    }
    if (eocd < 0) throw new Error("zip: end of central directory not found");
    const total = readU16(view, eocd + 10);
    const cdSize = readU32(view, eocd + 12);
    const cdOffset = readU32(view, eocd + 16);
    if (cdOffset + cdSize > bytes.length) throw new Error("zip: central directory out of bounds");
    const out = new Map();
    let pos = cdOffset;
    for (let i = 0; i < total; i++) {
        if (readU32(view, pos) !== 0x02014b50) throw new Error("zip: bad central directory signature");
        const flags = readU16(view, pos + 8);
        const method = readU16(view, pos + 10);
        const crc = readU32(view, pos + 16);
        const compSize = readU32(view, pos + 20);
        const uncompSize = readU32(view, pos + 24);
        const nameLen = readU16(view, pos + 28);
        const extraLen = readU16(view, pos + 30);
        const commentLen = readU16(view, pos + 32);
        const localOff = readU32(view, pos + 42);
        if (flags & 1) throw new Error("zip: encrypted entries are not supported");
        if (method !== 0) throw new Error(`zip: compression method ${method} is not supported (stored only)`);
        const nameBytes = bytes.subarray(pos + 46, pos + 46 + nameLen);
        const name = textDecoder.decode(nameBytes);
        pos += 46 + nameLen + extraLen + commentLen;
        if (localOff + 30 > bytes.length || readU32(view, localOff) !== 0x04034b50) {
            throw new Error(`zip: bad local header for '${name}'`);
        }
        const lName = readU16(view, localOff + 26);
        const lExtra = readU16(view, localOff + 28);
        const lMethod = readU16(view, localOff + 8);
        if (lMethod !== 0) throw new Error(`zip: entry '${name}' is compressed (method ${lMethod})`);
        const start = localOff + 30 + lName + lExtra;
        if (start + compSize > bytes.length) throw new Error(`zip: entry '${name}' out of bounds`);
        if (compSize !== uncompSize) throw new Error(`zip: stored entry '${name}' size mismatch`);
        const data = bytes.slice(start, start + compSize);
        if (crc32(data) !== crc) throw new Error(`zip: entry '${name}' crc32 mismatch`);
        if (out.has(name)) throw new Error(`zip: duplicate entry '${name}'`);
        out.set(name, data);
    }
    return out;
}

// ── Package manifest + verification ────────────────────────────────────────

function parseHex32(s) {
    const v = parseInt(String(s).replace(/^0x/i, ""), 16);
    if (!Number.isFinite(v)) throw new Error(`manifest: bad hex number '${s}'`);
    return v >>> 0;
}

function parseKv(tokens) {
    const kv = {};
    for (const t of tokens) {
        const i = t.indexOf("=");
        if (i < 0) throw new Error(`manifest: expected key=value, got '${t}'`);
        const k = t.slice(0, i);
        if (Object.prototype.hasOwnProperty.call(kv, k)) throw new Error(`manifest: duplicate field '${k}'`);
        kv[k] = tokenDecode(t.slice(i + 1));
    }
    return kv;
}

export function parseManifest(text) {
    const lines = String(text).split(/\r?\n/);
    let seenHeader = false;
    const m = {
        name: "",
        version: "",
        kind: "",
        engine_abi: 0,
        module_id: "",
        module_abi: 0,
        wasm: [],
        scripts: [],
        init: [],
        commands: [],
        metadata: {},
    };
    for (let lineno = 0; lineno < lines.length; lineno++) {
        const line = lines[lineno].trim();
        if (!line || line.startsWith("#")) continue;
        if (!seenHeader) {
            if (line !== MANIFEST_HEADER) {
                throw new Error(`manifest line ${lineno + 1}: expected '${MANIFEST_HEADER}'`);
            }
            seenHeader = true;
            continue;
        }
        const toks = line.split(/\s+/);
        const head = toks[0];
        if (head === "wasm") {
            const kv = parseKv(toks.slice(1));
            const size = Number(kv.size);
            if (!Number.isInteger(size) || size < 0) throw new Error(`manifest line ${lineno + 1}: bad size`);
            const debugSymbols = kv.debug_symbols === "1" ? true : kv.debug_symbols === "0" ? false : null;
            if (debugSymbols === null) throw new Error(`manifest line ${lineno + 1}: bad debug_symbols`);
            m.wasm.push({
                flavor: kv.flavor,
                path: kv.path,
                size,
                crc32: parseHex32(kv.crc32),
                fnv: kv.fnv,
                debug_symbols: debugSymbols,
            });
        } else if (head === "script") {
            const kv = parseKv(toks.slice(1));
            const size = Number(kv.size);
            if (!Number.isInteger(size) || size < 0) throw new Error(`manifest line ${lineno + 1}: bad size`);
            m.scripts.push({
                path: kv.path,
                role: kv.role,
                size,
                crc32: parseHex32(kv.crc32),
            });
        } else if (head === "command") {
            const kv = parseKv(toks.slice(1));
            m.commands.push({ name: kv.name, op: kv.op });
        } else if (head === "meta") {
            if (toks.length !== 3) throw new Error(`manifest line ${lineno + 1}: meta expects key value`);
            m.metadata[tokenDecode(toks[1])] = tokenDecode(toks[2]);
        } else {
            const i = line.indexOf("=");
            if (i < 0) throw new Error(`manifest line ${lineno + 1}: expected key=value`);
            const key = line.slice(0, i);
            const val = line.slice(i + 1);
            if (key === "name") m.name = val;
            else if (key === "version") m.version = val;
            else if (key === "kind") m.kind = val;
            else if (key === "engine_abi") m.engine_abi = parseHex32(val);
            else if (key === "module_id") m.module_id = val;
            else if (key === "module_abi") m.module_abi = Number(val) >>> 0;
            else if (key === "init") m.init.push(val);
            else throw new Error(`manifest line ${lineno + 1}: unknown key '${key}'`);
        }
    }
    if (!seenHeader) throw new Error("manifest: missing header");
    return m;
}

export function packageContentHash(files, manifestText) {
    const sorted = [...files.entries()]
        .filter(([p]) => p !== MANIFEST_NAME)
        .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
    const enc = new TextEncoder();
    const lenBuf = new Uint8Array(8);
    const lenView = new DataView(lenBuf.buffer);
    const h = new Fnv64().update(enc.encode("rtcl-package-content-v1\0"));
    for (const [path, data] of sorted) {
        h.update(enc.encode(path));
        h.update(new Uint8Array([0]));
        lenView.setUint32(0, data.length >>> 0, true);
        lenView.setUint32(4, Math.floor(data.length / 0x100000000) >>> 0, true);
        h.update(lenBuf);
        h.update(toU8(data));
    }
    h.update(enc.encode(manifestText));
    return h.hex();
}

const PACKAGE_CACHE = new Map();
const PACKAGE_WEAK = new WeakMap();
const MODULE_CACHE = new Map();
const MODULE_CACHE_CAP = 64;

export function parsePackage(bytesRaw) {
    const bytes = toU8(bytesRaw);
    // Fast path: same bytes object (Buffers/Uint8Arrays) -> O(1) identity hit
    // with no re-hash.  Parsed packages are treated as immutable by runtime.
    const identityKey = bytesRaw instanceof Uint8Array ? bytesRaw : bytes;
    const weakHit = PACKAGE_WEAK.get(identityKey);
    if (weakHit) return weakHit;
    // Fallback for distinct copies with identical bytes: raw fingerprint.
    const cacheKey = `${bytes.length}:${fnv1a64Hex(bytes)}`;
    const hit = PACKAGE_CACHE.get(cacheKey);
    if (hit) {
        PACKAGE_WEAK.set(identityKey, hit);
        return hit;
    }
    const files = readStoredZip(bytes);
    const manifestBytes = files.get(MANIFEST_NAME);
    if (!manifestBytes) throw new Error(`package missing '${MANIFEST_NAME}'`);
    const manifestText = textDecoderFatal.decode(manifestBytes);
    const manifest = parseManifest(manifestText);
    const pkg = {
        manifest,
        manifestText,
        files,
        bytes,
        contentHash: packageContentHash(files, manifestText),
        wasmBytes(debug) {
            const want = debug ? true : false;
            let w = manifest.wasm.find((v) => v.debug_symbols === want);
            if (!w && debug) {
                throw new Error(`package '${manifest.name}' has no debug wasm variant`);
            }
            if (!w) w = manifest.wasm[0];
            if (!w) throw new Error("package has no wasm variants");
            const data = files.get(w.path);
            if (!data) throw new Error(`package missing wasm '${w.path}'`);
            return data;
        },
        scriptText(path) {
            const data = files.get(path);
            if (!data) throw new Error(`package missing script '${path}'`);
            return textDecoderFatal.decode(data);
        },
    };
    verifyPackage(pkg);
    if (PACKAGE_CACHE.size >= 32) {
        PACKAGE_CACHE.delete(PACKAGE_CACHE.keys().next().value);
    }
    PACKAGE_CACHE.set(cacheKey, pkg);
    PACKAGE_WEAK.set(identityKey, pkg);
    return pkg;
}

/**
 * Warm the shared WebAssembly.Module cache for a package without creating
 * a world (compile speed: background/preload path).  Returns the package
 * content hash.  Repeated calls are free.
 */
export async function precompilePackage(packageBytesRaw, { debug = false } = {}) {
    const pkg = parsePackage(packageBytesRaw);
    await compilePackageModule(pkg, !!debug);
    return pkg.contentHash;
}

async function compilePackageModule(pkg, debug) {
    const key = `${pkg.manifest.module_abi}:${pkg.contentHash}:${debug ? 1 : 0}`;
    let pending = MODULE_CACHE.get(key);
    if (pending) return pending;
    const wasmBytes = pkg.wasmBytes(debug);
    pending = WebAssembly.compile(wasmBytes).catch((e) => {
        if (MODULE_CACHE.get(key) === pending) MODULE_CACHE.delete(key);
        throw new Error(
            `module '${pkg.manifest.module_id}': wasm compile failed: ${e && e.message || e}`,
        );
    });
    MODULE_CACHE.set(key, pending);
    if (MODULE_CACHE.size > MODULE_CACHE_CAP) {
        MODULE_CACHE.delete(MODULE_CACHE.keys().next().value);
    }
    return pending;
}

export function verifyPackage(pkg) {
    const m = pkg.manifest;
    if (!m.name || !m.version || !m.kind) throw new Error("manifest: name, version and kind are required");
    if (m.kind !== "stdlib" && m.kind !== "module") throw new Error(`manifest: unknown kind '${m.kind}'`);
    if (!m.wasm.length) throw new Error("manifest: no wasm variants declared");
    if (!m.module_abi) throw new Error("manifest: module_abi must be non-zero");
    let hasRelease = false;
    for (const w of m.wasm) {
        if (w.flavor !== "release" && w.flavor !== "debug") {
            throw new Error(`manifest: unknown wasm flavor '${w.flavor}'`);
        }
        if (!w.debug_symbols) hasRelease = true;
        const data = pkg.files.get(w.path);
        if (!data) throw new Error(`package missing wasm variant '${w.path}'`);
        if (data.length !== w.size) throw new Error(`wasm '${w.path}' size mismatch`);
        if (crc32(data) !== w.crc32) throw new Error(`wasm '${w.path}' crc32 mismatch`);
        if (fnv1a64Hex(data) !== w.fnv) throw new Error(`wasm '${w.path}' fnv hash mismatch`);
        if (data.length < 8 || data[0] !== 0 || data[1] !== 0x61 || data[2] !== 0x73 || data[3] !== 0x6d) {
            throw new Error(`wasm '${w.path}' lacks the \\0asm magic`);
        }
    }
    if (!hasRelease) throw new Error("manifest: a release (debug_symbols=0) variant is required");
    for (const s of m.scripts) {
        const data = pkg.files.get(s.path);
        if (!data) throw new Error(`package missing script '${s.path}'`);
        if (data.length !== s.size) throw new Error(`script '${s.path}' size mismatch`);
        if (crc32(data) !== s.crc32) throw new Error(`script '${s.path}' crc32 mismatch`);
    }
    for (const init of m.init) {
        if (!pkg.files.has(init)) throw new Error(`manifest init script '${init}' is not in the package`);
    }
    return true;
}

// ── Module envelope ABI v1 ─────────────────────────────────────────────────

export function encodeEnvelope(words) {
    const enc = new TextEncoder();
    const parts = [];
    const count = new Uint8Array(4);
    new DataView(count.buffer).setUint32(0, words.length >>> 0, true);
    parts.push(count);
    let total = 4;
    for (const w of words) {
        const bytes = w instanceof Uint8Array ? w : enc.encode(String(w));
        const len = new Uint8Array(4);
        new DataView(len.buffer).setUint32(0, bytes.length >>> 0, true);
        parts.push(len, bytes);
        total += 4 + bytes.length;
    }
    return concatBytes(parts);
}

export function decodeEnvelope(bytes) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (bytes.length < 8) throw new Error("module: truncated result envelope");
    const tag = readU32(view, 0);
    const count = readU32(view, 4);
    let pos = 8;
    const fields = [];
    for (let i = 0; i < count; i++) {
        if (pos + 4 > bytes.length) throw new Error("module: truncated result record");
        const len = readU32(view, pos);
        pos += 4;
        if (pos + len > bytes.length) throw new Error("module: result record out of bounds");
        fields.push(bytes.slice(pos, pos + len));
        pos += len;
    }
    return { tag, fields };
}

/** Call one module op with argv words and return raw result records (Uint8Array[]). */
export function callModuleOp(binding, op, args = []) {
    const ex = binding.exports;
    for (const fn of ["alloc", "rtcl_mod_exec", "res_ptr", "res_len", "rtcl_module_abi"]) {
        if (typeof ex[fn] !== "function") throw new Error(`module '${binding.moduleId}': missing export '${fn}'`);
    }
    const input = encodeEnvelope([op, ...args.map((a) => String(a))]);
    const ptr = Number(ex.alloc(input.length)) >>> 0;
    if (ptr === 0) throw new Error(`module '${binding.moduleId}': alloc(${input.length}) failed`);
    if (!(ex.memory instanceof WebAssembly.Memory)) throw new Error(`module '${binding.moduleId}': no memory export`);
    new Uint8Array(ex.memory.buffer, ptr, input.length).set(input);
    Number(ex.rtcl_mod_exec(ptr, input.length)) >>> 0;
    const rp = Number(ex.res_ptr()) >>> 0;
    const rl = Number(ex.res_len()) >>> 0;
    if (rp + rl > ex.memory.buffer.byteLength) throw new Error(`module '${binding.moduleId}': result out of bounds`);
    const out = new Uint8Array(ex.memory.buffer, rp, rl).slice();
    const { tag, fields } = decodeEnvelope(out);
    if (tag === 1) {
        const code = fields[0] ? textDecoder.decode(fields[0]) : "EERROR";
        const msg = fields[1] ? textDecoder.decode(fields[1]) : "module error";
        const err = new Error(`module '${binding.moduleId}' op '${op}' failed: ${msg} (${code})`);
        err.moduleCode = code;
        throw err;
    }
    if (tag !== 0) throw new Error(`module '${binding.moduleId}': unknown result tag ${tag}`);
    return fields;
}

function recordsToTcl(fields) {
    if (fields.length === 1) return textDecoder.decode(fields[0]);
    return fields.map((f) => textDecoder.decode(f)).join("\n");
}

// ── Wasm custom section + debug map helpers ────────────────────────────────

function readUleb(bytes, off) {
    let result = 0;
    let shift = 0;
    let pos = off;
    for (let i = 0; i < 5; i++) {
        if (pos >= bytes.length) throw new Error("wasm: truncated LEB128");
        const b = bytes[pos++];
        result |= (b & 0x7f) << shift;
        if ((b & 0x80) === 0) return [result >>> 0, pos];
        shift += 7;
    }
    throw new Error("wasm: overlong LEB128");
}

function wasmSections(bytesRaw) {
    const bytes = toU8(bytesRaw);
    if (bytes.length < 8 || bytes[0] !== 0 || bytes[1] !== 0x61 || bytes[2] !== 0x73 || bytes[3] !== 0x6d) {
        throw new Error("wasm: bad magic");
    }
    const sections = [];
    let off = 8;
    while (off < bytes.length) {
        const id = bytes[off++];
        const [size, pstart] = readUleb(bytes, off);
        const end = pstart + size;
        if (end > bytes.length) throw new Error("wasm: section past EOF");
        let customName = null;
        let payloadStart = pstart;
        let payloadEnd = end;
        if (id === 0) {
            const [nameLen, ns] = readUleb(bytes, pstart);
            payloadStart = ns + nameLen;
            if (payloadStart > end) throw new Error("wasm: custom name out of bounds");
            customName = textDecoder.decode(bytes.slice(ns, payloadStart));
            payloadEnd = end;
        }
        sections.push({ id, customName, payload: bytes.slice(payloadStart, payloadEnd) });
        off = end;
    }
    return sections;
}

export function customSectionNames(bytes) {
    return wasmSections(bytes).filter((s) => s.customName !== null).map((s) => s.customName);
}

export function extractCustomSection(bytes, name) {
    const s = wasmSections(bytes).find((sec) => sec.customName === name);
    return s ? s.payload : null;
}

function unescapeDebug(s) {
    let out = "";
    for (let i = 0; i < s.length; i++) {
        const c = s[i];
        if (c === "\\" && i + 1 < s.length) {
            const n = s[++i];
            if (n === "n") out += "\n";
            else if (n === "r") out += "\r";
            else if (n === "t") out += "\t";
            else if (n === "\\") out += "\\";
            else out += "\\" + n;
        } else {
            out += c;
        }
    }
    return out;
}

/** Parse the `rtcl.debug` text custom section; returns null if absent. */
export function readDebugMap(bytes) {
    const payload = extractCustomSection(bytes, "rtcl.debug");
    if (!payload) return null;
    const text = textDecoder.decode(payload);
    const lines = text.split(/\r?\n/);
    if (lines[0] !== "rtcl.debug v1") throw new Error("rtcl.debug: bad header");
    const map = { module: "", kind: "", abi: 0, profile: "", entries: [], sites: [] };
    for (let i = 1; i < lines.length; i++) {
        const line = lines[i];
        if (!line || line.startsWith("#")) continue;
        if (line.startsWith("entry ")) {
            const kv = parseKv(line.slice(6).split(/\s+/));
            const dash = (v) => (v === undefined || v === "-" ? null : unescapeDebug(v));
            const num = (v) => (v === undefined || v === "-" ? null : Number(v));
            map.entries.push({
                kind: unescapeDebug(kv.kind || ""),
                name: unescapeDebug(kv.name || ""),
                export: dash(kv.export),
                export_fast: dash(kv.export_fast),
                source: dash(kv.source),
                line: num(kv.line),
                line_end: num(kv.line_end),
            });
        } else if (line.startsWith("site ")) {
            const rest = line.slice(5);
            const pos = rest.indexOf("command=");
            const entry = { entry: "", source: null, line: 0, command: "" };
            if (pos >= 0) {
                for (const tok of rest.slice(0, pos).trim().split(/\s+/)) {
                    const j = tok.indexOf("=");
                    if (j < 0) continue;
                    const k = tok.slice(0, j);
                    const v = tok.slice(j + 1);
                    if (k === "entry") entry.entry = unescapeDebug(v);
                    else if (k === "source") entry.source = v === "-" ? null : unescapeDebug(v);
                    else if (k === "line") entry.line = Number(v);
                }
                entry.command = unescapeDebug(rest.slice(pos + 8));
            }
            map.sites.push(entry);
        } else {
            const j = line.indexOf("=");
            if (j < 0) continue;
            const k = line.slice(0, j);
            const v = line.slice(j + 1);
            if (k === "module") map.module = unescapeDebug(v);
            else if (k === "kind") map.kind = unescapeDebug(v);
            else if (k === "abi") map.abi = parseHex32(v);
            else if (k === "profile") map.profile = unescapeDebug(v);
        }
    }
    return map;
}

/** Parse the standard wasm `name` function-name subsection. */
export function readFunctionNames(bytes) {
    const out = new Map();
    for (const sec of wasmSections(bytes)) {
        if (sec.customName !== "name") continue;
        const data = sec.payload;
        let off = 0;
        while (off < data.length) {
            const subId = data[off++];
            const [size, start] = readUleb(data, off);
            const end = start + size;
            if (subId === 1) {
                let [count, p] = readUleb(data, start);
                for (let i = 0; i < count; i++) {
                    const [idx, np] = readUleb(data, p);
                    const [len, ns] = readUleb(data, np);
                    if (ns + len > end) throw new Error("name section: truncated name");
                    out.set(idx, textDecoder.decode(data.slice(ns, ns + len)));
                    p = ns + len;
                }
            }
            off = end;
        }
    }
    return out;
}

/** Resolve a wasm function index/export against a debug module. */
export function resolveWasmFrame(bytes, indexOrName) {
    let key = indexOrName;
    if (typeof indexOrName === "number") {
        const names = readFunctionNames(bytes);
        const found = names.get(indexOrName);
        if (!found) {
            if (!readDebugMap(bytes)) {
                return `wasm function index ${indexOrName} (stripped module — no debug symbols)`;
            }
            return `wasm function index ${indexOrName} (no name-section entry)`;
        }
        key = found;
    }
    const map = readDebugMap(bytes);
    if (!map) return `wasm function '${key}' (stripped module — no debug symbols)`;
    const e = map.entries.find((en) => en.export === key || en.export_fast === key || en.name === key);
    if (!e) return `wasm function '${key}' (no rtcl.debug entry)`;
    const src = e.source || "<tcl>";
    const line = e.line ? `:${e.line}` : "";
    const site = map.sites.find((s) => s.entry === e.name && s.line === (e.line || 0));
    return `wasm function '${key}' -> ${e.kind} ${e.name} (${src}${line})` + (site ? ` — ${site.command}` : "");
}

// ── World runtime ──────────────────────────────────────────────────────────

let forkCounter = 0;

export class RtclWorld {
    constructor(handle, opts) {
        this.handle = handle;
        this.id = opts.id;
        this.debug = !!opts.debug;
        this.engineAbi = opts.engineAbi >>> 0;
        this._newHandle = opts.newHandle;
        this._packageBytes = opts.packageBytes;
        this._package = opts.package;
        this._rawExports = opts.rawExports || null;
        this._slots = new Map();
        this._output = "";
        this._listeners = [];
        this._stats = {
            commits: 0,
            reaped: 0,
            retiredPending: 0,
            moduleCalls: 0,
        };
        this.epoch = 0;
        if (typeof (handle.worldEpoch) === "function") {
            this.epoch = Number(handle.worldEpoch());
        }
        // Capture puts output for this world only (each handle has its own
        // JS callback bucket; native io builds route custom consoles too).
        if (typeof handle.set_output_handler === "function") {
            handle.set_output_handler((s) => {
                const text = String(s);
                this._output += text;
                for (const cb of this._listeners) {
                    try { cb(text); } catch { /* listener errors are host-side */ }
                }
            });
        }
    }

    /**
     * Create an isolated world.
     *
     * Options:
     *   newHandle      () => RtclHandle  (e.g. rtcl_new_handle_bare)
     *   packageBytes   Uint8Array of rtcl_stdlib.zip (or `packageUrl`)
     *   packageUrl     URL to fetch the package (when packageBytes omitted)
     *   debug          boolean — prefer debug wasm variant (default false)
     *   engineAbi      expected engine ABI (default RTCL_ABI_VERSION v2.0)
     *   id             world id (default auto)
     *   autoLoad       evaluate manifest init scripts (default true)
     */
    static async create(opts) {
        if (typeof opts.newHandle !== "function") {
            throw new Error("RtclWorld.create: newHandle factory is required (use rtcl_new_handle_bare)");
        }
        let packageBytes = opts.packageBytes;
        if (!packageBytes) {
            if (!opts.packageUrl) throw new Error("RtclWorld.create: packageBytes or packageUrl is required");
            const res = await fetch(opts.packageUrl);
            if (!res.ok) throw new Error(`fetch ${opts.packageUrl}: HTTP ${res.status}`);
            packageBytes = new Uint8Array(await res.arrayBuffer());
        }
        // Keep the original bytes object: parsePackage's WeakMap cache keys
        // on identity, so repeated World.create / fork calls are O(1).
        packageBytes = toU8(packageBytes);
        const pkg = parsePackage(packageBytes);
        const engineAbi = opts.engineAbi === undefined ? ENGINE_ABI_DEFAULT : opts.engineAbi >>> 0;
        if (pkg.manifest.engine_abi !== engineAbi) {
            throw new Error(
                `package '${pkg.manifest.name}' engine ABI 0x${pkg.manifest.engine_abi.toString(16)} ` +
                `does not match engine ABI 0x${engineAbi.toString(16)}`,
            );
        }
        const handle = opts.newHandle();
        if (
            !handle ||
            typeof handle.exec !== "function" ||
            typeof handle.registerRuntimeModule !== "function" ||
            typeof handle.loadRuntimeModule !== "function"
        ) {
            throw new Error("RtclWorld.create: newHandle did not return an RtclHandle");
        }
        const world = new RtclWorld(handle, {
            id: opts.id || `world-${forkCounter + 1}`,
            debug: opts.debug,
            engineAbi,
            newHandle: opts.newHandle,
            packageBytes,
            package: pkg,
            rawExports: opts.rawExports,
        });
        await world._installInitial(pkg, !!opts.debug, opts.autoLoad !== false);
        return world;
    }

    /** Create an independent world from a snapshot produced by `snapshot()`. */
    static async fromSnapshot(snapshot, createOpts) {
        if (!snapshot || typeof snapshot.state !== "string") {
            throw new Error("RtclWorld.fromSnapshot: invalid snapshot");
        }
        const world = await RtclWorld.create(createOpts);
        if (!createOpts.allowModuleMismatch && Array.isArray(snapshot.modules)) {
            const active = world.modules().find((m) => m.module_id === world._package.manifest.module_id);
            const want = snapshot.modules.find((m) => m.module_id === world._package.manifest.module_id);
            if (want && active && (want.contentHash !== active.contentHash || want.version !== active.version)) {
                throw new Error(
                    `snapshot module '${want.module_id}' (${want.version}/${want.contentHash}) does not match ` +
                    `package module (${active.version}/${active.contentHash})`,
                );
            }
        }
        world.restoreState(snapshot.state);
        return world;
    }

    _directImports() {
        const raw = this._rawExports;
        if (!raw || !(raw.__indirect_function_table instanceof WebAssembly.Table)) return null;
        const need = [
            "rtcl_dynmod_arg_count",
            "rtcl_dynmod_arg_len",
            "rtcl_dynmod_arg_byte",
            "rtcl_dynmod_out_byte",
            "rtcl_dynmod_slot_index",
        ];
        if (!need.every((n) => typeof raw[n] === "function")) return null;
        return {
            rtcl: {
                rtcl_arg_count: raw.rtcl_dynmod_arg_count,
                rtcl_arg_len: raw.rtcl_dynmod_arg_len,
                rtcl_arg_byte: raw.rtcl_dynmod_arg_byte,
                rtcl_out_byte: raw.rtcl_dynmod_out_byte,
            },
        };
    }

    async _instantiatePackage(pkg, debug) {
        const wasmBytes = pkg.wasmBytes(debug);
        let instance;
        try {
            const compiled = await compilePackageModule(pkg, !!debug);
            const directImports = this._directImports();
            // Direct-ABI modules import `rtcl` guest stream functions. When
            // raw exports are unavailable, instantiate with inert imports so
            // legacy envelope exports still work.
            const imports = directImports || {
                rtcl: {
                    rtcl_arg_count: () => 0,
                    rtcl_arg_len: () => 0,
                    rtcl_arg_byte: () => -1,
                    rtcl_out_byte: () => {},
                },
            };
            instance = new WebAssembly.Instance(compiled, imports);
        } catch (e) {
            throw new Error(
                `module '${pkg.manifest.module_id}': instantiate failed (zero-import wasm required): ${e && e.message || e}`,
            );
        }
        const ex = instance.exports;
        if (typeof ex.rtcl_module_abi !== "function") {
            throw new Error(`module '${pkg.manifest.module_id}': missing export 'rtcl_module_abi'`);
        }
        const abi = Number(ex.rtcl_module_abi()) | 0;
        if (abi !== pkg.manifest.module_abi) {
            throw new Error(
                `module '${pkg.manifest.module_id}': module ABI ${abi} != manifest ${pkg.manifest.module_abi}`,
            );
        }
        return {
            moduleId: pkg.manifest.module_id,
            version: pkg.manifest.version,
            kind: pkg.manifest.kind,
            abi,
            engineAbi: pkg.manifest.engine_abi,
            contentHash: pkg.contentHash,
            debugSymbols: pkg.manifest.wasm.find((w) => w.debug_symbols === !!debug)?.debug_symbols ?? false,
            debugFlavor: !!debug,
            manifest: pkg.manifest,
            instance,
            exports: ex,
            wasmBytes,
            activeCalls: 0,
            retired: false,
            epoch: 0,
            generation: 0,
            direct: !!this._directImports() && typeof ex.rtcl_mod_call === "function",
        };
    }

    _bumpEngineEpoch() {
        let e;
        if (typeof this.handle.worldBumpEpoch === "function") {
            e = Number(this.handle.worldBumpEpoch());
        } else {
            e = this.epoch + 1;
        }
        if (!Number.isFinite(e) || e <= this.epoch) e = this.epoch + 1;
        this.epoch = e;
        return e;
    }

    async _installInitial(pkg, debug, autoLoad) {
        const binding = await this._instantiatePackage(pkg, debug);
        const slot = {
            id: binding.moduleId,
            active: binding,
            staged: null,
            retired: [],
            generation: 1,
            epoch: 0,
            commands: new Map(),
            commandsLoaded: false,
            commandsDirect: false,
            wasmSlot: null,
            wasmTableIndex: -1,
            wasmTableOrig: null,
            initLoaded: !!autoLoad,
        };
        this._slots.set(slot.id, slot);
        this.epoch = this._bumpEngineEpoch();
        binding.epoch = this.epoch;
        binding.generation = 1;
        slot.epoch = this.epoch;
        this._stats.commits++;
        this._syncCommands(slot, pkg.manifest);
        if (autoLoad) {
            for (const path of pkg.manifest.init) {
                const fields = this._invokeRecords(slot.id, "read", [path]);
                const script = textDecoderFatal.decode(fields[0] || new Uint8Array());
                try {
                    this._evalInitScript(script);
                } catch (e) {
                    throw new Error(`world init script '${path}' failed: ${e && e.message || e}`);
                }
            }
        }
        this._markBaseline();
    }

    /// Evaluate a package init/prelude script inside the engine's boot
    /// snapshot window (compiled bytecode is shared process-wide; side
    /// effects still land in this world).  Falls back to `exec` on older
    /// engines lacking `evalPreludeScript`.
    _evalInitScript(script) {
        if (typeof this.handle.evalPreludeScript === "function") {
            return this.handle.evalPreludeScript(script);
        }
        return this.handle.exec(script);
    }

    /// Cache key for the boot-state baseline: engine ABI + the sorted active
    /// module content hashes.  Fresh worlds with the same package/init shape
    /// share the captured template (first world computes once per process).
    _baselineKey() {
        // Preserve slot insertion order (init scripts run in that order) and
        // distinguish autoLoad=false boots: a world that skipped init scripts
        // must never share the cached baseline of one that ran them.
        const mods = [...this._slots.values()]
            .filter((s) => s.active)
            .map((s) => `${s.id}=${s.active.contentHash}${s.initLoaded ? "" : "!noinit"}`);
        return `${this.engineAbi}|${mods.join(",")}`;
    }

    _markBaseline() {
        if (typeof this.handle.worldMarkBaselineCached === "function") {
            this.handle.worldMarkBaselineCached(this._baselineKey());
        } else if (typeof this.handle.worldMarkBaseline === "function") {
            this.handle.worldMarkBaseline();
        }
    }

    _bindDirectSlot(slot) {
        const binding = slot.active;
        const raw = this._rawExports;
        const canDirect =
            !!binding &&
            binding.direct &&
            !!this._directImports() &&
            typeof this.handle.allocWasmSlot === "function" &&
            typeof this.handle.registerWasmModule === "function";
        if (!canDirect) {
            if (slot.wasmSlot !== null && raw && raw.__indirect_function_table instanceof WebAssembly.Table) {
                try {
                    raw.__indirect_function_table.set(
                        slot.wasmTableIndex,
                        slot.wasmTableOrig ?? raw.__indirect_function_table.get(slot.wasmTableIndex),
                    );
                } catch {
                    /* best effort */
                }
                if (typeof this.handle.freeWasmSlot === "function") {
                    try { this.handle.freeWasmSlot(slot.wasmSlot); } catch { /* ignore */ }
                }
                slot.wasmSlot = null;
                slot.wasmTableIndex = -1;
                slot.wasmTableOrig = null;
            }
            return false;
        }
        if (slot.wasmSlot === null) {
            const n = Number(this.handle.allocWasmSlot());
            const idx = Number(raw.rtcl_dynmod_slot_index(n));
            if (!Number.isInteger(idx) || idx < 0 || idx >= raw.__indirect_function_table.length) {
                try { this.handle.freeWasmSlot(n); } catch { /* ignore */ }
                return false;
            }
            slot.wasmSlot = n;
            slot.wasmTableIndex = idx;
            slot.wasmTableOrig = raw.__indirect_function_table.get(idx);
        }
        raw.__indirect_function_table.set(slot.wasmTableIndex, binding.exports.rtcl_mod_call);
        return true;
    }

    _syncCommands(slot, manifest) {
        const direct = this._bindDirectSlot(slot);
        const wanted = new Map();
        for (const c of manifest.commands || []) wanted.set(c.name, c.op);
        const same =
            slot.commands.size === wanted.size &&
            [...wanted].every(([name, op]) => slot.commands.get(name)?.op === op) &&
            slot.commandsLoaded &&
            slot.commandsDirect === direct;
        if (same) return;

        // Unified extension mechanism: world modules register as host
        // runtime modules in the engine (same registry as Tcl-side modules).
        if (slot.commandsLoaded || slot.commands.size > 0) {
            try {
                this.handle.unregisterRuntimeModule(slot.id);
            } catch {
                /* already removed */
            }
            slot.commands.clear();
            slot.commandsLoaded = false;
        }

        if (direct && slot.wasmSlot !== null) {
            const ops = {};
            for (const [name, op] of wanted) ops[name] = fnv1a32(op);
            this.handle.registerWasmModule(slot.id, slot.wasmSlot, ops);
        } else {
            const exports = {};
            for (const [name, op] of wanted) {
                // Stable proxy: captures only (moduleId, op) and resolves
                // slot.active at call time, so hot replacement never renames
                // the Tcl command for unchanged manifest entries.
                exports[name] = (...args) => {
                    const fields = this._invokeRecords(slot.id, op, args.map((a) => String(a)));
                    return recordsToTcl(fields);
                };
            }
            this.handle.registerRuntimeModule(slot.id, exports);
        }
        try {
            this.handle.loadRuntimeModule(slot.id);
        } catch (e) {
            try {
                this.handle.unregisterRuntimeModule(slot.id);
            } catch {
                /* rollback best-effort */
            }
            throw e;
        }
        for (const [name, op] of wanted) slot.commands.set(name, { op });
        slot.commandsLoaded = true;
        slot.commandsDirect = direct;
    }

    _invokeRecords(moduleId, op, args) {
        const slot = this._slots.get(moduleId);
        if (!slot || !slot.active) throw new Error(`world: unknown module '${moduleId}'`);
        const binding = slot.active;
        binding.activeCalls++;
        this._stats.moduleCalls++;
        try {
            return callModuleOp(binding, op, args);
        } finally {
            binding.activeCalls--;
            if (binding.retired && binding.activeCalls === 0) {
                this._reapBinding(slot, binding);
            }
        }
    }

    _reapBinding(slot, binding) {
        const idx = slot.retired.indexOf(binding);
        if (idx >= 0) slot.retired.splice(idx, 1);
        binding.instance = null;
        binding.exports = null;
        binding.files = null;
        binding.wasmBytes = null;
        binding.manifest = null;
        this._stats.reaped++;
    }

    /** Evaluate a Tcl script in this world and return its result string. */
    eval(script) {
        return String(this.handle.exec(String(script)));
    }

    /** Captured stdout for this world only. */
    get output() {
        return this._output;
    }

    takeOutput() {
        const s = this._output;
        this._output = "";
        return s;
    }

    clearOutput() {
        this._output = "";
    }

    onOutput(cb) {
        if (typeof cb !== "function") throw new TypeError("onOutput expects a function");
        this._listeners.push(cb);
        return () => {
            const i = this._listeners.indexOf(cb);
            if (i >= 0) this._listeners.splice(i, 1);
        };
    }

    // ── Module metadata / epochs / hot replacement ────────────────────────

    modules() {
        return [...this._slots.values()]
            .filter((s) => s.active)
            .map((s) => ({
                module_id: s.active.moduleId,
                version: s.active.version,
                kind: s.active.kind,
                epoch: s.active.epoch,
                contentHash: s.active.contentHash,
                moduleAbi: s.active.abi,
                engineAbi: s.active.engineAbi,
                debug_symbols: s.active.debugSymbols,
                generation: s.generation,
                active_calls: s.active.activeCalls,
                retired_count: s.retired.length,
                has_staged: !!s.staged,
            }));
    }

    moduleEpoch(moduleId) {
        const slot = this._slots.get(moduleId);
        return slot && slot.active ? slot.active.epoch : null;
    }

    stats() {
        return {
            ...this._stats,
            retiredPending: [...this._slots.values()].reduce((n, s) => n + s.retired.length, 0),
            activeCalls: [...this._slots.values()].reduce((n, s) => n + s.active.activeCalls, 0),
        };
    }

    /**
     * Stage a replacement package (instantiate + validate under the next
     * epoch), returning a commit function. Most callers use
     * `replaceModule`, which stages and commits atomically.
     */
    async stageModule(moduleId, opts = {}) {
        const slot = this._slots.get(moduleId);
        if (!slot || !slot.active) throw new Error(`world: unknown module '${moduleId}'`);
        let pkgBytes = opts.packageBytes;
        if (!pkgBytes) {
            if (!opts.packageUrl) throw new Error("stageModule: packageBytes or packageUrl is required");
            const res = await fetch(opts.packageUrl);
            if (!res.ok) throw new Error(`fetch ${opts.packageUrl}: HTTP ${res.status}`);
            pkgBytes = new Uint8Array(await res.arrayBuffer());
        }
        pkgBytes = toU8(pkgBytes);
        const pkg = parsePackage(pkgBytes);
        if (pkg.manifest.module_id !== moduleId) {
            throw new Error(
                `stageModule: package module_id '${pkg.manifest.module_id}' does not match '${moduleId}'`,
            );
        }
        const cur = slot.active;
        if (pkg.manifest.kind !== cur.kind) {
            throw new Error(`stageModule: module kind change '${cur.kind}' -> '${pkg.manifest.kind}' is not hot-swappable`);
        }
        if (pkg.manifest.module_abi !== cur.abi) {
            throw new Error(`stageModule: module ABI change ${cur.abi} -> ${pkg.manifest.module_abi} is not hot-swappable`);
        }
        if (pkg.manifest.engine_abi !== this.engineAbi) {
            throw new Error(`stageModule: engine ABI 0x${pkg.manifest.engine_abi.toString(16)} mismatch`);
        }
        const debug = opts.debug === undefined ? this.debug : !!opts.debug;
        const binding = await this._instantiatePackage(pkg, debug);
        slot.staged = { binding, pkg, pkgBytes, debug };
        return {
            moduleId,
            epoch: this.epoch + 1,
            version: binding.version,
            contentHash: binding.contentHash,
        };
    }

    /** Drop a staged package without touching the active version. */
    rollbackModule(moduleId) {
        const slot = this._slots.get(moduleId);
        if (!slot || !slot.staged) return false;
        slot.staged = null;
        return true;
    }

    /**
     * Commit the staged module atomically: swap active, bump engine epoch,
     * sync commands, run the new package's init scripts, then call optional
     * `migrate({world, moduleId, from, to, epoch})`.
     *
     * Returns `{moduleId, epoch, previousEpoch, generation, version, hash,
     * retiredPending}`.
     */
    async commitModule(moduleId, opts = {}) {
        const slot = this._slots.get(moduleId);
        if (!slot || !slot.staged) throw new Error(`world: module '${moduleId}' has nothing staged`);
        const { binding, pkg, pkgBytes, debug } = slot.staged;
        slot.staged = null;
        const old = slot.active;
        const previousEpoch = old.epoch;
        old.retired = true;
        binding.epoch = this.epoch + 1; // staged proposal
        slot.active = binding;
        this.epoch = this._bumpEngineEpoch();
        slot.generation++;
        binding.epoch = this.epoch;
        binding.generation = slot.generation;
        slot.epoch = this.epoch;
        this._stats.commits++;
        let retiredPending = false;
        if (old.activeCalls > 0) {
            retiredPending = true;
            slot.retired.push(old);
        } else {
            old.instance = null;
            old.exports = null;
            old.files = null;
            old.wasmBytes = null;
            old.manifest = null;
            this._stats.reaped++;
        }
        this._syncCommands(slot, pkg.manifest);
        if (opts.reloadInit !== false) {
            for (const path of pkg.manifest.init) {
                const fields = this._invokeRecords(moduleId, "read", [path]);
                const script = textDecoderFatal.decode(fields[0] || new Uint8Array());
                this._evalInitScript(script);
            }
        }
        if (typeof opts.migrate === "function") {
            await opts.migrate({
                world: this,
                moduleId,
                epoch: this.epoch,
                from: { version: old.version, epoch: previousEpoch, contentHash: old.contentHash },
                to: { version: binding.version, epoch: binding.epoch, contentHash: binding.contentHash },
            });
        }
        // Remember latest package for subsequent forks/snapshots of the id.
        if (moduleId === this._package.manifest.module_id) {
            this._package = pkg;
            this._packageBytes = pkgBytes;
        }
        void debug;
        return {
            moduleId,
            epoch: this.epoch,
            previousEpoch,
            generation: slot.generation,
            version: binding.version,
            contentHash: binding.contentHash,
            retiredPending,
        };
    }

    /** Stage + commit a replacement package in one call. */
    async replaceModule(moduleId, opts = {}) {
        await this.stageModule(moduleId, opts);
        return this.commitModule(moduleId, opts);
    }

    /**
     * Install an additional module package (id must not already exist).
     * Registers its manifest commands under stable proxies, bumps the engine
     * epoch, runs init scripts and (by default) refreshes the snapshot
     * baseline to include the module's command wrappers.
     */
    async installModule(packageBytesRaw, opts = {}) {
        const pkgBytes = toU8(packageBytesRaw);
        const pkg = parsePackage(pkgBytes);
        const id = pkg.manifest.module_id;
        if (this._slots.has(id)) {
            throw new Error(`world: module '${id}' already installed; use replaceModule`);
        }
        if (pkg.manifest.engine_abi !== this.engineAbi) {
            throw new Error(
                `installModule: engine ABI 0x${pkg.manifest.engine_abi.toString(16)} mismatch`,
            );
        }
        const debug = opts.debug === undefined ? this.debug : !!opts.debug;
        const binding = await this._instantiatePackage(pkg, debug);
        const slot = {
            id,
            active: binding,
            staged: null,
            retired: [],
            generation: 1,
            epoch: 0,
            commands: new Map(),
            commandsLoaded: false,
            commandsDirect: false,
            wasmSlot: null,
            wasmTableIndex: -1,
            wasmTableOrig: null,
            initLoaded: opts.autoLoad !== false,
        };
        this._slots.set(id, slot);
        this.epoch = this._bumpEngineEpoch();
        binding.epoch = this.epoch;
        binding.generation = 1;
        slot.epoch = this.epoch;
        this._stats.commits++;
        this._syncCommands(slot, pkg.manifest);
        if (opts.autoLoad !== false) {
            for (const path of pkg.manifest.init) {
                const fields = this._invokeRecords(id, "read", [path]);
                const script = textDecoderFatal.decode(fields[0] || new Uint8Array());
                this._evalInitScript(script);
            }
        }
        if (opts.rebaseline !== false) {
            this._markBaseline();
        }
        return this.modules().find((m) => m.module_id === id);
    }

    // ── Portable world state ──────────────────────────────────────────────

    snapshot() {
        let state = "";
        if (typeof this.handle.worldSnapshot === "function") {
            state = String(this.handle.worldSnapshot());
        }
        return {
            format: "rtcl-world-snapshot v1",
            worldId: this.id,
            epoch: this.epoch,
            engineEpoch: typeof this.handle.worldEpoch === "function" ? Number(this.handle.worldEpoch()) : this.epoch,
            modules: this.modules(),
            state,
        };
    }

    restoreState(state) {
        if (typeof this.handle.worldRestore !== "function") {
            throw new Error("world: engine build lacks worldRestore");
        }
        this.handle.worldRestore(String(state || ""));
    }

    /** Fork this world into a new independent world with copied Tcl state. */
    async fork(overrides = {}) {
        const snap = this.snapshot();
        const child = await RtclWorld.create({
            newHandle: this._newHandle,
            packageBytes: this._packageBytes,
            debug: this.debug,
            engineAbi: this.engineAbi,
            id: overrides.id || `${this.id}#fork${++forkCounter}`,
            autoLoad: true,
            rawExports: this._rawExports,
        });
        child.restoreState(snap.state);
        return child;
    }

    // ── Debug symbols ─────────────────────────────────────────────────────

    /** Parsed `rtcl.debug` map of the active module wasm, or null if stripped. */
    debugMap(moduleId) {
        const slot = this._slots.get(moduleId);
        if (!slot || !slot.active) throw new Error(`world: unknown module '${moduleId}'`);
        const b = slot.active;
        if (!b.wasmBytes) return null;
        return readDebugMap(b.wasmBytes);
    }

    /** Resolve a wasm function index/name in the active module to Tcl source info. */
    resolveWasmFrame(moduleId, indexOrName) {
        const slot = this._slots.get(moduleId);
        if (!slot || !slot.active) throw new Error(`world: unknown module '${moduleId}'`);
        const b = slot.active;
        if (!b.wasmBytes) return null;
        return resolveWasmFrame(b.wasmBytes, indexOrName);
    }

    functionNames(moduleId) {
        const slot = this._slots.get(moduleId);
        if (!slot || !slot.active) throw new Error(`world: unknown module '${moduleId}'`);
        const b = slot.active;
        return b.wasmBytes ? readFunctionNames(b.wasmBytes) : new Map();
    }
}
