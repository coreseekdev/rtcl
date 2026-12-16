//! Debug-symbol handling for Tcl-built wasm.
//!
//! A Tcl-compiled module (or our separately-built stdlib module) ships in
//! two flavors derived from the same bytes:
//!
//! - **debug**: keeps the standard `name` custom section, any Rust/LLVM
//!   `.debug_*` / `external_debug_info` sections, and carries an
//!   `rtcl.debug` text custom section mapping wasm functions/exports back
//!   to Tcl proc names, source files and command-site lines.
//! - **release**: the same module passed through [`strip_debug_sections`],
//!   which removes exactly those debug-only custom sections. Code, data,
//!   imports/exports, and `rtcl.manifest` stay byte-identical, so a world
//!   can switch flavors without changing behavior.
//!
//! Validation/shape code follows the wasm binary format directly (section
//! id + unsigned LEB size), avoiding an extra dependency for the host
//! tooling.

use std::collections::BTreeMap;

use crate::{Result, WorldError};

/// Custom sections removed from the release variant.
pub fn is_debug_section_name(name: &str) -> bool {
    name == "name"
        || name == "rtcl.debug"
        || name == "rtcl.sourcemap"
        || name.starts_with(".debug_")
        || name.starts_with(".zdebug_")
        || name == "external_debug_info"
        || name == "sourceMappingURL"
}

/// Decode an unsigned LEB128 u32 at `off`; returns `(value, next_off)`.
pub fn read_uleb(data: &[u8], off: usize) -> Result<(u32, usize)> {
    let mut result: u32 = 0;
    let mut shift = 0u32;
    let mut pos = off;
    for _ in 0..5 {
        let byte = *data
            .get(pos)
            .ok_or_else(|| WorldError::new("wasm: truncated LEB128"))?;
        pos += 1;
        result |= u32::from(byte & 0x7f).wrapping_shl(shift);
        if byte & 0x80 == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
    Err(WorldError::new("wasm: overlong LEB128"))
}

pub fn write_uleb(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

/// A top-level wasm section slice (raw bytes including id + size + payload).
#[derive(Debug, Clone)]
pub struct Section {
    pub id: u8,
    /// Byte range of the complete section in the original module.
    pub start: usize,
    pub end: usize,
    /// Custom-section name (decoded) when `id == 0`.
    pub custom_name: Option<String>,
    /// Payload bytes after the section size LEB (for custom: after name).
    pub payload: Vec<u8>,
}

fn parse_sections(wasm: &[u8]) -> Result<Vec<Section>> {
    if wasm.len() < 8 || &wasm[0..4] != b"\0asm" {
        return Err(WorldError::new("wasm: bad magic"));
    }
    if wasm[4..8] != [1, 0, 0, 0] {
        return Err(WorldError::new("wasm: unsupported version"));
    }
    let mut sections = Vec::new();
    let mut off = 8usize;
    while off < wasm.len() {
        let start = off;
        let id = wasm[off];
        off += 1;
        let (size, payload_start) = read_uleb(wasm, off)?;
        off = payload_start;
        let end = off
            .checked_add(size as usize)
            .ok_or_else(|| WorldError::new("wasm: section overflow"))?;
        if end > wasm.len() {
            return Err(WorldError::new("wasm: section extends past EOF"));
        }
        let mut custom_name = None;
        let mut payload = &wasm[payload_start..end];
        if id == 0 {
            let (name_len, name_start) = read_uleb(wasm, payload_start)?;
            let name_end = name_start
                .checked_add(name_len as usize)
                .ok_or_else(|| WorldError::new("wasm: custom name overflow"))?;
            if name_end > end {
                return Err(WorldError::new("wasm: custom name out of bounds"));
            }
            let name = std::str::from_utf8(&wasm[name_start..name_end])
                .map_err(|_| WorldError::new("wasm: custom section name is not UTF-8"))?;
            custom_name = Some(name.to_string());
            payload = &wasm[name_end..end];
        }
        sections.push(Section {
            id,
            start,
            end,
            custom_name,
            payload: payload.to_vec(),
        });
        off = end;
    }
    Ok(sections)
}

/// Names of all custom sections in a wasm module, in binary order.
pub fn custom_section_names(wasm: &[u8]) -> Result<Vec<String>> {
    Ok(parse_sections(wasm)?
        .into_iter()
        .filter_map(|s| s.custom_name)
        .collect())
}

/// True when the module carries any debug-only custom section.
pub fn has_debug_sections(wasm: &[u8]) -> Result<bool> {
    Ok(custom_section_names(wasm)?
        .iter()
        .any(|n| is_debug_section_name(n)))
}

/// Return a copy of `wasm` with every debug-only custom section removed.
/// Functional sections (code/data/imports/exports/`rtcl.manifest`) are
/// copied bit-for-bit.
pub fn strip_debug_sections(wasm: &[u8]) -> Result<Vec<u8>> {
    let sections = parse_sections(wasm)?;
    let mut out = Vec::with_capacity(wasm.len());
    out.extend_from_slice(&wasm[0..8]);
    for s in sections {
        if let Some(name) = &s.custom_name {
            if is_debug_section_name(name) {
                continue;
            }
        }
        out.extend_from_slice(&wasm[s.start..s.end]);
    }
    Ok(out)
}

/// Append a custom section (id 0) to a wasm module. The name is encoded as
/// a UTF-8 string with a LEB length prefix.
pub fn append_custom_section(wasm: &[u8], name: &str, data: &[u8]) -> Result<Vec<u8>> {
    // Ensure the input is structurally valid before appending.
    let _ = parse_sections(wasm)?;
    let mut out = wasm.to_vec();
    let mut payload = Vec::with_capacity(name.len() + data.len() + 5);
    write_uleb(&mut payload, name.len() as u32);
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data);
    out.push(0);
    write_uleb(&mut out, payload.len() as u32);
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Target of one debug-map entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DebugEntry {
    /// `proc` | `module` | `script` | `top`
    pub kind: String,
    /// Tcl proc name (`::math::square`) or logical unit name.
    pub name: String,
    /// wasm export name (e.g. `proc_0`, `proc_fast_0`, `run`).
    pub export: Option<String>,
    /// Optional fast-tier export name.
    pub export_fast: Option<String>,
    /// Source file name inside the package / world (e.g. `tcl_library/tm.tcl`).
    pub source: Option<String>,
    /// First source line (1-based) attributable to this entry.
    pub line: Option<u32>,
    pub line_end: Option<u32>,
}

/// One command site mapped to its source line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DebugSite {
    /// Owning proc entry name (matches [`DebugEntry::name`]).
    pub entry: String,
    pub source: Option<String>,
    pub line: u32,
    /// Command text (escaped on one line).
    pub command: String,
}

/// Parsed `rtcl.debug` custom section.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DebugMap {
    pub module: String,
    pub kind: String,
    pub abi: u32,
    pub profile: String,
    pub entries: Vec<DebugEntry>,
    pub sites: Vec<DebugSite>,
}

fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub const DEBUG_SECTION_NAME: &str = "rtcl.debug";
pub const DEBUG_HEADER: &str = "rtcl.debug v1";

impl DebugMap {
    pub fn encode(&self) -> String {
        let mut out = String::new();
        out.push_str(DEBUG_HEADER);
        out.push('\n');
        out.push_str(&format!("module={}\n", escape_field(&self.module)));
        out.push_str(&format!("kind={}\n", escape_field(&self.kind)));
        out.push_str(&format!("abi=0x{:08x}\n", self.abi));
        out.push_str(&format!("profile={}\n", escape_field(&self.profile)));
        for e in &self.entries {
            out.push_str(&format!(
                "entry kind={} name={} export={} export_fast={} source={} line={} line_end={}\n",
                escape_field(&e.kind),
                escape_field(&e.name),
                escape_field(e.export.as_deref().unwrap_or("-")),
                escape_field(e.export_fast.as_deref().unwrap_or("-")),
                escape_field(e.source.as_deref().unwrap_or("-")),
                e.line.map(|l| l.to_string()).unwrap_or_else(|| "-".into()),
                e.line_end
                    .map(|l| l.to_string())
                    .unwrap_or_else(|| "-".into()),
            ));
        }
        for s in &self.sites {
            out.push_str(&format!(
                "site entry={} source={} line={} command={}\n",
                escape_field(&s.entry),
                escape_field(s.source.as_deref().unwrap_or("-")),
                s.line,
                escape_field(&s.command),
            ));
        }
        out
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut map = DebugMap::default();
        let mut seen_header = false;
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim_end_matches('\r');
            let lineno = i + 1;
            if !seen_header {
                if line != DEBUG_HEADER {
                    return Err(WorldError::new(format!(
                        "rtcl.debug line {lineno}: bad header"
                    )));
                }
                seen_header = true;
                continue;
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let toks: Vec<&str> = line.split_whitespace().collect();
            if toks[0] != "entry" && toks[0] != "site" {
                let Some((key, val)) = line.split_once('=') else {
                    return Err(WorldError::new(format!(
                        "rtcl.debug line {lineno}: expected key=value"
                    )));
                };
                match key {
                    "module" => map.module = unescape_field(val),
                    "kind" => map.kind = unescape_field(val),
                    "abi" => {
                        map.abi = u32::from_str_radix(val.trim_start_matches("0x"), 16).map_err(
                            |_| WorldError::new(format!("rtcl.debug line {lineno}: bad abi")),
                        )?;
                    }
                    "profile" => map.profile = unescape_field(val),
                    other => {
                        return Err(WorldError::new(format!(
                            "rtcl.debug line {lineno}: unknown record '{other}'"
                        )));
                    }
                }
                continue;
            }
            match toks[0] {
                "entry" => {
                    let kv = kv_fields(&toks[1..], lineno, "entry")?;
                    let get = |k: &str| kv.get(k).cloned().unwrap_or_else(|| "-".into());
                    let dash = |s: String| {
                        if s == "-" {
                            None
                        } else {
                            Some(unescape_field(&s))
                        }
                    };
                    let num = |s: String| {
                        if s == "-" {
                            None
                        } else {
                            s.parse::<u32>().ok()
                        }
                    };
                    map.entries.push(DebugEntry {
                        kind: unescape_field(&get("kind")),
                        name: unescape_field(&get("name")),
                        export: dash(get("export")),
                        export_fast: dash(get("export_fast")),
                        source: dash(get("source")),
                        line: num(get("line")),
                        line_end: num(get("line_end")),
                    });
                }
                "site" => {
                    // `command=` takes the rest of the line (may contain spaces).
                    let rest = line.strip_prefix("site").unwrap_or("").trim_start();
                    let mut entry = String::new();
                    let mut source = None;
                    let mut line_no = 0u32;
                    let mut command = String::new();
                    let tail = rest;
                    if let Some(pos) = tail.find("command=") {
                        let head = &tail[..pos];
                        for tok in head.split_whitespace() {
                            if let Some((k, v)) = tok.split_once('=') {
                                match k {
                                    "entry" => entry = unescape_field(v),
                                    "source" => {
                                        source = if v == "-" {
                                            None
                                        } else {
                                            Some(unescape_field(v))
                                        }
                                    }
                                    "line" => line_no = v.parse().unwrap_or(0),
                                    _ => {}
                                }
                            }
                        }
                        let cmd_rest = &tail[pos + "command=".len()..];
                        // The command is the final field; consume all remaining
                        // bytes (commands are escaped to one line).
                        command = unescape_field(cmd_rest);
                    }
                    map.sites.push(DebugSite {
                        entry,
                        source,
                        line: line_no,
                        command,
                    });
                }
                other => {
                    return Err(WorldError::new(format!(
                        "rtcl.debug line {lineno}: unknown record '{other}'"
                    )));
                }
            }
        }
        if !seen_header {
            return Err(WorldError::new("rtcl.debug: missing header"));
        }
        Ok(map)
    }

