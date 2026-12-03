// patch-table-export.mjs — restore `__indirect_function_table` export on
// wasm-bindgen output.
//
// wasm-bindgen rewrites the module and drops the `--export-table` linker
// export, which strips the only way for a JS host to patch pre-allocated
// stub slots (the unkernel-style Wasm-in-Wasm JIT, CAP_DIRECT_TABLE path).
// This tool re-adds a table export entry to the Export section (id 7):
//   entry = name(len-prefixed) + kind(0x01 = table) + table_index(LEB)
// and recomputes the section size LEB. All other sections are copied
// verbatim, so the transform is byte-exact for everything else.
//
// Usage: node patch-table-export.mjs <in.wasm> <out.wasm>
// Exit 0 = patched or already exported; nonzero = no table found / bad input.

import { readFileSync, writeFileSync } from "node:fs";

const [, , inPath, outPath] = process.argv;
if (!inPath || !outPath) {
    console.error("usage: node patch-table-export.mjs <in.wasm> <out.wasm>");
    process.exit(2);
}

const buf = readFileSync(inPath);
if (buf.length < 8 || buf[0] !== 0x00 || buf[1] !== 0x61 || buf[2] !== 0x73 || buf[3] !== 0x6d) {
    console.error("not a wasm module (bad magic)");
    process.exit(3);
}

/** Decode an unsigned LEB128 at `off`; returns [value, nextOffset]. */
function uleb(b, off) {
    let result = 0;
    let shift = 0;
    let pos = off;
    for (;;) {
        const byte = b[pos++];
        result |= (byte & 0x7f) << shift;
        if ((byte & 0x80) === 0) break;
        shift += 7;
    }
    return [result >>> 0, pos];
}

/** Encode `v` as unsigned LEB128. */
function ulebEnc(v) {
    const out = [];
    let x = v;
    do {
        let byte = x & 0x7f;
        x >>>= 7;
        if (x !== 0) byte |= 0x80;
        out.push(byte);
    } while (x !== 0);
    return Uint8Array.from(out);
}

const EXPORT_SECTION = 7;
const TABLE_SECTION = 4;
const EXPORT_KIND_TABLE = 0x01;
const EXPORT_NAME = "__indirect_function_table";

// Parse top-level sections.
const sections = []; // {id, payload: Uint8Array}
let off = 8;
while (off < buf.length) {
    const id = buf[off];
    const [size, next] = uleb(buf, off + 1);
    sections.push({ id, payload: buf.subarray(next, next + size) });
    off = next + size;
}

// Scan all table sections: the exported index must account for tables in
// earlier table sections too (wasm-bindgen output has one section/one table
// in practice, but be exact).
let tableIdx = -1;
let tableCount = 0;
for (const sec of sections) {
    if (sec.id !== TABLE_SECTION) continue;
    const [count] = uleb(sec.payload, 0);
    if (tableIdx === -1 && count > 0) tableIdx = tableCount;
    tableCount += count;
}
if (tableIdx === -1) {
    console.error("no table in module; cannot add export");
    process.exit(4);
}

// Check the Export section for an existing export of that table.
let exportSec = sections.find((s) => s.id === EXPORT_SECTION);
let alreadyExported = false;
if (exportSec) {
    const p = exportSec.payload;
    const [count, first] = uleb(p, 0);
    let pos = first;
    for (let i = 0; i < count; i++) {
        const [nameLen, p1] = uleb(p, pos);
        const name = p.subarray(p1, p1 + nameLen).toString("latin1");
        const kind = p[p1 + nameLen];
        const [idx, p2] = uleb(p, p1 + nameLen + 1);
        pos = p2;
        if (name === EXPORT_NAME && kind === EXPORT_KIND_TABLE && idx === tableIdx) {
            alreadyExported = true;
            break;
        }
    }
}

if (alreadyExported) {
    writeFileSync(outPath, buf);
    console.log("table export already present; copied verbatim");
    process.exit(0);
}

// Build the new export entry.
const nameBytes = Uint8Array.from(EXPORT_NAME, (c) => c.charCodeAt(0) & 0x7f);
const entry = Uint8Array.from([
    ...ulebEnc(nameBytes.length),
    ...nameBytes,
    EXPORT_KIND_TABLE,
    ...ulebEnc(tableIdx),
]);

// Rebuild the export section payload (count+1, old entries, new entry) —
// or synthesize the section if wasm-bindgen dropped it entirely.
if (exportSec) {
    const old = exportSec.payload;
    const [count, first] = uleb(old, 0);
    const newCount = ulebEnc(count + 1);
    const body = old.subarray(first);
    const payload = new Uint8Array(newCount.length + body.length + entry.length);
    payload.set(newCount, 0);
    payload.set(body, newCount.length);
    payload.set(entry, newCount.length + body.length);
    exportSec.payload = payload;
} else {
    const newCount = ulebEnc(1);
    const payload = new Uint8Array(newCount.length + entry.length);
    payload.set(newCount, 0);
    payload.set(entry, newCount.length);
    exportSec = { id: EXPORT_SECTION, payload };
    // Keep section order legal: Export(7) must come after Table(4) and
    // before Code(10). Insert it before the first section with id > 7.
    const at = sections.findIndex((s) => s.id > EXPORT_SECTION);
    if (at === -1) sections.push(exportSec);
    else sections.splice(at, 0, exportSec);
}

// Reassemble: magic+version, then each section (id + size LEB + payload).
const parts = [buf.subarray(0, 8)];
for (const sec of sections) {
    parts.push(Uint8Array.from([sec.id]));
    parts.push(ulebEnc(sec.payload.length));
    parts.push(sec.payload);
}
const total = parts.reduce((n, p) => n + p.length, 0);
const out = new Uint8Array(total);
let o = 0;
for (const p of parts) {
    out.set(p, o);
    o += p.length;
}
writeFileSync(outPath, out);
console.log(`patched: ${EXPORT_NAME} -> table ${tableIdx} (${buf.length} -> ${out.length} bytes)`);
