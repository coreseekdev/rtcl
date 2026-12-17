//! `rtcl-package v1` — deterministic zip packages for wasm worlds.
//!
//! Layout inside a package zip:
//!
//! ```text
//! rtcl.package             line-oriented manifest (this module)
//! <wasm release path>      stripped / release module wasm
//! <wasm debug path>        same module with debug custom sections
//! tcl_library/...          Tcl 9.1 standard library scripts (source form)
//! lib/...                  wasm prelude word layers (rtcl_ext/ui/http/log/rules)
//! ```
//!
//! The zip writer stores entries uncompressed (method 0) with zero
//! timestamps so the output is byte-for-byte deterministic for a given
//! input set — packages can therefore be content-addressed by
//! [`fnv1a64_hex`](crate::fnv1a64_hex). The reader only accepts the same
//! stored subset (the wasm world loader in JS implements a matching
//! reader); compression methods are rejected loudly rather than silently
//! misread.

use std::collections::BTreeMap;

use crate::{crc32, fnv1a64_hex, Result, WorldError};

pub const PACKAGE_FORMAT: &str = "rtcl-package v1";
pub const MANIFEST_NAME: &str = "rtcl.package";

/// One wasm file variant declared in the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmVariant {
    /// `release` (debug sections stripped) or `debug` (debug sections kept).
    pub flavor: String,
    /// Path of the wasm entry inside the package zip.
    pub path: String,
    pub size: u64,
    pub crc32: u32,
    pub fnv: String,
    /// True for the debug variant (carries `name` / `.debug_*` / `rtcl.debug`).
    pub debug_symbols: bool,
}

/// One script file declared in the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptSpec {
    pub path: String,
    /// `tcl_library` | `prelude` | `source`
    pub role: String,
    pub size: u64,
    pub crc32: u32,
}

/// One Tcl command exposed by a module package.
///
/// The command is installed once under `name` and proxies to the module's
/// `op` envelope entry; a hot replacement swaps the backing version without
/// renaming the Tcl command, so existing call sites keep working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: String,
    pub op: String,
}

/// Manifest for one package (one primary wasm module + optional scripts).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackageManifest {
    pub name: String,
    pub version: String,
    /// `stdlib` | `module`
    pub kind: String,
    /// Engine ABI this package was built against (`RTCL_ABI_VERSION`).
    pub engine_abi: u32,
    pub module_id: String,
    /// Module ABI exported by `rtcl_module_abi()`.
    pub module_abi: u32,
    pub wasm: Vec<WasmVariant>,
    pub scripts: Vec<ScriptSpec>,
    /// Scripts evaluated (in order) when the package's module is installed
    /// as a world's stdlib/prelude.
    pub init: Vec<String>,
    pub commands: Vec<CommandSpec>,
    pub metadata: Vec<(String, String)>,
}

impl PackageManifest {
    pub fn wasm_variant(&self, debug: bool) -> Option<&WasmVariant> {
        self.wasm.iter().find(|w| w.debug_symbols == debug)
    }