    pub fn from_wasm(wasm: &[u8]) -> Result<Option<Self>> {
        let sections = parse_sections(wasm)?;
        for s in sections {
            if s.custom_name.as_deref() == Some(DEBUG_SECTION_NAME) {
                let text = std::str::from_utf8(&s.payload)
                    .map_err(|_| WorldError::new("rtcl.debug section is not UTF-8"))?;
                return Ok(Some(DebugMap::parse(text)?));
            }
        }
        Ok(None)
    }

    /// Look up an entry by wasm export name.
    pub fn entry_by_export(&self, export: &str) -> Option<&DebugEntry> {
        self.entries.iter().find(|e| {
            e.export.as_deref() == Some(export) || e.export_fast.as_deref() == Some(export)
        })
    }
}

fn kv_fields(toks: &[&str], lineno: usize, what: &str) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for t in toks {
        let Some((k, v)) = t.split_once('=') else {
            return Err(WorldError::new(format!(
                "rtcl.debug line {lineno}: {what} field expects key=value, got '{t}'"
            )));
        };
        out.insert(k.to_string(), v.to_string());
    }
    Ok(out)
}

/// Read the function-name map (subsection 1) from standard `name` custom
/// sections: `func_index -> name`.
pub fn function_names(wasm: &[u8]) -> Result<BTreeMap<u32, String>> {
    let mut out = BTreeMap::new();
    for s in parse_sections(wasm)? {
        if s.custom_name.as_deref() != Some("name") {
            continue;
        }
        let data = &s.payload;
        let mut off = 0usize;
        while off < data.len() {
            let sub_id = data[off];
            off += 1;
            let (size, start) = read_uleb(data, off)?;
            let end = start
                .checked_add(size as usize)
                .ok_or_else(|| WorldError::new("name section: overflow"))?;
            if end > data.len() {
                return Err(WorldError::new("name section: truncated subsection"));
            }
            if sub_id == 1 {
                let (count, mut p) = read_uleb(data, start)?;
                for _ in 0..count {
                    let (idx, np) = read_uleb(data, p)?;
                    let (len, ns) = read_uleb(data, np)?;
                    let ne = ns
                        .checked_add(len as usize)
                        .ok_or_else(|| WorldError::new("name section: overflow"))?;
                    if ne > end {
                        return Err(WorldError::new("name section: truncated name"));
                    }
                    let name = std::str::from_utf8(&data[ns..ne])
                        .map_err(|_| WorldError::new("name section: non-UTF8 name"))?;
                    out.insert(idx, name.to_string());
                    p = ne;
                }
            }
            off = end;
        }
    }
    Ok(out)
}

