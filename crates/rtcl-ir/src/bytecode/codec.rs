//! ByteCodeUnit encoding v1 (BYTECODE-SPEC-2026-12 sections 3.2-3.4).
//! One versioned exchange format for caches, AOT, JIT, assemble/disassemble
//! and debugger snapshots.  Little-endian layout:
//!   magic "RTBC" | version u16 u16 | flags u16 | kind u8 | reserved u8 |
//!   epoch u64 | params_aligned u32 | source_len u32 | source_fnv64 u64 |
//!   counts u32 x8 (ops, consts, locals, sites, foreach, cl_locs,
//!                  const_cls groups, byte_consts) |
//!   source bytes | constants | byte_const indices | locals |
//!   foreach infos | cl_locs offsets | const_cls groups |
//!   sites | instructions | line_map

use super::{
    next_serial, ByteCode, CmdSite, ForeachInfo, FxMap, SrcSpan, UnitKind, VarTarget,
};
use crate::opspec::{compose, decompose, Opnd, OPS};
use std::cell::Cell;
use std::rc::Rc;

const MAGIC: [u8; 4] = *b"RTBC";
const VERSION_MAJOR: u16 = 1;
const VERSION_MINOR: u16 = 0;
const FL_LOCALS_MODE: u16 = 1 << 0;
const FL_TOPLEVEL_SLOTS: u16 = 1 << 1;
const FL_LEXICAL_CTX: u16 = 1 << 2;
const FL_HAS_PARAMS_ALIGNED: u16 = 1 << 3;
const FL_HAS_CL_LOCS: u16 = 1 << 4;
const FL_HAS_BYTE_CONSTS: u16 = 1 << 5;
/// Source bytes omitted from the unit; decoder must supply them by digest
/// (AOT payloads reuse the already-embedded script text, BYTECODE-SPEC §3.4.1).
const FL_SOURCE_EXTERNAL: u16 = 1 << 6;
const FL_ALL: u16 = FL_LOCALS_MODE
    | FL_TOPLEVEL_SLOTS
    | FL_LEXICAL_CTX
    | FL_HAS_PARAMS_ALIGNED
    | FL_HAS_CL_LOCS
    | FL_HAS_BYTE_CONSTS
    | FL_SOURCE_EXTERNAL;

fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.bytes(s.as_bytes());
    }
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.b.len().saturating_sub(self.p) {
            return Err(format!("truncated at offset {} (need {}, have {})", self.p, n, self.b.len().saturating_sub(self.p)));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, String> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| format!("invalid UTF-8 string at offset {}", self.p - n))
    }
}