    pub fn encode(&self) -> String {
        let mut out = String::new();
        out.push_str(PACKAGE_FORMAT);
        out.push('\n');
        out.push_str(&format!("name={}\n", self.name));
        out.push_str(&format!("version={}\n", self.version));
        out.push_str(&format!("kind={}\n", self.kind));
        out.push_str(&format!("engine_abi=0x{:08x}\n", self.engine_abi));
        out.push_str(&format!("module_id={}\n", self.module_id));
        out.push_str(&format!("module_abi={}\n", self.module_abi));
        for w in &self.wasm {
            out.push_str(&format!(
                "wasm flavor={} path={} size={} crc32=0x{:08x} fnv={} debug_symbols={}\n",
                w.flavor,
                w.path,
                w.size,
                w.crc32,
                w.fnv,
                if w.debug_symbols { 1 } else { 0 }
            ));
        }
        for s in &self.scripts {
            out.push_str(&format!(
                "script path={} role={} size={} crc32=0x{:08x}\n",
                s.path, s.role, s.size, s.crc32
            ));
        }
        for i in &self.init {
            out.push_str(&format!("init={i}\n"));
        }
        for c in &self.commands {
            out.push_str(&format!("command name={} op={}\n", c.name, c.op));
        }
        for (k, v) in &self.metadata {
            out.push_str(&format!("meta {} {}\n", token_encode(k), token_encode(v)));
        }
        out
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut m = PackageManifest::default();
        let mut seen_header = false;
        for (lineno, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let lineno = lineno + 1;
            if !seen_header {
                if line != PACKAGE_FORMAT {
                    return Err(WorldError::new(format!(
                        "manifest line {lineno}: expected '{PACKAGE_FORMAT}', got '{line}'"
                    )));
                }
                seen_header = true;
                continue;
            }
            let toks: Vec<&str> = line.split_whitespace().collect();
            let key = toks[0];
            if key == "wasm" || key == "script" || key == "command" || key == "meta" {
                if let Err(e) = parse_record_line(key, &toks, lineno, &mut m) {
                    return Err(e);
                }
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                return Err(WorldError::new(format!(
                    "manifest line {lineno}: expected key=value, got '{line}'"
                )));
            };
            match key {
                "name" => m.name = val.to_string(),
                "version" => m.version = val.to_string(),
                "kind" => m.kind = val.to_string(),
                "engine_abi" => m.engine_abi = parse_abi_val(val, lineno)?,
                "module_id" => m.module_id = val.to_string(),
                "module_abi" => {
                    m.module_abi = val.parse().map_err(|_| {
                        WorldError::new(format!("manifest line {lineno}: bad module_abi"))
                    })?;
                }
                "init" => m.init.push(val.to_string()),
                other => {
                    return Err(WorldError::new(format!(
                        "manifest line {lineno}: unknown key '{other}'"
                    )));
                }
            }
        }
        if !seen_header {
            return Err(WorldError::new("manifest: missing header"));
        }
        Ok(m)
    }
}

fn parse_record_line(
    key: &str,
    toks: &[&str],
    lineno: usize,
    m: &mut PackageManifest,
) -> Result<()> {
    match key {
        "wasm" => {
            let kv = parse_kv(&toks[1..], lineno)?;
            let flavor = kv.get("flavor").ok_or_else(|| missing(lineno, "flavor"))?;
            let path = kv.get("path").ok_or_else(|| missing(lineno, "path"))?;
            let size = kv
                .get("size")
                .ok_or_else(|| missing(lineno, "size"))?
                .parse()
                .map_err(|_| WorldError::new(format!("manifest line {lineno}: bad size")))?;
            let crc = parse_hex_u32(
                kv.get("crc32").ok_or_else(|| missing(lineno, "crc32"))?,
                lineno,
            )?;
            let fnv = kv.get("fnv").ok_or_else(|| missing(lineno, "fnv"))?.clone();
            let debug_symbols = match kv.get("debug_symbols").map(String::as_str) {
                Some("1") => true,
                Some("0") => false,
                _ => {
                    return Err(WorldError::new(format!(
                        "manifest line {lineno}: bad debug_symbols"
                    )))
                }
            };
            m.wasm.push(WasmVariant {
                flavor: flavor.clone(),
                path: path.clone(),
                size,
                crc32: crc,
                fnv,
                debug_symbols,
            });
        }
        "script" => {
            let kv = parse_kv(&toks[1..], lineno)?;
            let path = kv.get("path").ok_or_else(|| missing(lineno, "path"))?;
            let role = kv.get("role").ok_or_else(|| missing(lineno, "role"))?;
            let size = kv
                .get("size")
                .ok_or_else(|| missing(lineno, "size"))?
                .parse()
                .map_err(|_| WorldError::new(format!("manifest line {lineno}: bad size")))?;
            let crc = parse_hex_u32(
                kv.get("crc32").ok_or_else(|| missing(lineno, "crc32"))?,
                lineno,
            )?;
            m.scripts.push(ScriptSpec {
                path: path.clone(),
                role: role.clone(),
                size,
                crc32: crc,
            });
        }
        "command" => {
            let kv = parse_kv(&toks[1..], lineno)?;
            let name = kv.get("name").ok_or_else(|| missing(lineno, "name"))?;
            let op = kv.get("op").ok_or_else(|| missing(lineno, "op"))?;
            m.commands.push(CommandSpec {
                name: name.clone(),
                op: op.clone(),
            });
        }
        "meta" => {
            if toks.len() != 3 {
                return Err(WorldError::new(format!(
                    "manifest line {lineno}: meta expects key value"
                )));
            }
            m.metadata
                .push((token_decode(toks[1]), token_decode(toks[2])));
        }
        other => {
            return Err(WorldError::new(format!(
                "manifest line {lineno}: unknown key '{other}'"
            )));
        }
    }
    Ok(())
}