/// Build the function-name subsection payload for a `name` custom section
/// (raw section data, i.e. subsection 1 bytes).
pub fn encode_function_name_subsection(names: &[(u32, String)]) -> Vec<u8> {
    let mut payload = Vec::new();
    let mut sorted: Vec<(u32, String)> = names.to_vec();
    sorted.sort_by_key(|(i, _)| *i);
    sorted.dedup_by_key(|(i, _)| *i);
    payload.push(1); // function names subsection id
    let mut body = Vec::new();
    write_uleb(&mut body, sorted.len() as u32);
    for (idx, name) in &sorted {
        write_uleb(&mut body, *idx);
        write_uleb(&mut body, name.len() as u32);
        body.extend_from_slice(name.as_bytes());
    }
    write_uleb(&mut payload, body.len() as u32);
    payload.extend_from_slice(&body);
    payload
}

/// Produce a debug variant of `wasm`: append/merge `rtcl.debug` (and
/// optionally add a standard `name` function map when the module has none).
///
/// Existing debug custom sections from the input (e.g. Rust/LLVM DWARF and
/// `name`) are preserved untouched.
pub fn attach_debug_info(
    wasm: &[u8],
    map: &DebugMap,
    function_names_map: &[(u32, String)],
) -> Result<Vec<u8>> {
    let mut out = wasm.to_vec();
    if DebugMap::from_wasm(&out)?.is_some() {
        // Replace an existing rtcl.debug section by rebuilding the module
        // without it, then appending the new one.
        let sections = parse_sections(&out)?;
        let mut rebuilt = Vec::with_capacity(out.len());
        rebuilt.extend_from_slice(&out[0..8]);
        for s in sections {
            if s.custom_name.as_deref() == Some(DEBUG_SECTION_NAME) {
                continue;
            }
            rebuilt.extend_from_slice(&out[s.start..s.end]);
        }
        out = rebuilt;
    }
    if !function_names_map.is_empty() && !function_names(&out)?.is_empty() {
        // Existing name section wins; function_names_map is only a fallback.
    } else if !function_names_map.is_empty() {
        let payload = encode_function_name_subsection(function_names_map);
        out = append_custom_section(&out, "name", &payload)?;
    }
    out = append_custom_section(&out, DEBUG_SECTION_NAME, map.encode().as_bytes())?;
    Ok(out)
}

