// pack.mjs — deterministic stored-zip package writer for the optional
// compiler module (same `rtcl-package v1` format as rtcl-world packages).
// Usage: node pack.mjs <in.wasm> <out.zip>
import { readFileSync, writeFileSync } from "node:fs";

const [, , inPath, outPath] = process.argv;
if (!inPath || !outPath) {
    console.error("usage: node pack.mjs <in.wasm> <out.zip>");
    process.exit(2);
}
const wasm = new Uint8Array(readFileSync(inPath));
if (wasm.length < 8 || wasm[0] !== 0 || wasm[1] !== 0x61 || wasm[2] !== 0x73 || wasm[3] !== 0x6d) {
    throw new Error("pack: input is not a wasm module");
}

function crc32(bytes) {
    const t = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
        let c = n;
        for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
        t[n] = c >>> 0;
    }
    let crc = 0xffffffff;
    for (let i = 0; i < bytes.length; i++) crc = t[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
    return (crc ^ 0xffffffff) >>> 0;
}

function fnv1a64Hex(bytes) {
    let h = 0xcbf29ce484222325n;
    const mask = 0xffffffffffffffffn;
    for (let i = 0; i < bytes.length; i++) {
        h ^= BigInt(bytes[i]);
        h = (h * 0x100000001b3n) & mask;
    }
    return h.toString(16).padStart(16, "0");
}

function u16(v) { return [v & 0xff, (v >>> 8) & 0xff]; }
function u32(v) { return [v & 0xff, (v >>> 8) & 0xff, (v >>> 16) & 0xff, (v >>> 24) & 0xff]; }
function concat(parts) {
    let len = 0;
    for (const p of parts) len += p.length;
    const out = new Uint8Array(len);
    let pos = 0;
    for (const p of parts) { out.set(p, pos); pos += p.length; }
    return out;
}
function writeStoredZip(entries) {
    const enc = new TextEncoder();
    const chunks = [];
    const central = [];
    let offset = 0;
    for (const [name, data] of entries) {
        const nameBytes = enc.encode(name);
        const crc = crc32(data);
        const localOffset = offset;
        const local = new Uint8Array([
            ...u32(0x04034b50), ...u16(20), ...u16(0x0800), ...u16(0), ...u16(0), ...u16(0),
            ...u32(crc), ...u32(data.length), ...u32(data.length),
            ...u16(nameBytes.length), ...u16(0),
        ]);
        chunks.push(local, nameBytes, data);
        offset += local.length + nameBytes.length + data.length;
        const cd = new Uint8Array([
            ...u32(0x02014b50), ...u16(20), ...u16(20), ...u16(0x0800), ...u16(0),
            ...u16(0), ...u16(0), ...u32(crc), ...u32(data.length), ...u32(data.length),
            ...u16(nameBytes.length), ...u16(0), ...u16(0), ...u16(0), ...u16(0),
            ...u32(0), ...u32(localOffset),
        ]);
        central.push(cd, nameBytes);
    }
    const cdBytes = concat(central);
    const eocd = new Uint8Array([
        ...u32(0x06054b50), ...u16(0), ...u16(0), ...u16(entries.length), ...u16(entries.length),
        ...u32(cdBytes.length), ...u32(offset), ...u16(0),
    ]);
    return concat([...chunks, cdBytes, eocd]);
}

const manifest = [
    "rtcl-package v1",
    "name=compiler",
    "version=1.0.0",
    "kind=module",
    "engine_abi=0x00020000",
    "module_id=compiler",
    "module_abi=1",
    `wasm flavor=release path=compiler.wasm size=${wasm.length} crc32=0x${crc32(wasm).toString(16).padStart(8, "0")} fnv=${fnv1a64Hex(wasm)} debug_symbols=0`,
    "command name=compiler::version op=version",
    "command name=compiler::compile op=compile-b64",
    "command name=towasm::version op=version",
    "command name=towasm::compile op=compile-b64",
    "meta generator rtcl-compiler-module",
    "meta api compile,compile-b64",
    "",
].join("\n");

const zip = writeStoredZip([
    ["rtcl.package", new TextEncoder().encode(manifest)],
    ["compiler.wasm", wasm],
]);
writeFileSync(outPath, zip);
console.log(`rtcl compiler package: ${outPath} (${zip.length} bytes, module_id=compiler, wasm=${wasm.length} bytes)`);