fn missing(lineno: usize, field: &str) -> WorldError {
    WorldError::new(format!("manifest line {lineno}: missing field '{field}'"))
}

fn parse_abi_val(val: &str, lineno: usize) -> Result<u32> {
    let hex = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X"));
    match hex {
        Some(h) => u32::from_str_radix(h, 16)
            .map_err(|_| WorldError::new(format!("manifest line {lineno}: bad engine_abi"))),
        None => val
            .parse()
            .map_err(|_| WorldError::new(format!("manifest line {lineno}: bad engine_abi"))),
    }
}

fn parse_hex_u32(s: &str, lineno: usize) -> Result<u32> {
    let h = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(h, 16)
        .map_err(|_| WorldError::new(format!("manifest line {lineno}: bad hex number '{s}'")))
}

fn parse_kv<'a>(toks: &'a [&'a str], lineno: usize) -> Result<BTreeMap<String, String>> {
    let mut kv = BTreeMap::new();
    for t in toks {
        let Some((k, v)) = t.split_once('=') else {
            return Err(WorldError::new(format!(
                "manifest line {lineno}: expected key=value, got '{t}'"
            )));
        };
        if kv.insert(k.to_string(), token_decode(v)).is_some() {
            return Err(WorldError::new(format!(
                "manifest line {lineno}: duplicate field '{k}'"
            )));
        }
    }
    Ok(kv)
}