/// Validate a ByteCodeUnit against spec invariants (sections 3.3-3.4).
pub fn validate_unit(bc: &ByteCode) -> Result<(), String> {
    if bc.fallback {
        return Err("unit has fallback=true (forbidden: compile must not fall back)".to_string());
    }
    if bc.index_overflow {
        return Err("unit has index_overflow=true (operand cannot fit encoding)".to_string());
    }
    let n_ops = bc.ops().len();
    if bc.line_map.len() != n_ops {
        return Err(format!(
            "line_map length {} != instruction_count {}",
            bc.line_map.len(),
            n_ops
        ));
    }
    if let Some(pa) = bc.params_aligned {
        if pa > bc.locals.len() {
            return Err(format!(
                "params_aligned {} exceeds local_count {}",
                pa,
                bc.locals.len()
            ));
        }
    }
    let source_len = bc.source.len();
    let mut total_lines: usize = 1 + bc.source.bytes().filter(|&b| b == b'\n').count();
    if let Some(cl) = &bc.cl_locs {
        total_lines += cl.len();
        let mut prev: u32 = 0;
        let mut first = true;
        for &off in cl.iter() {
            if off as usize >= source_len {
                return Err(format!("cl_locs offset {} >= source_len {}", off, source_len));
            }
            if !first && off < prev {
                return Err("cl_locs offsets not sorted".to_string());
            }
            prev = off;
            first = false;
        }
    }
    if !bc.byte_consts.is_empty() {
        let mut prev: i64 = -1;
        for &idx in &bc.byte_consts {
            if idx >= bc.constants.len() as u32 {
                return Err(format!(
                    "byte_consts index {} >= constant_count {}",
                    idx,
                    bc.constants.len()
                ));
            }
            if idx as i64 <= prev {
                return Err("byte_consts not strictly ascending".to_string());
            }
            prev = idx as i64;
        }
    }
    for (ci, offs) in &bc.const_cls {
        if *ci >= bc.constants.len() as u32 {
            return Err(format!(
                "const_cls constant index {} >= constant_count {}",
                ci,
                bc.constants.len()
            ));
        }
        let clen = bc.constants[*ci as usize].len();
        let mut prev: u32 = 0;
        let mut first = true;
        for &off in offs.iter() {
            if off as usize >= clen {
                return Err(format!(
                    "const_cls offset {} >= constant length {} (const {})",
                    off, clen, ci
                ));
            }
            if !first && off < prev {
                return Err("const_cls offsets not sorted".to_string());
            }
            prev = off;
            first = false;
        }
    }
    for (fi, info) in bc.foreach_infos.iter().enumerate() {
        for (gi, grp) in info.groups.iter().enumerate() {
            for t in grp.iter() {
                if let Some(slot) = t.slot {
                    if slot as usize >= bc.locals.len() {
                        return Err(format!(
                            "foreach[{}].group[{}] slot {} >= local_count {}",
                            fi,
                            gi,
                            slot,
                            bc.locals.len()
                        ));
                    }
                }
                if t.name_idx as usize >= bc.constants.len() {
                    return Err(format!(
                        "foreach[{}].group[{}] name_idx {} >= constant_count {}",
                        fi,
                        gi,
                        t.name_idx,
                        bc.constants.len()
                    ));
                }
            }
        }
    }
    for (si, site) in bc.sites.iter().enumerate() {
        if site.text.start > site.text.end || site.text.end as usize > source_len {
            return Err(format!(
                "site[{}] text span {}..{} out of source_len {}",
                si, site.text.start, site.text.end, source_len
            ));
        }
        if site.line == 0 {
            return Err(format!("site[{}] line must be >= 1", si));
        }
        let mut prev_start: u32 = 0;
        let mut first = true;
        for ws in site.word_srcs.iter() {
            if ws.start > ws.end || ws.end as usize > source_len {
                return Err(format!(
                    "site[{}] word span {}..{} out of source_len {}",
                    si, ws.start, ws.end, source_len
                ));
            }
            if !first && ws.start < prev_start {
                return Err(format!("site[{}] word spans not monotonic", si));
            }
            prev_start = ws.start;
            first = false;
        }
    }
    for (i, &l) in bc.line_map.iter().enumerate() {
        if l == 0 || l as usize > total_lines {
            return Err(format!(
                "line_map[{}] = {} outside 1..={} (source lines)",
                i, l, total_lines
            ));
        }
    }
    if n_ops > 0 && bc.sites.is_empty() {
        return Err("unit has instructions but empty sites table".to_string());
    }
    for (i, op) in bc.ops().iter().enumerate() {
        let (idx, fields) = decompose(op);
        let (oi, args) = match OPS.get(idx as usize) {
            Some(spec) => (idx, spec.args),
            None => return Err(format!("op#{} has invalid opcode id {}", i, idx)),
        };
        let _ = oi;
        for (k, arg) in args.iter().enumerate() {
            let v = fields[k];
            match arg.kind {
                Opnd::Const16 | Opnd::Const32 => {
                    if v >= bc.constants.len() as u64 {
                        return Err(format!(
                            "op#{} const operand {} >= constant_count {}",
                            i, v, bc.constants.len()
                        ));
                    }
                }
                Opnd::Slot16 | Opnd::Slot32 => {
                    if v >= bc.locals.len() as u64 {
                        return Err(format!(
                            "op#{} slot operand {} >= local_count {}",
                            i, v, bc.locals.len()
                        ));
                    }
                }
                Opnd::Site32 => {
                    if v >= bc.sites.len() as u64 {
                        return Err(format!(
                            "op#{} site operand {} >= site_count {}",
                            i, v, bc.sites.len()
                        ));
                    }
                }
                Opnd::Info32 => {
                    if v >= bc.foreach_infos.len() as u64 {
                        return Err(format!(
                            "op#{} foreach info operand {} >= foreach_count {}",
                            i, v, bc.foreach_infos.len()
                        ));
                    }
                }
                Opnd::Target32 => {
                    if v > n_ops as u64 {
                        return Err(format!(
                            "op#{} target operand {} > instruction_count {}",
                            i, v, n_ops
                        ));
                    }
                }
                Opnd::Cc8 => {
                    if v > 5 {
                        return Err(format!("op#{} cc operand {} > 5", i, v));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn write_field(w: &mut W, kind: Opnd, v: u64) -> Result<(), String> {
    match kind {
        Opnd::Const16 | Opnd::Slot16 | Opnd::Count16 | Opnd::Level16 => {
            if v > u16::MAX as u64 {
                return Err(format!("16-bit operand out of range: {}", v));
            }
            w.u16(v as u16);
        }
        Opnd::Cc8 => {
            if v > u8::MAX as u64 {
                return Err(format!("8-bit operand out of range: {}", v));
            }
            w.u8(v as u8);
        }
        Opnd::Const32
        | Opnd::Slot32
        | Opnd::Imm32
        | Opnd::Target32
        | Opnd::Site32
        | Opnd::Info32
        | Opnd::Count32
        | Opnd::Code32
        | Opnd::Note32 => {
            let lo = v as u32;
            let fits = v == lo as u64 || v == (lo as i32 as i64 as u64);
            if !fits {
                return Err(format!("32-bit operand out of range: {}", v));
            }
            w.u32(lo);
        }
        Opnd::Imm64 | Opnd::F64 => w.u64(v),
    }
    Ok(())
}

fn read_field(r: &mut R<'_>, kind: Opnd) -> Result<u64, String> {
    Ok(match kind {
        Opnd::Const16 | Opnd::Slot16 | Opnd::Count16 | Opnd::Level16 => r.u16()? as u64,
        Opnd::Cc8 => r.u8()? as u64,
        Opnd::Const32
        | Opnd::Slot32
        | Opnd::Imm32
        | Opnd::Target32
        | Opnd::Site32
        | Opnd::Info32
        | Opnd::Count32
        | Opnd::Code32
        | Opnd::Note32 => r.u32()? as u64,
        Opnd::Imm64 | Opnd::F64 => r.u64()?,
    })
}

/// Encode a ByteCodeUnit to the canonical v1 byte stream.
pub fn encode_unit(bc: &ByteCode) -> Result<Vec<u8>, String> {
    encode_unit_inner(bc, false)
}

/// Encode a unit with the source text externally referenced (header keeps
/// source_len + FNV-1a 64; source bytes are omitted).  The decoder must use
/// [`decode_unit_with_source`] with matching text (AOT size reduction).
pub fn encode_unit_external_source(bc: &ByteCode) -> Result<Vec<u8>, String> {
    encode_unit_inner(bc, true)
}

fn encode_unit_inner(bc: &ByteCode, external_source: bool) -> Result<Vec<u8>, String> {
    validate_unit(bc)?;
    let mut flags: u16 = 0;
    if bc.locals_mode {
        flags |= FL_LOCALS_MODE;
    }
    if bc.toplevel_slots {
        flags |= FL_TOPLEVEL_SLOTS;
    }
    if bc.lexical_ctx {
        flags |= FL_LEXICAL_CTX;
    }
    if bc.params_aligned.is_some() {
        flags |= FL_HAS_PARAMS_ALIGNED;
    }
    if bc.cl_locs.is_some() {
        flags |= FL_HAS_CL_LOCS;
    }
    if !bc.byte_consts.is_empty() {
        flags |= FL_HAS_BYTE_CONSTS;
    }
    if external_source {
        flags |= FL_SOURCE_EXTERNAL;
    }
    let mut w = W(Vec::new());
    w.bytes(&MAGIC);
    w.u16(VERSION_MAJOR);
    w.u16(VERSION_MINOR);
    w.u16(flags);
    w.u8(bc.kind.as_u8());
    w.u8(0);
    w.u64(bc.epoch);
    w.u32(bc.params_aligned.map_or(u32::MAX, |n| n as u32));
    w.u32(bc.source.len() as u32);
    w.u64(fnv1a64(bc.source.as_bytes()));
    w.u32(bc.ops().len() as u32);
    w.u32(bc.constants.len() as u32);
    w.u32(bc.locals.len() as u32);
    w.u32(bc.sites.len() as u32);
    w.u32(bc.foreach_infos.len() as u32);
    w.u32(bc.cl_locs.as_ref().map_or(0, |c| c.len()) as u32);
    w.u32(bc.const_cls.len() as u32);
    w.u32(bc.byte_consts.len() as u32);
    if !external_source {
        w.bytes(bc.source.as_bytes());
    }
    for c in &bc.constants {
        w.string(c);
    }
    for &i in &bc.byte_consts {
        w.u32(i);
    }
    for l in &bc.locals {
        w.string(l);
    }
    for f in &bc.foreach_infos {
        w.u32(f.groups.len() as u32);
        for g in &f.groups {
            w.u32(g.len() as u32);
            for t in g {
                w.u32(t.slot.unwrap_or(u32::MAX));
                w.u32(t.name_idx);
            }
        }
        w.u8(f.lmap as u8);
        w.u8(f.framed as u8);
    }
    if let Some(cl) = &bc.cl_locs {
        for &v in cl.iter() {
            w.u32(v);
        }
    }
    for (ci, offs) in &bc.const_cls {
        w.u32(*ci);
        w.u32(offs.len() as u32);
        for &v in offs.iter() {
            w.u32(v);
        }
    }
    for s in &bc.sites {
        w.u32(s.text.start);
        w.u32(s.text.end);
        w.u32(s.line);
        w.u32(s.line_rel);
        w.u32(s.line_delta);
        w.u32(s.word_srcs.len() as u32);
        for ws in s.word_srcs.iter() {
            w.u32(ws.start);
            w.u32(ws.end);
        }
        w.u8(s.count_cmd as u8);
    }
    for op in bc.ops() {
        let (idx, fields) = decompose(op);
        w.u16(idx);
        let args = OPS
            .get(idx as usize)
            .ok_or_else(|| format!("invalid opcode id {}", idx))?
            .args;
        for (k, arg) in args.iter().enumerate() {
            write_field(&mut w, arg.kind, fields[k])?;
        }
    }
    for &l in &bc.line_map {
        w.u32(l);
    }
    Ok(w.0)
}

/// Decode a v1 byte stream, validate it and rebuild a ByteCodeUnit.
pub fn decode_unit(bytes: &[u8]) -> Result<ByteCode, String> {
    decode_unit_inner(bytes, None)
}

/// Decode a unit whose source bytes were externalized at encode time
/// (`encode_unit_external_source`): supplied text must match source_len + FNV.
pub fn decode_unit_with_source(bytes: &[u8], source: &str) -> Result<ByteCode, String> {
    decode_unit_inner(bytes, Some(source))
}

fn decode_unit_inner(bytes: &[u8], external_source: Option<&str>) -> Result<ByteCode, String> {
    let mut r = R { b: bytes, p: 0 };
    let magic = r.take(4)?;
    if magic != MAGIC {
        return Err("bad magic (expected RTBC)".to_string());
    }
    let major = r.u16()?;
    let minor = r.u16()?;
    if major != VERSION_MAJOR {
        return Err(format!("unsupported bytecode format major {}", major));
    }
    if minor > VERSION_MINOR {
        return Err(format!("unsupported bytecode format minor {}", minor));
    }
    let flags = r.u16()?;
    if flags & !FL_ALL != 0 {
        return Err(format!("unknown header flags 0x{:04x}", flags));
    }
    let kind_b = r.u8()?;
    let kind = UnitKind::from_u8(kind_b)
        .ok_or_else(|| format!("invalid unit kind {}", kind_b))?;
    let reserved = r.u8()?;
    if reserved != 0 {
        return Err("reserved header byte must be zero".to_string());
    }
    let epoch = r.u64()?;
    let pa_raw = r.u32()?;
    let params_aligned = if flags & FL_HAS_PARAMS_ALIGNED != 0 {
        if pa_raw == u32::MAX {
            return Err("params_aligned flag set but value is absent".to_string());
        }
        Some(pa_raw as usize)
    } else {
        if pa_raw != u32::MAX {
            return Err("params_aligned value present without flag".to_string());
        }
        None
    };
    let source_len = r.u32()? as usize;
    let source_fnv = r.u64()?;
    let op_count = r.u32()? as usize;
    let const_count = r.u32()? as usize;
    let local_count = r.u32()? as usize;
    let site_count = r.u32()? as usize;
    let foreach_count = r.u32()? as usize;
    let cl_count = r.u32()? as usize;
    let const_cls_count = r.u32()? as usize;
    let byte_const_count = r.u32()? as usize;
    if flags & FL_HAS_CL_LOCS == 0 && cl_count != 0 {
        return Err("cl_locs count present without flag".to_string());
    }
    if (flags & FL_HAS_BYTE_CONSTS != 0) != (byte_const_count > 0) {
        return Err("byte_consts flag/count mismatch".to_string());
    }
    let source = if flags & FL_SOURCE_EXTERNAL != 0 {
        let Some(ext) = external_source else {
            return Err("unit requires external source (FL_SOURCE_EXTERNAL set)".to_string());
        };
        let ext_bytes = ext.as_bytes();
        if ext_bytes.len() != source_len {
            return Err(format!(
                "external source length {} != header {}",
                ext_bytes.len(),
                source_len
            ));
        }
        if fnv1a64(ext_bytes) != source_fnv {
            return Err("source FNV-1a 64 digest mismatch".to_string());
        }
        ext.to_string()
    } else {
        let source_bytes = r.take(source_len)?;
        if fnv1a64(source_bytes) != source_fnv {
            return Err("source FNV-1a 64 digest mismatch".to_string());
        }
        String::from_utf8(source_bytes.to_vec())
            .map_err(|_| "source is not valid UTF-8".to_string())?
    };
    let mut constants: Vec<String> = Vec::new();
    for _ in 0..const_count {
        constants.push(r.string()?);
    }
    let mut byte_consts: Vec<u32> = Vec::new();
    for _ in 0..byte_const_count {
        byte_consts.push(r.u32()?);
    }
    let mut locals: Vec<String> = Vec::new();
    for _ in 0..local_count {
        locals.push(r.string()?);
    }
    let mut foreach_infos: Vec<ForeachInfo> = Vec::new();
    for _ in 0..foreach_count {
        let ng = r.u32()? as usize;
        let mut groups: Vec<Vec<VarTarget>> = Vec::new();
        for _ in 0..ng {
            let nt = r.u32()? as usize;
            let mut g = Vec::new();
            for _ in 0..nt {
                let slot_raw = r.u32()?;
                let slot = if slot_raw == u32::MAX {
                    None
                } else {
                    Some(slot_raw)
                };
                let name_idx = r.u32()?;
                g.push(VarTarget { slot, name_idx });
            }
            groups.push(g);
        }
        let lmap = match r.u8()? {
            0 => false,
            1 => true,
            v => return Err(format!("invalid lmap flag {}", v)),
        };
        let framed = match r.u8()? {
            0 => false,
            1 => true,
            v => return Err(format!("invalid framed flag {}", v)),
        };
        foreach_infos.push(ForeachInfo {
            groups,
            lmap,
            framed,
        });
    }
    let cl_locs: Option<Rc<[u32]>> = if flags & FL_HAS_CL_LOCS != 0 {
        let mut v = Vec::new();
        for _ in 0..cl_count {
            v.push(r.u32()?);
        }
        Some(Rc::from(v))
    } else {
        None
    };
    let mut const_cls: Vec<(u32, Rc<[u32]>)> = Vec::new();
    for _ in 0..const_cls_count {
        let ci = r.u32()?;
        let n = r.u32()? as usize;
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(r.u32()?);
        }
        const_cls.push((ci, Rc::from(v)));
    }
    let mut sites: Vec<CmdSite> = Vec::new();
    for _ in 0..site_count {
        let ts = r.u32()?;
        let te = r.u32()?;
        let line = r.u32()?;
        let line_rel = r.u32()?;
        let line_delta = r.u32()?;
        let wc = r.u32()? as usize;
        let mut ws: Vec<SrcSpan> = Vec::new();
        for _ in 0..wc {
            let a = r.u32()?;
            let b = r.u32()?;
            ws.push(SrcSpan { start: a, end: b });
        }
        let count_cmd = match r.u8()? {
            0 => false,
            1 => true,
            v => return Err(format!("invalid count_cmd flag {}", v)),
        };
        sites.push(CmdSite {
            text: SrcSpan {
                start: ts,
                end: te,
            },
            line,
            line_rel,
            line_delta,
            word_srcs: Rc::from(ws),
            count_cmd,
        });
    }
    let mut ops: Vec<crate::opcode::OpCode> = Vec::new();
    for _ in 0..op_count {
        let idx = r.u16()?;
        let args = OPS
            .get(idx as usize)
            .ok_or_else(|| format!("invalid opcode id {}", idx))?
            .args;
        let mut fields = [0u64; 5];
        for (k, arg) in args.iter().enumerate() {
            fields[k] = read_field(&mut r, arg.kind)?;
        }
        let op = compose(idx, &fields)
            .ok_or_else(|| format!("cannot compose opcode id {}", idx))?;
        ops.push(op);
    }
    let mut line_map: Vec<u32> = Vec::new();
    for _ in 0..op_count {
        line_map.push(r.u32()?);
    }
    if r.p != bytes.len() {
        return Err(format!(
            "trailing bytes after unit: {} unread",
            bytes.len() - r.p
        ));
    }
    let mut const_index: FxMap<Box<str>, u32> = FxMap::default();
    for (i, c) in constants.iter().enumerate() {
        const_index
            .entry(Box::from(c.as_str()))
            .or_insert(i as u32);
    }
    let mut local_index: FxMap<Box<str>, u32> = FxMap::default();
    for (i, l) in locals.iter().enumerate() {
        local_index
            .entry(Box::from(l.as_str()))
            .or_insert(i as u32);
    }
    let bc = ByteCode {
        constants,
        const_index,
        index_overflow: false,
        ops,
        locals,
        local_index,
        line_map,
        foreach_infos,
        sites,
        source: Rc::from(source),
        kind,
        fallback: false,
        params_aligned,
        toplevel_slots: flags & FL_TOPLEVEL_SLOTS != 0,
        locals_mode: flags & FL_LOCALS_MODE != 0,
        epoch,
        lexical_ctx: flags & FL_LEXICAL_CTX != 0,
        serial: next_serial(),
        jit_skip: Cell::new(false),
        cl_locs,
        const_cls,
        byte_consts,
    };
    validate_unit(&bc)?;
    Ok(bc)
}

/// ByteCode stream container magic/version: an append-only log of v1 units
/// for REPL sessions and debugger snapshots (BYTECODE-SPEC §3.3).  The 8-byte
/// header is written once; each appended unit is a `RTBU` frame carrying the
/// unchanged `RTBC` unit bytes, so an existing stream prefix stays
/// byte-identical across appends.
const STREAM_MAGIC: [u8; 4] = *b"RTBS";
const STREAM_FRAME_MAGIC: [u8; 4] = *b"RTBU";
const STREAM_VERSION: u16 = 1;

fn write_stream_header(out: &mut Vec<u8>) {
    out.extend_from_slice(&STREAM_MAGIC);
    out.extend_from_slice(&STREAM_VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
}

/// Encode a non-empty sequence of units as an append-only `RTBS` stream.
pub fn encode_stream(units: &[&ByteCode]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    write_stream_header(&mut out);
    for u in units {
        append_unit_stream(&mut out, u)?;
    }
    Ok(out)
}

/// Append one unit frame to an `RTBS` stream (empty starts a fresh header).
/// Existing bytes are never rewritten — the REPL can append each completed
/// input line's unit without re-encoding earlier units.
pub fn append_unit_stream(stream: &mut Vec<u8>, unit: &ByteCode) -> Result<(), String> {
    if stream.is_empty() {
        write_stream_header(stream);
    } else {
        if stream.len() < 8 || stream[..4] != STREAM_MAGIC {
            return Err("bad stream magic (expected RTBS)".to_string());
        }
        let ver = u16::from_le_bytes([stream[4], stream[5]]);
        if ver != STREAM_VERSION {
            return Err(format!("unsupported stream version {ver}"));
        }
    }
    let encoded = encode_unit(unit)?;
    let len = u32::try_from(encoded.len()).map_err(|_| "unit too large for stream".to_string())?;
    stream.extend_from_slice(&STREAM_FRAME_MAGIC);
    stream.extend_from_slice(&len.to_le_bytes());
    stream.extend_from_slice(&encoded);
    Ok(())
}

/// Decode an `RTBS` stream into its unit sequence (validating each v1 unit).
pub fn decode_stream(bytes: &[u8]) -> Result<Vec<ByteCode>, String> {
    if bytes.len() < 8 || bytes[..4] != STREAM_MAGIC {
        return Err("bad stream magic (expected RTBS)".to_string());
    }
    let ver = u16::from_le_bytes([bytes[4], bytes[5]]);
    if ver != STREAM_VERSION {
        return Err(format!("unsupported stream version {ver}"));
    }
    if u16::from_le_bytes([bytes[6], bytes[7]]) != 0 {
        return Err("reserved stream header flags must be zero".to_string());
    }
    let mut units = Vec::new();
    let mut p = 8usize;
    while p < bytes.len() {
        let hdr = bytes
            .get(p..p + 8)
            .ok_or_else(|| format!("truncated stream frame header at offset {p}"))?;
        if hdr[..4] != STREAM_FRAME_MAGIC {
            return Err(format!("bad stream frame magic at offset {p}"));
        }
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        p += 8;
        let unit = bytes
            .get(p..p + len)
            .ok_or_else(|| format!("truncated stream frame body at offset {p}"))?;
        p += len;
        units.push(decode_unit(unit)?);
    }
    Ok(units)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytecode::{ByteCode, CmdSite, ForeachInfo, SrcSpan, UnitKind, VarTarget};
    use crate::opcode::OpCode;
    use std::rc::Rc;

    fn sample_unit() -> ByteCode {
        let mut bc = ByteCode::new();
        bc.kind = UnitKind::ProcBody;
        bc.epoch = 42;
        bc.locals_mode = true;
        bc.lexical_ctx = true;
        bc.params_aligned = Some(1);
        bc.source = Rc::from("proc f {n} {\n  set x 1\n}\n");
        let c_x = bc.add_const("x");
        let c_n = bc.add_const("n");
        let c_meta = bc.add_const("hello\\\nworld");
        let _b = bc.add_bytes_const("raw bytes");
        bc.add_local("n");
        bc.add_local("x");
        bc.sites.push(CmdSite {
            text: SrcSpan { start: 14, end: 21 },
            line: 2,
            line_rel: 2,
            line_delta: 1,
            word_srcs: Rc::from(vec![
                SrcSpan { start: 14, end: 17 },
                SrcSpan { start: 18, end: 20 },
            ]),
            count_cmd: true,
        });
        bc.cl_locs = Some(Rc::from(vec![10u32]));
        bc.const_cls.push((c_meta, Rc::from(vec![5u32])));
        bc.add_foreach_info(ForeachInfo {
            groups: vec![vec![VarTarget { slot: Some(0), name_idx: c_n }]],
            lmap: false,
            framed: true,
        });
        bc.emit(OpCode::BeginCmd(0), 2);
        bc.emit(OpCode::PushConst(c_x as u16), 2);
        bc.emit(OpCode::LoadLocal(1), 2);
        bc.emit(OpCode::Jump(4), 2);
        bc
    }

    #[test]
    fn roundtrip_v1() {
        let bc = sample_unit();
        validate_unit(&bc).expect("sample unit valid");
        let e1 = encode_unit(&bc).expect("encode");
        assert_eq!(&e1[..4], b"RTBC");
        let d = decode_unit(&e1).expect("decode");
        assert_eq!(d.kind, UnitKind::ProcBody);
        assert_eq!(d.epoch, 42);
        assert_eq!(d.params_aligned, Some(1));
        assert!(d.locals_mode);
        assert!(d.lexical_ctx);
        assert!(!d.toplevel_slots);
        assert_eq!(d.constants(), bc.constants());
        assert_eq!(d.locals(), bc.locals());
        assert_eq!(d.ops(), bc.ops());
        assert_eq!(d.line_map, bc.line_map);
        assert_eq!(d.foreach_infos.len(), 1);
        assert_eq!(d.foreach_infos[0].groups[0][0].slot, Some(0));
        assert_eq!(d.foreach_infos[0].framed, true);
        assert_eq!(d.byte_consts, bc.byte_consts);
        assert_eq!(d.sites[0].text.start, 14);
        assert_eq!(d.sites[0].word_srcs.len(), 2);
        assert_eq!(d.cl_locs.as_deref(), Some(&[10u32][..]));
        assert_eq!(d.const_cls.len(), 1);
        let e2 = encode_unit(&d).expect("re-encode");
        assert_eq!(e1, e2);
    }

    #[test]
    fn rejects_corruption_and_invalid_units() {
        let bc = sample_unit();
        let e1 = encode_unit(&bc).unwrap();
        let mut bad_magic = e1.clone();
        bad_magic[0] ^= 0xff;
        assert!(decode_unit(&bad_magic).is_err());
        assert!(decode_unit(&e1[..e1.len() - 1]).is_err());
        let mut trunc = e1.clone();
        trunc.truncate(40);
        assert!(decode_unit(&trunc).is_err());
        // FNV mismatch: source starts at fixed header offset 68
        let mut tampered = e1.clone();
        tampered[68] ^= 0x20;
        let err = decode_unit(&tampered).unwrap_err();
        assert!(err.contains("FNV"), "unexpected error: {err}");
        // invalid local slot operand
        let mut bad = sample_unit();
        bad.emit(OpCode::LoadLocal(99), 2);
        assert!(validate_unit(&bad).is_err());
        // unit with instructions but no sites
        let mut nosites = ByteCode::new();
        nosites.emit(OpCode::PushInt(1), 1);
        assert!(validate_unit(&nosites).is_err());
        // fallback is forbidden
        let mut fb = sample_unit();
        fb.fallback = true;
        assert!(validate_unit(&fb).is_err());
    }

    #[test]
    fn external_source_encoding_roundtrips_and_checks_digest() {
        let bc = sample_unit();
        let full = encode_unit(&bc).unwrap();
        let ext = encode_unit_external_source(&bc).expect("encode external");
        assert!(ext.len() < full.len(), "external source must shrink the unit");
        assert!(decode_unit(&ext).is_err(), "external unit requires source");
        let d = decode_unit_with_source(&ext, bc.source.as_ref()).expect("decode external");
        assert_eq!(d.source, bc.source);
        assert_eq!(d.ops(), bc.ops());
        assert_eq!(encode_unit_external_source(&d).unwrap(), ext);
        assert!(decode_unit_with_source(&ext, "wrong source").is_err());
    }

    #[test]
    fn stream_append_preserves_prefix_and_roundtrips() {
        let a = sample_unit();
        let mut b = sample_unit();
        b.kind = UnitKind::Script;
        b.epoch = 7;
        let mut stream = Vec::new();
        append_unit_stream(&mut stream, &a).expect("append a");
        let prefix = stream.clone();
        append_unit_stream(&mut stream, &b).expect("append b");
        assert_eq!(&stream[..prefix.len()], prefix.as_slice());
        assert_eq!(&stream[..4], b"RTBS");
        let units = decode_stream(&stream).expect("decode stream");
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].kind, UnitKind::ProcBody);
        assert_eq!(units[1].kind, UnitKind::Script);
        assert_eq!(units[1].epoch, 7);
        assert_eq!(units[1].ops(), b.ops());
        // Corrupt/truncated streams fail closed.
        assert!(decode_stream(&stream[..stream.len() - 1]).is_err());
        let mut bad = stream.clone();
        bad[8] ^= 0xff;
        assert!(decode_stream(&bad).is_err());
    }
}