/// Summary printed by `rtcl-pkg inspect` and debug tooling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugSummary {
    pub has_name_section: bool,
    pub has_debug_section: bool,
    pub named_functions: usize,
    pub entries: usize,
    pub sites: usize,
}

pub fn summarize(wasm: &[u8]) -> Result<DebugSummary> {
    let names = custom_section_names(wasm)?;
    let map = DebugMap::from_wasm(wasm)?;
    Ok(DebugSummary {
        has_name_section: names.iter().any(|n| n == "name"),
        has_debug_section: map.is_some(),
        named_functions: function_names(wasm)?.len(),
        entries: map.as_ref().map(|m| m.entries.len()).unwrap_or(0),
        sites: map.as_ref().map(|m| m.sites.len()).unwrap_or(0),
    })
}

/// Human-readable resolution of a wasm function index against a debug
/// module's `name` + `rtcl.debug` sections.
pub fn resolve_function_index(wasm: &[u8], func_index: u32) -> Result<Option<String>> {
    let names = function_names(wasm)?;
    let Some(name) = names.get(&func_index) else {
        return Ok(None);
    };
    let map = DebugMap::from_wasm(wasm)?;
    if let Some(map) = map {
        if let Some(e) = map.entry_by_export(name) {
            let src = e.source.as_deref().unwrap_or("<tcl>");
            let line = e.line.map(|l| format!(":{l}")).unwrap_or_default();
            let site = map
                .sites
                .iter()
                .find(|s| s.entry == e.name && s.line == e.line.unwrap_or(0))
                .map(|s| format!(" — {}", s.command))
                .unwrap_or_default();
            return Ok(Some(format!(
                "wasm function {func_index} '{name}' -> {} {} ({src}{line}){site}",
                e.kind, e.name
            )));
        }
    }
    Ok(Some(format!(
        "wasm function {func_index} '{name}' (no rtcl.debug entry)"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_wasm() -> Vec<u8> {
        // (module) empty valid wasm module.
        b"\0asm\x01\0\0\0".to_vec()
    }

    #[test]
    fn strip_removes_only_debug_custom_sections() {
        let base = minimal_wasm();
        let with = append_custom_section(&base, "rtcl.manifest", b"unit=fn\n").unwrap();
        let map = DebugMap {
            module: "demo".into(),
            kind: "module".into(),
            abi: 0x0002_0000,
            profile: "debug".into(),
            entries: vec![DebugEntry {
                kind: "proc".into(),
                name: "::demo::f".into(),
                export: Some("proc_0".into()),
                export_fast: None,
                source: Some("demo.tcl".into()),
                line: Some(3),
                line_end: Some(7),
            }],
            sites: vec![DebugSite {
                entry: "::demo::f".into(),
                source: Some("demo.tcl".into()),
                line: 4,
                command: "expr {$x * $x}".into(),
            }],
        };
        let debug = attach_debug_info(&with, &map, &[(0, "proc_0".into())]).unwrap();
        assert!(has_debug_sections(&debug).unwrap());
        assert_eq!(DebugMap::from_wasm(&debug).unwrap(), Some(map.clone()));
        assert_eq!(function_names(&debug).unwrap().get(&0).unwrap(), "proc_0");
        assert!(resolve_function_index(&debug, 0)
            .unwrap()
            .unwrap()
            .contains("demo.tcl:3"));

        let stripped = strip_debug_sections(&debug).unwrap();
        assert!(!has_debug_sections(&stripped).unwrap());
        let custom = custom_section_names(&stripped).unwrap();
        assert!(custom.contains(&"rtcl.manifest".to_string()));
        assert!(!custom.contains(&"name".to_string()));
        assert!(!custom.contains(&"rtcl.debug".to_string()));
        assert_eq!(
            PackageDebug::code_prefix(&debug),
            PackageDebug::code_prefix(&stripped)
        );
    }

    struct PackageDebug;
    impl PackageDebug {
        fn code_prefix(w: &[u8]) -> Vec<u8> {
            // All non-custom sections must be identical between flavors.
            let sections = parse_sections(w).unwrap();
            let mut out = Vec::new();
            for s in sections {
                if s.id != 0 {
                    out.extend_from_slice(&w[s.start..s.end]);
                }
            }
            out
        }
    }
}