/// Encode whitespace/`%` in manifest tokens (paths in our packages are
/// already space-free; metadata values may not be).
pub fn token_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_graphic() && b != b'%' && b != b'=' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn token_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A decoded package: manifest + all file entries keyed by package path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub manifest: PackageManifest,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Package {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let entries = read_stored_zip(bytes)?;
        let mut files = BTreeMap::new();
        for (name, data) in entries {
            if files.insert(name.clone(), data).is_some() {
                return Err(WorldError::new(format!(
                    "package zip has duplicate entry '{name}'"
                )));
            }
        }
        let manifest_bytes = files
            .remove(MANIFEST_NAME)
            .ok_or_else(|| WorldError::new(format!("package missing '{MANIFEST_NAME}'")))?;
        let manifest_text = std::str::from_utf8(&manifest_bytes)
            .map_err(|_| WorldError::new("rtcl.package is not UTF-8"))?;
        let manifest = PackageManifest::parse(manifest_text)?;
        Ok(Self { manifest, files })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(self.files.len() + 1);
        entries.push((
            MANIFEST_NAME.to_string(),
            self.manifest.encode().into_bytes(),
        ));
        for (path, data) in &self.files {
            if path == MANIFEST_NAME {
                return Err(WorldError::new(
                    "package files must not contain rtcl.package",
                ));
            }
            entries.push((path.clone(), data.clone()));
        }
        write_stored_zip(&entries)
    }

    /// Verify every declared file exists and matches size/CRC/FNV, and that
    /// the manifest itself is structurally sound.
    pub fn verify(&self) -> Result<()> {
        let m = &self.manifest;
        if m.name.is_empty() || m.version.is_empty() || m.kind.is_empty() {
            return Err(WorldError::new(
                "manifest: name, version and kind are required",
            ));
        }
        if m.wasm.is_empty() {
            return Err(WorldError::new("manifest: no wasm variants declared"));
        }
        if m.module_abi == 0 {
            return Err(WorldError::new("manifest: module_abi must be non-zero"));
        }
        if m.kind != "stdlib" && m.kind != "module" {
            return Err(WorldError::new(format!(
                "manifest: unknown kind '{}'",
                m.kind
            )));
        }
        let mut has_release = false;
        let mut has_debug = false;
        for w in &m.wasm {
            if w.flavor != "release" && w.flavor != "debug" {
                return Err(WorldError::new(format!(
                    "manifest: unknown wasm flavor '{}'",
                    w.flavor
                )));
            }
            if w.debug_symbols {
                has_debug = true;
            } else {
                has_release = true;
            }
            let data = self.files.get(&w.path).ok_or_else(|| {
                WorldError::new(format!("package missing wasm variant '{}'", w.path))
            })?;
            if data.len() as u64 != w.size {
                return Err(WorldError::new(format!(
                    "wasm '{}' size mismatch: manifest {} actual {}",
                    w.path,
                    w.size,
                    data.len()
                )));
            }
            if crc32(data) != w.crc32 {
                return Err(WorldError::new(format!("wasm '{}' crc32 mismatch", w.path)));
            }
            if fnv1a64_hex(data) != w.fnv {
                return Err(WorldError::new(format!(
                    "wasm '{}' fnv hash mismatch",
                    w.path
                )));
            }
            if !is_wasm(data) {
                return Err(WorldError::new(format!(
                    "wasm '{}' lacks the \\0asm magic",
                    w.path
                )));
            }
        }
        if !has_release {
            return Err(WorldError::new(
                "manifest: a release (debug_symbols=0) variant is required",
            ));
        }
        let _ = has_debug;
        for s in &m.scripts {
            let data = self
                .files
                .get(&s.path)
                .ok_or_else(|| WorldError::new(format!("package missing script '{}'", s.path)))?;
            if data.len() as u64 != s.size {
                return Err(WorldError::new(format!(
                    "script '{}' size mismatch: manifest {} actual {}",
                    s.path,
                    s.size,
                    data.len()
                )));
            }
            if crc32(data) != s.crc32 {
                return Err(WorldError::new(format!(
                    "script '{}' crc32 mismatch",
                    s.path
                )));
            }
        }
        for init in &m.init {
            if !self.files.contains_key(init) {
                return Err(WorldError::new(format!(
                    "manifest init script '{init}' is not in the package"
                )));
            }
        }
        Ok(())
    }

    /// The wasm bytes for the requested flavor (`debug = true` selects the
    /// debug-symbols variant; falls back to the release variant only when
    /// the caller asked for a release build).
    pub fn wasm_bytes(&self, debug: bool) -> Result<&[u8]> {
        let want = if debug { Some(true) } else { Some(false) };
        if let Some(w) = self
            .manifest
            .wasm
            .iter()
            .find(|w| Some(w.debug_symbols) == want)
        {
            return self
                .files
                .get(&w.path)
                .map(Vec::as_slice)
                .ok_or_else(|| WorldError::new(format!("package missing wasm '{}'", w.path)));
        }
        if debug {
            // Debug requested but package only carries release: surface a
            // clear error rather than silently handing out stripped bytes.
            return Err(WorldError::new(format!(
                "package '{}' has no debug wasm variant",
                self.manifest.name
            )));
        }
        let w = self
            .manifest
            .wasm
            .iter()
            .next()
            .ok_or_else(|| WorldError::new("package has no wasm variants"))?;
        self.files
            .get(&w.path)
            .map(Vec::as_slice)
            .ok_or_else(|| WorldError::new(format!("package missing wasm '{}'", w.path)))
    }

    pub fn script_text(&self, path: &str) -> Result<&str> {
        let data = self
            .files
            .get(path)
            .ok_or_else(|| WorldError::new(format!("package missing script '{path}'")))?;
        std::str::from_utf8(data)
            .map_err(|_| WorldError::new(format!("script '{path}' is not UTF-8")))
    }

    /// Compute the package-level content hash over sorted (path, bytes).
    pub fn content_hash(&self) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |bytes: &[u8]| {
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        mix(b"rtcl-package-content-v1\0");
        for (path, data) in &self.files {
            mix(path.as_bytes());
            mix(&[0]);
            mix(&(data.len() as u64).to_le_bytes());
            mix(data);
        }
        mix(self.manifest.encode().as_bytes());
        format!("{h:016x}")
    }
}

pub fn is_wasm(data: &[u8]) -> bool {
    data.len() >= 8 && &data[0..4] == b"\0asm"
}

// ── Deterministic stored ZIP writer/reader ──────────────────────────────────

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn get_u16(data: &[u8], off: usize) -> Result<u16> {
    data.get(off..off + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| WorldError::new("truncated zip header"))
}

fn get_u32(data: &[u8], off: usize) -> Result<u32> {
    data.get(off..off + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| WorldError::new("truncated zip header"))
}

