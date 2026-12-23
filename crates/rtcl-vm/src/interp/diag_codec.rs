//! DiagnosticRecord v1 序列化（BYTECODE-SPEC §3.4.3）：`RTDR` 小端帧。
//!
//! 调试快照/宿主日志若需落盘或跨进程传递观察记录，使用这里的稳定字段名与
//! 版本号（记录本身仍是运行时派生数据；正常执行不产生开销）。

use super::vm_exec::DiagnosticRecord;
use rtcl_ir::UnitKind;

/// 拥有所有权的 DiagnosticRecord v1（可序列化/比较/测试）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticRecordOwned {
    pub version: u16,
    pub kind: String,
    pub unit_id: u64,
    pub unit_kind: UnitKind,
    pub pc: u32,
    pub opcode: String,
    pub site: Option<u32>,
    pub line: u32,
    pub line_rel: u32,
    pub line_delta: u32,
    pub cmd_span: Option<(u32, u32)>,
    pub stack_depth: u32,
    pub frame_depth: u32,
    pub source: String,
}

const MAGIC: [u8; 4] = *b"RTDR";
const VERSION: u16 = 1;

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self
            .b
            .get(self.p..self.p.checked_add(n).ok_or("offset overflow")?)
            .ok_or_else(|| format!("truncated diagnostic record at {}", self.p))?;
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, String> {
        let s = self.take(8)?;
        Ok(u64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        let s = self.take(n)?;
        String::from_utf8(s.to_vec()).map_err(|_| "diagnostic string is not UTF-8".to_string())
    }
}

impl DiagnosticRecordOwned {
    pub fn from_record(rec: &DiagnosticRecord<'_>) -> Self {
        Self {
            version: rec.version,
            kind: rec.kind.to_string(),
            unit_id: rec.unit_id,
            unit_kind: rec.unit_kind,
            pc: rec.pc,
            opcode: rec.opcode.to_string(),
            site: rec.site,
            line: rec.line,
            line_rel: rec.line_rel,
            line_delta: rec.line_delta,
            cmd_span: rec.cmd_span,
            stack_depth: rec.stack_depth,
            frame_depth: rec.frame_depth,
            source: rec.source.to_string(),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if self.version != VERSION {
            return Err(format!(
                "unsupported diagnostic record version {}",
                self.version
            ));
        }
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        put_u16(&mut out, self.version);
        put_u16(&mut out, 0); // reserved
        put_str(&mut out, &self.kind);
        put_u64(&mut out, self.unit_id);
        out.push(self.unit_kind.as_u8());
        put_u32(&mut out, self.pc);
        put_str(&mut out, &self.opcode);
        match self.site {
            Some(v) => {
                out.push(1);
                put_u32(&mut out, v);
            }
            None => out.push(0),
        }
        put_u32(&mut out, self.line);
        put_u32(&mut out, self.line_rel);
        put_u32(&mut out, self.line_delta);
        match self.cmd_span {
            Some((a, b)) => {
                out.push(1);
                put_u32(&mut out, a);
                put_u32(&mut out, b);
            }
            None => out.push(0),
        }
        put_u32(&mut out, self.stack_depth);
        put_u32(&mut out, self.frame_depth);
        put_str(&mut out, &self.source);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut r = R { b: bytes, p: 0 };
        if r.take(4)? != MAGIC {
            return Err("bad diagnostic record magic (expected RTDR)".to_string());
        }
        let version = r.u16()?;
        if version != VERSION {
            return Err(format!("unsupported diagnostic record version {version}"));
        }
        if r.u16()? != 0 {
            return Err("reserved diagnostic header must be zero".to_string());
        }
        let kind = r.string()?;
        let unit_id = r.u64()?;
        let unit_kind =
            UnitKind::from_u8(r.u8()?).ok_or_else(|| "invalid diagnostic unit_kind".to_string())?;
        let pc = r.u32()?;
        let opcode = r.string()?;
        let site = match r.u8()? {
            0 => None,
            1 => Some(r.u32()?),
            v => return Err(format!("invalid diagnostic site flag {v}")),
        };
        let line = r.u32()?;
        let line_rel = r.u32()?;
        let line_delta = r.u32()?;
        let cmd_span = match r.u8()? {
            0 => None,
            1 => Some((r.u32()?, r.u32()?)),
            v => return Err(format!("invalid diagnostic span flag {v}")),
        };
        let stack_depth = r.u32()?;
        let frame_depth = r.u32()?;
        let source = r.string()?;
        if r.p != bytes.len() {
            return Err(format!(
                "trailing {} bytes in diagnostic record",
                bytes.len() - r.p
            ));
        }
        Ok(Self {
            version,
            kind,
            unit_id,
            unit_kind,
            pc,
            opcode,
            site,
            line,
            line_rel,
            line_delta,
            cmd_span,
            stack_depth,
            frame_depth,
            source,
        })
    }
}

impl DiagnosticRecord<'_> {
    /// 归档为拥有所有权的 v1 记录（可序列化）。
    pub fn to_owned_record(&self) -> DiagnosticRecordOwned {
        DiagnosticRecordOwned::from_record(self)
    }
}

#[cfg(test)]
mod tests {
    use super::super::vm_exec::DiagnosticRecord;
    use super::*;

    #[test]
    fn diagnostic_record_roundtrips() {
        let rec = DiagnosticRecord {
            version: 1,
            kind: "step",
            unit_id: 7,
            unit_kind: UnitKind::ProcBody,
            pc: 3,
            opcode: "BEGIN_CMD",
            site: Some(2),
            line: 9,
            line_rel: 4,
            line_delta: 2,
            cmd_span: Some((10, 20)),
            stack_depth: 1,
            frame_depth: 2,
            source: "proc f {} {return ok}",
        };
        let owned = rec.to_owned_record();
        let bytes = owned.encode().expect("encode");
        assert_eq!(&bytes[..4], b"RTDR");
        let back = DiagnosticRecordOwned::decode(&bytes).expect("decode");
        assert_eq!(back, owned);
        assert!(DiagnosticRecordOwned::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut bad = bytes.clone();
        bad[0] ^= 0xff;
        assert!(DiagnosticRecordOwned::decode(&bad).is_err());
    }
}