/// Write a deterministic stored zip (method 0, zero mtimes, UTF-8 names).
pub fn write_stored_zip(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    if entries.len() > u16::MAX as usize {
        return Err(WorldError::new("zip: too many entries"));
    }
    let mut out = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        if name_bytes.len() > u16::MAX as usize {
            return Err(WorldError::new("zip: entry name too long"));
        }
        if name_bytes.contains(&0) {
            return Err(WorldError::new("zip: entry name contains NUL"));
        }
        let crc = crc32(data);
        let size = u32::try_from(data.len())
            .map_err(|_| WorldError::new("zip: entry too large for stored zip"))?;
        let offset =
            u32::try_from(out.len()).map_err(|_| WorldError::new("zip: archive too large"))?;

        // Local file header.
        put_u32(&mut out, 0x0403_4b50);
        put_u16(&mut out, 20); // version needed
        put_u16(&mut out, 0x0800); // UTF-8 names
        put_u16(&mut out, 0); // method = stored
        put_u16(&mut out, 0); // time
        put_u16(&mut out, 0); // date
        put_u32(&mut out, crc);
        put_u32(&mut out, size); // compressed size
        put_u32(&mut out, size); // uncompressed size
        put_u16(&mut out, name_bytes.len() as u16);
        put_u16(&mut out, 0); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header.
        put_u32(&mut central, 0x0201_4b50);
        put_u16(&mut central, 20); // version made by
        put_u16(&mut central, 20); // version needed
        put_u16(&mut central, 0x0800);
        put_u16(&mut central, 0);
        put_u16(&mut central, 0);
        put_u16(&mut central, 0);
        put_u32(&mut central, crc);
        put_u32(&mut central, size);
        put_u32(&mut central, size);
        put_u16(&mut central, name_bytes.len() as u16);
        put_u16(&mut central, 0); // extra
        put_u16(&mut central, 0); // comment
        put_u16(&mut central, 0); // disk number
        put_u16(&mut central, 0); // internal attrs
        put_u32(&mut central, 0); // external attrs
        put_u32(&mut central, offset);
        central.extend_from_slice(name_bytes);
    }
    let cd_offset =
        u32::try_from(out.len()).map_err(|_| WorldError::new("zip: archive too large"))?;
    let cd_size =
        u32::try_from(central.len()).map_err(|_| WorldError::new("zip: archive too large"))?;
    out.extend_from_slice(&central);
    // End of central directory.
    put_u32(&mut out, 0x0605_4b50);
    put_u16(&mut out, 0);
    put_u16(&mut out, 0);
    put_u16(&mut out, entries.len() as u16);
    put_u16(&mut out, entries.len() as u16);
    put_u32(&mut out, cd_size);
    put_u32(&mut out, cd_offset);
    put_u16(&mut out, 0);
    Ok(out)
}

fn find_eocd(data: &[u8]) -> Result<usize> {
    if data.len() < 22 {
        return Err(WorldError::new("zip: file too short"));
    }
    let min = data.len().saturating_sub(22 + u16::MAX as usize);
    let mut pos = data.len() - 22;
    loop {
        if get_u32(data, pos).ok() == Some(0x0605_4b50) {
            let comment_len = get_u16(data, pos + 20)? as usize;
            if pos + 22 + comment_len == data.len() {
                return Ok(pos);
            }
        }
        if pos == min {
            break;
        }
        pos -= 1;
    }
    Err(WorldError::new("zip: end of central directory not found"))
}

/// Read a stored-method zip written by [`write_stored_zip`] (or any zip
/// using method 0). Rejects encrypted/compressed entries.
pub fn read_stored_zip(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let eocd = find_eocd(data)?;
    let total = get_u16(data, eocd + 10)? as usize;
    let cd_size = get_u32(data, eocd + 12)? as usize;
    let cd_offset = get_u32(data, eocd + 16)? as usize;
    if cd_offset
        .checked_add(cd_size)
        .map_or(true, |e| e > data.len())
    {
        return Err(WorldError::new("zip: central directory out of bounds"));
    }
    let mut pos = cd_offset;
    let mut out = Vec::with_capacity(total);
    for _ in 0..total {
        if get_u32(data, pos)? != 0x0201_4b50 {
            return Err(WorldError::new("zip: bad central directory signature"));
        }
        let flags = get_u16(data, pos + 8)?;
        let method = get_u16(data, pos + 10)?;
        let crc = get_u32(data, pos + 16)?;
        let comp_size = get_u32(data, pos + 20)? as usize;
        let uncomp_size = get_u32(data, pos + 24)? as usize;
        let name_len = get_u16(data, pos + 28)? as usize;
        let extra_len = get_u16(data, pos + 30)? as usize;
        let comment_len = get_u16(data, pos + 32)? as usize;
        let local_off = get_u32(data, pos + 42)? as usize;
        if flags & 1 != 0 {
            return Err(WorldError::new("zip: encrypted entries are not supported"));
        }
        if method != 0 {
            return Err(WorldError::new(format!(
                "zip: compression method {method} is not supported (stored only)"
            )));
        }
        let name_slice = data
            .get(pos + 46..pos + 46 + name_len)
            .ok_or_else(|| WorldError::new("zip: truncated central name"))?;
        let name = std::str::from_utf8(name_slice)
            .map_err(|_| WorldError::new("zip: entry name is not UTF-8"))?
            .to_string();
        pos += 46 + name_len + extra_len + comment_len;

        if get_u32(data, local_off)? != 0x0403_4b50 {
            return Err(WorldError::new(format!(
                "zip: bad local header signature for '{name}'"
            )));
        }
        let l_name = get_u16(data, local_off + 26)? as usize;
        let l_extra = get_u16(data, local_off + 28)? as usize;
        let l_method = get_u16(data, local_off + 8)?;
        if l_method != 0 {
            return Err(WorldError::new(format!(
                "zip: entry '{name}' is compressed (method {l_method})"
            )));
        }
        let start = local_off + 30 + l_name + l_extra;
        let data_slice = data
            .get(start..start + comp_size)
            .ok_or_else(|| WorldError::new(format!("zip: entry '{name}' data out of bounds")))?;
        if comp_size != uncomp_size {
            return Err(WorldError::new(format!(
                "zip: stored entry '{name}' size mismatch"
            )));
        }
        if crc32(data_slice) != crc {
            return Err(WorldError::new(format!(
                "zip: entry '{name}' crc32 mismatch"
            )));
        }
        out.push((name, data_slice.to_vec()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_fnv_vectors() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(fnv1a64_hex(b""), "cbf29ce484222325");
        assert_eq!(fnv1a64_hex(b"a"), "af63dc4c8601ec8c");
    }

    #[test]
    fn manifest_roundtrip() {
        let m = PackageManifest {
            name: "stdlib".into(),
            version: "9.1.0".into(),
            kind: "stdlib".into(),
            engine_abi: 0x0002_0000,
            module_id: "stdlib".into(),
            module_abi: 1,
            wasm: vec![WasmVariant {
                flavor: "release".into(),
                path: "stdlib.wasm".into(),
                size: 4,
                crc32: 0,
                fnv: "0".into(),
                debug_symbols: false,
            }],
            scripts: vec![],
            init: vec!["lib/ui.tcl".into()],
            commands: vec![CommandSpec {
                name: "stdlib::version".into(),
                op: "version".into(),
            }],
            metadata: vec![("note".into(), "a b%c".into())],
        };
        let encoded = m.encode();
        assert_eq!(PackageManifest::parse(&encoded).unwrap(), m);
    }

    #[test]
    fn zip_roundtrip_deterministic_and_verified() {
        let wasm = b"\0asm\x01\0\0\0".to_vec();
        let script = b"puts hi\n".to_vec();
        let mut pkg = Package {
            manifest: PackageManifest {
                name: "demo".into(),
                version: "1".into(),
                kind: "module".into(),
                engine_abi: 0x0002_0000,
                module_id: "demo".into(),
                module_abi: 1,
                wasm: vec![WasmVariant {
                    flavor: "release".into(),
                    path: "demo.wasm".into(),
                    size: wasm.len() as u64,
                    crc32: crc32(&wasm),
                    fnv: fnv1a64_hex(&wasm),
                    debug_symbols: false,
                }],
                scripts: vec![ScriptSpec {
                    path: "lib/demo.tcl".into(),
                    role: "prelude".into(),
                    size: script.len() as u64,
                    crc32: crc32(&script),
                }],
                init: vec![],
                commands: vec![],
                metadata: vec![],
            },
            files: BTreeMap::new(),
        };
        pkg.files.insert("demo.wasm".into(), wasm);
        pkg.files.insert("lib/demo.tcl".into(), script);
        pkg.verify().unwrap();
        let bytes1 = pkg.to_bytes().unwrap();
        let bytes2 = pkg.to_bytes().unwrap();
        assert_eq!(bytes1, bytes2, "zip must be deterministic");
        let decoded = Package::from_bytes(&bytes1).unwrap();
        assert_eq!(decoded, pkg);
        decoded.verify().unwrap();

        // Tamper with a wasm byte inside the archive: verify must fail.
        let mut bad = bytes1.clone();
        let pos = bad.windows(4).position(|w| w == b"\0asm").unwrap();
        bad[pos + 1] = b'x';
        let decoded_bad = Package::from_bytes(&bad);
        match decoded_bad {
            Err(e) => {
                assert!(e.0.contains("crc32") || e.0.contains("size") || e.0.contains("magic"))
            }
            Ok(p) => assert!(p.verify().is_err()),
        }
    }
}
