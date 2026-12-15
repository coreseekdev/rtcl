//! ZipFS — Tcl 9.1 `zipfs` virtual filesystem.
//!
//! This is a Rust port of generic/tclZipfs.c.  The model mirrors the C
//! implementation: a flat map of fully-qualified virtual paths
//! (`//zipfs:/...`), each entry pointing at a mounted archive (or a
//! synthetic tree mount).  Mounts own their entries; unmount removes only
//! the entries belonging to that mount.  First-mounted entry wins on path
//! collisions (important for nested mounts).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ── helpers ──────────────────────────────────────────────────────────

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn u16le(d: &[u8], o: usize) -> u16 {
    (d[o] as u16) | ((d[o + 1] as u16) << 8)
}
fn u32le(d: &[u8], o: usize) -> u32 {
    (d[o] as u32)
        | ((d[o + 1] as u32) << 8)
        | ((d[o + 2] as u32) << 16)
        | ((d[o + 3] as u32) << 24)
}

fn crc32(data: &[u8], seed: u32) -> u32 {
    crate::interp::commands::zlib::crc32(data, seed)
}

fn unix_secs_from_tm(tm: &libc_tm) -> i64 {
    tm_to_epoch(tm)
}

/// Tiny localtime bridge.  Uses libc on unix/clock builds (matching
/// tclZipfs.c's mktime/localtime semantics); falls back to UTC when libc
/// is unavailable.
#[cfg(all(unix, feature = "clock"))]
fn dos_time_date(dos_date: u16, dos_time: u16) -> i64 {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_isdst = -1;
        tm.tm_year = (((dos_date & 0xfe00) >> 9) as i32) + 80;
        tm.tm_mon = (((dos_date & 0x01e0) >> 5) as i32) - 1;
        tm.tm_mday = (dos_date & 0x001f) as i32;
        tm.tm_hour = ((dos_time & 0xf800) >> 11) as i32;
        tm.tm_min = ((dos_time & 0x07e0) >> 5) as i32;
        tm.tm_sec = ((dos_time & 0x001f) as i32) << 1;
        let ret = libc::mktime(&mut tm);
        if ret == -1 {
            315_532_800
        } else {
            ret as i64
        }
    }
}

#[cfg(not(all(unix, feature = "clock")))]
fn dos_time_date(dos_date: u16, dos_time: u16) -> i64 {
    let year = (((dos_date & 0xfe00) >> 9) as i64) + 1980;
    let mon = ((dos_date & 0x01e0) >> 5) as i64;
    let day = (dos_date & 0x001f) as i64;
    let hour = ((dos_time & 0xf800) >> 11) as i64;
    let min = ((dos_time & 0x07e0) >> 5) as i64;
    let sec = ((dos_time & 0x001f) as i64) << 1;
    ym_d_hms_to_epoch(year, mon, day, hour, min, sec).unwrap_or(315_532_800)
}

#[cfg(all(unix, feature = "clock"))]
fn to_dos_time_date(when: i64) -> (u16, u16) {
    unsafe {
        let t = when as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return (0, (1 << 5) | 1);
        }
        let dos_time = (((tm.tm_hour as u16) << 11)
            | ((tm.tm_min as u16) << 5)
            | ((tm.tm_sec as u16) >> 1)) as u16;
        let dos_date = ((((tm.tm_year as i32 - 80) as u16) << 9)
            | (((tm.tm_mon as i32 + 1) as u16) << 5)
            | (tm.tm_mday as u16)) as u16;
        (dos_time, dos_date)
    }
}

#[cfg(not(all(unix, feature = "clock")))]
fn to_dos_time_date(when: i64) -> (u16, u16) {
    let (year, mon, day, hour, min, sec) = epoch_to_ymdhms(when);
    let dos_time = ((hour as u16) << 11) | ((min as u16) << 5) | ((sec as u16) >> 1);
    let dos_date =
        (((year.saturating_sub(1980) as u16) & 0x7f) << 9) | (((mon as u16) & 0xf) << 5) | (day as u16 & 0x1f);
    (dos_time, dos_date)
}

// Fallback civil-date helpers for non-unix / wasm builds.
pub(crate) type libc_tm = ();
fn tm_to_epoch(_tm: &libc_tm) -> i64 {
    0
}

#[allow(dead_code)]
fn ym_d_hms_to_epoch(year: i64, mon: i64, day: i64, hour: i64, min: i64, sec: i64) -> Option<i64> {
    // Days from civil algorithm (Howard Hinnant).
    let y = if mon <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (mon + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hour * 3600 + min * 60 + sec)
}

#[allow(dead_code)]
fn epoch_to_ymdhms(when: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = when.div_euclid(86400);
    let rem = when.rem_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

// ── ZipCrypto ───────────────────────────────────────────────────────

fn crc_table() -> &'static [u32; 256] {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
            *slot = c;
        }
        t
    })
}

fn crc32_update_byte(c: u32, b: u8) -> u32 {
    crc_table()[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8)
}

fn rotate_password_byte(byte: u8) -> u8 {
    const PWROT: [u8; 16] = [
        0x00, 0x80, 0x40, 0xC0, 0x20, 0xA0, 0x60, 0xE0, 0x10, 0x90, 0x50, 0xD0, 0x30, 0xB0,
        0x70, 0xF0,
    ];
    (byte & 0x0f) | PWROT[((byte >> 4) & 0x0f) as usize]
}

#[derive(Clone)]
struct ZipCrypto {
    keys: [u32; 3],
}

impl ZipCrypto {
    fn init(password: &[u8]) -> Self {
        let mut k = ZipCrypto {
            keys: [305_419_896, 591_751_049, 878_082_192],
        };
        for &b in password {
            k.update_keys(b);
        }
        k
    }
    fn decrypt_byte(&self) -> u8 {
        let temp = ((self.keys[2] & 0xffff) | 2) as u32;
        (((temp.wrapping_mul(temp ^ 1)) >> 8) & 0xff) as u8
    }
    fn update_keys(&mut self, c: u8) {
        self.keys[0] = crc32_update_byte(self.keys[0], c);
        self.keys[1] = self.keys[1].wrapping_add(self.keys[0] & 0xff);
        self.keys[1] = self.keys[1].wrapping_mul(134_775_813).wrapping_add(1);
        let keyshift = (self.keys[1] >> 24) as u8;
        self.keys[2] = crc32_update_byte(self.keys[2], keyshift);
    }
    fn zdecode(&mut self, c: u8) -> u8 {
        let t = self.decrypt_byte();
        let ch = c ^ t;
        self.update_keys(ch);
        ch
    }
    fn zencode(&mut self, c: u8) -> u8 {
        let t = self.decrypt_byte();
        self.update_keys(c);
        t ^ c
    }
}

// ── path normalization ──────────────────────────────────────────────

pub fn normalize_zipfs_path(path: &str) -> String {
    let rest = if let Some(r) = path.strip_prefix("//zipfs:") {
        r
    } else {
        path
    };
    let mut comps: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                comps.pop();
            }
            other => comps.push(other),
        }
    }
    if comps.is_empty() {
        "//zipfs:/".to_string()
    } else {
        format!("//zipfs:/{}", comps.join("/"))
    }
}

pub fn is_zipfs_path(path: &str) -> bool {
    path.starts_with("//zipfs:") || path.starts_with("//zipfs/")
}

/// `NormalizeMountPoint` (tclZipfs.c:1112).  Returns the normalized
/// `//zipfs:/...` mount point or the Tcl error text.
pub fn try_normalize_mountpoint(raw: &str) -> Result<String, String> {
    // UNC paths are invalid unless they are the zipfs volume itself.
    if raw.starts_with("//") && !raw.starts_with("//zipfs:") {
        return Err(format!("Invalid mount path \"{}\"", raw));
    }
    // `X:/...`, `X:...`, `\\...` (drive/UNC on Windows).
    if raw.as_bytes().len() >= 2
        && raw.as_bytes()[1] == b':'
        && raw.as_bytes()[0].is_ascii_alphabetic()
    {
        return Err(format!("Invalid mount path \"{}\"", raw));
    }
    if raw.starts_with("\\\\") {
        return Err(format!("Invalid mount path \"{}\"", raw));
    }
    let joined = if raw.starts_with("//zipfs:") {
        raw.to_string()
    } else {
        let trimmed = raw.trim_start_matches('/');
        if trimmed.is_empty() {
            "//zipfs:/".to_string()
        } else {
            format!("//zipfs:/{}", trimmed)
        }
    };
    Ok(normalize_zipfs_path(&joined))
}

/// Lenient variant used by canonical/find.
pub fn normalize_mountpoint(root: &str) -> String {
    try_normalize_mountpoint(root).unwrap_or_else(|_| normalize_zipfs_path(root))
}

/// `MapPathToZipfs` (tclZipfs.c:1200).
pub fn map_path_to_zipfs(mountpoint: &str, path: &str) -> String {
    let mp = normalize_zipfs_path(mountpoint);
    if path.starts_with("//zipfs:") {
        return normalize_zipfs_path(path);
    }
    let mut p = path;
    // Strip Windows drive letter on unix as Tcl's C:/foo check does.
    if p.as_bytes().len() >= 2 && p.as_bytes()[1] == b':' {
        p = &p[2..];
    }
    let p = p.trim_start_matches('/');
    if p.is_empty() {
        mp
    } else if mp == "//zipfs:/" {
        normalize_zipfs_path(&format!("//zipfs:/{}", p))
    } else {
        normalize_zipfs_path(&format!("{}/{}", mp, p))
    }
}

// ── ZIP parsing & archive model ─────────────────────────────────────

#[derive(Clone)]
pub struct ZipEntryData {
    pub name: String,
    pub mount_id: u64,
    pub is_dir: bool,
    pub is_vol_prefix: bool,
    pub offset: i64,
    pub size: i64,
    pub comp_size: i64,
    pub method: u16,
    pub crc32: u32,
    pub mtime: i64,
    pub encrypted: bool,
    /// Written/in-memory content.  When Some, reading returns this directly.
    pub data: Option<Vec<u8>>,
}

#[derive(Clone)]
struct Mount {
    id: u64,
    mount_point: String,
    target: String,
    data: Arc<Vec<u8>>,
    /// [len, rotated-reversed password bytes...]
    pass_buf: Vec<u8>,
    pass_offset: usize,
    base_offset: usize,
    directory_offset: usize,
    num_open: usize,
}

#[derive(Clone, Default)]
pub struct ZipFsState {
    entries: BTreeMap<String, ZipEntryData>,
    mounts: Vec<Mount>,
    next_id: u64,
}

#[derive(Clone)]
pub struct ZipFs {
    inner: Arc<Mutex<ZipFsState>>,
}

impl Default for ZipFs {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(ZipFsState::default())),
        }
    }
}

#[derive(Clone)]
pub struct ZipStat {
    pub is_dir: bool,
    pub is_vol_prefix: bool,
    pub size: i64,
    pub comp_size: i64,
    pub offset: i64,
    pub crc32: u32,
    pub mtime: i64,
    pub archive: String,
    pub mount: String,
    pub synthetic: bool,
}

impl ZipFs {
    fn lock(&self) -> MutexGuard<'_, ZipFsState> {
        lock(&self.inner)
    }

    pub fn snapshot(&self) -> ZipFs {
        ZipFs {
            inner: Arc::new(Mutex::new(self.lock().clone())),
        }
    }

    pub fn exists(&self, path: &str) -> bool {
        let s = self.lock();
        s.exists(path)
    }

    pub fn is_dir(&self, path: &str) -> bool {
        let s = self.lock();
        s.is_dir(path)
    }

    pub fn stat(&self, path: &str) -> Option<ZipStat> {
        let s = self.lock();
        s.stat(path)
    }

    pub fn stat_paths(&self, path: &str) -> Option<ZipStat> {
        self.stat(path)
    }

    pub fn get_entry(&self, path: &str) -> Option<ZipEntryData> {
        self.lock().entries.get(path).cloned()
    }

    pub fn list_all(&self) -> Vec<String> {
        self.lock().entries.keys().cloned().collect()
    }

    pub fn info(&self, path: &str) -> Option<(String, i64, i64, i64)> {
        let s = self.lock();
        let e = s.entries.get(path)?;
        let target = s
            .mounts
            .iter()
            .find(|m| m.id == e.mount_id)
            .map(|m| m.target.clone())
            .unwrap_or_default();
        Some((target, e.size, e.comp_size, e.offset))
    }

    pub fn mount_pairs(&self) -> Vec<(String, String)> {
        let s = self.lock();
        s.mounts
            .iter()
            .map(|m| (m.mount_point.clone(), m.target.clone()))
            .collect()
    }

    pub fn mount_target(&self, mountpoint: &str) -> String {
        let Ok(norm) = try_normalize_mountpoint(mountpoint) else {
            return String::new();
        };
        let s = self.lock();
        s.mounts
            .iter()
            .find(|m| m.mount_point == norm)
            .map(|m| m.target.clone())
            .unwrap_or_default()
    }

    pub fn is_mounted(&self, mountpoint: &str) -> bool {
        let Ok(norm) = try_normalize_mountpoint(mountpoint) else {
            return false;
        };
        self.lock().mounts.iter().any(|m| m.mount_point == norm)
    }

    pub fn unmount(&self, mountpoint: &str) -> Result<(), String> {
        let norm = try_normalize_mountpoint(mountpoint)?;
        let mut s = self.lock();
        let Some(pos) = s.mounts.iter().position(|m| m.mount_point == norm) else {
            return Ok(());
        };
        if s.mounts[pos].num_open > 0 {
            return Err("filesystem is busy".to_string());
        }
        let id = s.mounts[pos].id;
        s.mounts.remove(pos);
        s.entries.retain(|_, e| e.mount_id != id);
        Ok(())
    }

    pub fn mount_archive(
        &self,
        data: Vec<u8>,
        mountpoint: &str,
        target: &str,
        password: Option<&str>,
        need_zip: bool,
    ) -> Result<String, String> {
        let mp = try_normalize_mountpoint(mountpoint)?;
        let parsed = parse_archive(&data, need_zip, password)?;
        let mut s = self.lock();
        if let Some(existing) = s.mounts.iter().find(|m| m.mount_point == mp) {
            return Err(format!("{} is already mounted on {}", existing.target, mp));
        }
        let id = s.next_id;
        s.next_id += 1;
        let mount = Mount {
            id,
            mount_point: mp.clone(),
            target: target.to_string(),
            data: Arc::new(data),
            pass_buf: parsed.pass_buf.clone(),
            pass_offset: parsed.pass_offset,
            base_offset: parsed.base_offset,
            directory_offset: parsed.directory_offset,
            num_open: 0,
        };
        s.catalog(parsed, mount);
        Ok(mp)
    }

    pub fn mount_buffer(
        &self,
        data: Vec<u8>,
        mountpoint: &str,
        password: Option<&str>,
    ) -> Result<String, String> {
        if data.len() <= 22 || data.len() - 22 > 64 * 1024 * 1024 - 22 {
            return Err("illegal file size".to_string());
        }
        self.mount_archive(data, mountpoint, "Memory Buffer", password, true)
    }

    pub fn mount_tree(
        &mut self,
        root: &str,
        files: std::rc::Rc<BTreeMap<String, &'static [u8]>>,
    ) {
        let norm = normalize_mountpoint(root);
        let mut s = self.lock();
        if s.mounts.iter().any(|m| m.mount_point == norm) {
            return;
        }
        let id = s.next_id;
        s.next_id += 1;
        let now = now_secs();
        let target = norm.clone();
        let mount = Mount {
            id,
            mount_point: norm.clone(),
            target,
            data: Arc::new(Vec::new()),
            pass_buf: Vec::new(),
            pass_offset: 0,
            base_offset: 0,
            directory_offset: 0,
            num_open: 0,
        };
        s.mounts.push(mount);
        if !s.entries.contains_key(&norm) {
            s.entries.insert(
                norm.clone(),
                ZipEntryData {
                    name: norm.clone(),
                    mount_id: id,
                    is_dir: true,
                    is_vol_prefix: false,
                    offset: 0,
                    size: 0,
                    comp_size: 0,
                    method: 0,
                    crc32: 0,
                    mtime: now,
                    encrypted: false,
                    data: None,
                },
            );
        }
        for (k, bytes) in files.iter() {
            let full = if norm == "//zipfs:/" {
                normalize_zipfs_path(&format!("//zipfs:/{}", k.trim_start_matches('/')))
            } else {
                normalize_zipfs_path(&format!("{}/{}", norm, k.trim_start_matches('/')))
            };
            if !s.entries.contains_key(&full) {
                s.entries.insert(
                    full.clone(),
                    ZipEntryData {
                        name: full.clone(),
                        mount_id: id,
                        is_dir: false,
                        is_vol_prefix: false,
                        offset: 0,
                        size: bytes.len() as i64,
                        comp_size: bytes.len() as i64,
                        method: 0,
                        crc32: 0,
                        mtime: now,
                        encrypted: false,
                        data: Some(bytes.to_vec()),
                    },
                );
            }
            // Implicit parent directories.
            let mut parent = full.as_str();
            while let Some(idx) = parent.rfind('/') {
                if idx <= 9 {
                    break;
                }
                parent = &parent[..idx];
                if s.entries.contains_key(parent) {
                    break;
                }
                let name = parent.to_string();
                s.entries.insert(
                    name.clone(),
                    ZipEntryData {
                        name,
                        mount_id: id,
                        is_dir: true,
                        is_vol_prefix: false,
                        offset: 0,
                        size: 0,
                        comp_size: 0,
                        method: 0,
                        crc32: 0,
                        mtime: now,
                        encrypted: false,
                        data: None,
                    },
                );
            }
        }
    }

    pub fn mount_tree_target(
        &mut self,
        root: &str,
        files: std::rc::Rc<BTreeMap<String, &'static [u8]>>,
        _target: &str,
    ) {
        self.mount_tree(root, files);
    }

    /// All candidate paths (entries + mount ancestor dirs) with dir flag for
    /// globbing a directory `base` against slash-separated pattern segments.
    pub fn glob_match(
        &self,
        base: &str,
        pat_segs: &[String],
        allow_dir: bool,
        allow_file: bool,
    ) -> Vec<(String, bool)> {
        let s = self.lock();
        let mut cands: BTreeSet<String> = BTreeSet::new();
        for k in s.entries.keys() {
            cands.insert(k.clone());
        }
        for m in &s.mounts {
            // ancestors of mount point (excluding root itself)
            let rest = m.mount_point.strip_prefix("//zipfs:/").unwrap_or("");
            let segs: Vec<&str> = rest.split('/').filter(|x| !x.is_empty()).collect();
            let mut acc = String::from("//zipfs:");
            for seg in &segs[..segs.len().saturating_sub(1)] {
                acc.push('/');
                acc.push_str(seg);
                cands.insert(acc.clone());
            }
        }
        let mut out = Vec::new();
        for p in cands {
            let rel = if base == "//zipfs:/" {
                match p.strip_prefix("//zipfs:/") {
                    Some(r) if !r.is_empty() => r,
                    _ => continue,
                }
            } else if p == base {
                continue;
            } else {
                match p.strip_prefix(base).and_then(|r| r.strip_prefix('/')) {
                    Some(r) if !r.is_empty() => r,
                    _ => continue,
                }
            };
            let segs: Vec<&str> = rel.split('/').collect();
            if segs.len() != pat_segs.len() {
                continue;
            }
            if !segs
                .iter()
                .zip(pat_segs.iter())
                .all(|(s, pat)| crate::interp::util::glob_match(pat, s))
            {
                continue;
            }
            let is_dir = s
                .entries
                .get(&p)
                .map(|e| e.is_dir)
                .unwrap_or(true);
            if (is_dir && allow_dir) || (!is_dir && allow_file) {
                out.push((p, is_dir));
            }
        }
        out
    }

    pub fn has_mount_ancestor(&self, path: &str) -> bool {
        self.lock().contains_mount_point(path)
    }

    /// Read full contents of a virtual file with open-time validation.
    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let norm = normalize_zipfs_path(path);
        let s = self.lock();
        let Some(e) = s.entries.get(&norm) else {
            return Err(format!(
                "file \"{}\" not found: no such file or directory",
                norm
            ));
        };
        decode_entry(&s, e)
    }

    pub fn read_file_simple(&self, path: &str) -> Result<Vec<u8>, String> {
        self.read_file(path)
    }

    /// Write into an existing entry (file copy -force).
    pub fn overwrite_entry(&self, path: &str, bytes: Vec<u8>) -> Result<(), String> {
        let norm = normalize_zipfs_path(path);
        let mut s = self.lock();
        let Some(e) = s.entries.get_mut(&norm) else {
            return Err("operation not supported".to_string());
        };
        let len = bytes.len() as i64;
        e.data = Some(bytes);
        e.size = len;
        e.comp_size = len;
        e.method = 0;
        e.crc32 = 0;
        e.offset = 0;
        e.encrypted = false;
        e.is_dir = false;
        e.is_vol_prefix = false;
        e.mtime = now_secs();
        Ok(())
    }

    /// Entries strictly under a directory (recursive), sorted by path.
    pub fn entries_under(&self, path: &str) -> Vec<(String, bool)> {
        let norm = normalize_zipfs_path(path);
        let prefix = if norm == "//zipfs:/" {
            norm.clone()
        } else {
            format!("{}/", norm)
        };
        let s = self.lock();
        let mut out: Vec<(String, bool)> = s
            .entries
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, e)| (k.clone(), e.is_dir))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Open a Tcl channel on a virtual file/archive member.
    pub fn open_channel(
        &self,
        path: &str,
        mode: &str,
        wrmax: i64,
    ) -> Result<Box<dyn crate::channel::Channel>, String> {
        let norm = normalize_zipfs_path(path);
        let mut readable = false;
        let mut writable = false;
        let mut trunc = false;
        let mut append_initial = false;
        let mut append_every = false;
        let m = mode.to_ascii_lowercase();
        let m = m.trim_end_matches(|c| c == 'b' || c == 't');
        let plus = m.contains('+');
        match m.chars().next().unwrap_or('r') {
            'r' => {
                readable = true;
                writable = plus;
            }
            'w' => {
                writable = true;
                trunc = true;
                readable = plus;
            }
            'a' => {
                writable = true;
                append_initial = true;
                append_every = !plus;
                readable = plus;
            }
            _ => return Err(format!("invalid access mode \"{}\"", mode)),
        }
        if writable && wrmax <= 0 {
            return Err("writes not permitted: permission denied".to_string());
        }
        let mut s = self.lock();
        let Some(e) = s.entries.get(&norm).cloned() else {
            return Err(if writable {
                format!("file \"{}\" not created: operation not supported", norm)
            } else {
                format!("file \"{}\" not found: no such file or directory", norm)
            });
        };
        let mount_idx = s.mounts.iter().position(|m| m.id == e.mount_id);
        let (archive_len, pass_buf, base_offset) = match mount_idx {
            Some(i) => (
                s.mounts[i].data.len(),
                s.mounts[i].pass_buf.clone(),
                s.mounts[i].base_offset,
            ),
            None => (0, Vec::new(), 0),
        };
        if e.size < 0 || e.comp_size < 0 || (e.data.is_none() && e.offset >= 0 && e.offset as usize >= archive_len && archive_len > 0 && !e.is_vol_prefix) {
            return Err("file size error (may be zip64)".to_string());
        }
        if e.data.is_none() && e.size < 0 || e.comp_size < 0 {
            return Err("file size error (may be zip64)".to_string());
        }
        if writable && e.is_dir {
            return Err("unsupported file type: is a directory".to_string());
        }
        if e.method != 0 && e.method != 8 {
            return Err("unsupported compression method".to_string());
        }
        if writable {
            if !trunc && e.data.is_none() && e.size > wrmax {
                return Err("file size exceeds max writable: file too large".to_string());
            }
            if e.encrypted {
                if e.comp_size < 12 {
                    return Err("decryption failed: truncated decryption header".to_string());
                }
                if pass_buf.first().copied().unwrap_or(0) == 0 {
                    return Err("decryption failed - no password provided".to_string());
                }
                if trunc {
                    validate_crypt_header(&e, &s, &pass_buf)?;
                }
            }
            let mut data = if trunc {
                Vec::new()
            } else if let Some(d) = &e.data {
                d.clone()
            } else {
                decode_entry(&s, &e)?
            };
            if trunc {
                data.clear();
            }
            let num_bytes = data.len();
            let cursor = if append_initial { num_bytes } else { 0 };
            let chan = ZipChannel {
                state: Arc::clone(&self.inner),
                entry_name: norm,
                mount_id: e.mount_id,
                data,
                cursor,
                num_bytes,
                max_write: wrmax,
                readable,
                writable: true,
                append_every,
                done: false,
                at_eof: false,
                is_dir: false,
                is_vol_prefix: false,
            };
            if let Some(i) = mount_idx {
                s.mounts[i].num_open += 1;
            }
            return Ok(Box::new(chan));
        }
        // read-only open
        let mut data;
        let mut is_vol_prefix = false;
        if e.is_vol_prefix {
            let base = base_offset.min(archive_len);
            data = if let Some(mi) = mount_idx {
                s.mounts[mi].data[..base].to_vec()
            } else {
                Vec::new()
            };
            is_vol_prefix = true;
        } else if e.is_dir {
            data = Vec::new();
        } else {
            data = decode_entry(&s, &e)?;
        }
        let num_bytes = data.len();
        if e.is_dir && !is_vol_prefix {
            // Keep directory open semantics simple: reads fail later.
        }
        let chan = ZipChannel {
            state: Arc::clone(&self.inner),
            entry_name: norm,
            mount_id: e.mount_id,
            data: std::mem::take(&mut data),
            cursor: 0,
            num_bytes,
            max_write: wrmax,
            readable: true,
            writable: false,
            append_every: false,
            done: false,
            at_eof: false,
            is_dir: e.is_dir,
            is_vol_prefix,
        };
        if let Some(i) = mount_idx {
            s.mounts[i].num_open += 1;
        }
        Ok(Box::new(chan))
    }
}

impl ZipFsState {
    fn exists(&self, path: &str) -> bool {
        self.entries.contains_key(path) || self.contains_mount_point(path)
    }
    fn is_dir(&self, path: &str) -> bool {
        if let Some(e) = self.entries.get(path) {
            return e.is_dir;
        }
        self.contains_mount_point(path)
    }
    fn contains_mount_point(&self, path: &str) -> bool {
        if self.mounts.is_empty() {
            return false;
        }
        let pb = path.as_bytes();
        for m in &self.mounts {
            let mb = m.mount_point.as_bytes();
            if mb.len() >= pb.len() && mb.starts_with(pb) {
                let boundary = pb.len() == mb.len()
                    || mb[pb.len()] == b'/'
                    || pb.len() == 9
                    || pb.len() == 0;
                if boundary {
                    return true;
                }
            }
        }
        false
    }
    fn stat(&self, path: &str) -> Option<ZipStat> {
        if let Some(e) = self.entries.get(path) {
            let m = self.mounts.iter().find(|m| m.id == e.mount_id);
            return Some(ZipStat {
                is_dir: e.is_dir,
                is_vol_prefix: e.is_vol_prefix,
                size: e.size,
                comp_size: e.comp_size,
                offset: e.offset,
                crc32: e.crc32,
                mtime: e.mtime,
                archive: m.map(|m| m.target.clone()).unwrap_or_default(),
                mount: m.map(|m| m.mount_point.clone()).unwrap_or_default(),
                synthetic: false,
            });
        }
        if self.contains_mount_point(path) {
            return Some(ZipStat {
                is_dir: true,
                is_vol_prefix: false,
                size: 0,
                comp_size: 0,
                offset: 0,
                crc32: 0,
                mtime: now_secs(),
                archive: String::new(),
                mount: String::new(),
                synthetic: true,
            });
        }
        None
    }

    fn catalog(&mut self, parsed: ParsedArchive, mount: Mount) {
        let mp = mount.mount_point.clone();
        let id = mount.id;
        let archive = Arc::clone(&mount.data);
        let mut names_in_archive = BTreeSet::new();
        // Insert mount point root entry if not already present.
        if !self.entries.contains_key(&mp) {
            self.entries.insert(
                mp.clone(),
                ZipEntryData {
                    name: mp.clone(),
                    mount_id: id,
                    is_dir: true,
                    is_vol_prefix: parsed.base_offset != 0,
                    offset: parsed.base_offset as i64,
                    size: 0,
                    comp_size: 0,
                    method: 0,
                    crc32: 0,
                    mtime: now_secs(),
                    encrypted: false,
                    data: None,
                },
            );
        }
        self.mounts.push(mount);
        let _ = archive;
        for ent in parsed.entries {
            let full = map_path_to_zipfs(&mp, &ent.path);
            if !names_in_archive.insert(full.clone()) {
                continue;
            }
            if self.entries.contains_key(&full) {
                continue;
            }
            let depth = full.matches('/').count();
            self.entries.insert(
                full.clone(),
                ZipEntryData {
                    name: full.clone(),
                    mount_id: id,
                    is_dir: ent.is_dir,
                    is_vol_prefix: false,
                    offset: ent.offset as i64,
                    size: ent.size,
                    comp_size: ent.comp_size,
                    method: ent.method,
                    crc32: ent.crc32,
                    mtime: ent.mtime,
                    encrypted: ent.encrypted,
                    data: None,
                },
            );
            // Implicit directories.
            if !ent.is_dir && depth > 3 {
                let mut p = full.as_str();
                while let Some(idx) = p.rfind('/') {
                    if idx <= 9 {
                        break;
                    }
                    p = &p[..idx];
                    if self.entries.contains_key(p) {
                        break;
                    }
                    let name = p.to_string();
                    self.entries.insert(
                        name.clone(),
                        ZipEntryData {
                            name,
                            mount_id: id,
                            is_dir: true,
                            is_vol_prefix: false,
                            offset: ent.offset as i64,
                            size: 0,
                            comp_size: 0,
                            method: 0,
                            crc32: 0,
                            mtime: ent.mtime,
                            encrypted: false,
                            data: None,
                        },
                    );
                }
            }
        }
    }
}

struct ParsedEntry {
    path: String,
    is_dir: bool,
    offset: usize,
    size: i64,
    comp_size: i64,
    method: u16,
    crc32: u32,
    mtime: i64,
    encrypted: bool,
}

struct ParsedArchive {
    base_offset: usize,
    pass_offset: usize,
    directory_offset: usize,
    pass_buf: Vec<u8>,
    entries: Vec<ParsedEntry>,
}

fn cp437_decode(bytes: &[u8]) -> String {
    const HIGH: [u16; 128] = [
        199, 252, 233, 226, 228, 224, 229, 231, 234, 235, 232, 239, 238, 236, 196, 197, 201,
        230, 198, 244, 246, 242, 251, 249, 255, 214, 220, 162, 163, 165, 8359, 402, 225, 237,
        243, 250, 241, 209, 170, 186, 191, 8976, 172, 189, 188, 161, 171, 187, 9617, 9618,
        9619, 9474, 9508, 9569, 9570, 9558, 9557, 9571, 9553, 9559, 9565, 9564, 9563, 9488,
        9492, 9524, 9516, 9500, 9472, 9532, 9566, 9567, 9562, 9556, 9577, 9574, 9568, 9552,
        9580, 9575, 9576, 9572, 9573, 9561, 9560, 9554, 9555, 9579, 9578, 9496, 9484, 9608,
        9604, 9612, 9616, 9600, 945, 223, 915, 960, 931, 963, 181, 964, 934, 920, 937, 948,
        8734, 966, 949, 8745, 8801, 177, 8805, 8804, 8992, 8993, 247, 8776, 176, 8729, 183,
        8730, 8319, 178, 9632, 160,
    ];
    let mut out = String::new();
    for &b in bytes {
        if b < 128 {
            out.push(b as char);
        } else {
            out.push(char::from_u32(HIGH[(b - 128) as usize] as u32).unwrap_or('\u{FFFD}'));
        }
    }
    out
}

fn decode_name(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => cp437_decode(bytes),
    }
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let mut i = data.len() - 22;
    loop {
        if u32le(data, i) == 0x0605_4b50 {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

fn parsed_archive_find_toc(
    data: &[u8],
    need_zip: bool,
) -> Result<(usize, usize, usize, usize, usize, Vec<u8>), String> {
    // returns (base_offset, pass_offset, dir_offset, num_files, has_zip, pass_buf)
    let eocd = match find_eocd(data) {
        Some(e) => e,
        None => {
            if !need_zip {
                return Ok((data.len(), data.len(), data.len(), 0, 0, Vec::new()));
            }
            return Err("archive directory end signature not found".to_string());
        }
    };
    let num_files = u16le(data, eocd + 8) as usize;
    if num_files == 0 {
        if !need_zip {
            return Ok((data.len(), data.len(), data.len(), 0, 0, Vec::new()));
        }
        return Err("empty archive".to_string());
    }
    let cdir_size = u32le(data, eocd + 12) as usize;
    let cdir_offset = u32le(data, eocd + 16) as usize;
    if !(cdir_offset <= eocd && cdir_size <= eocd - cdir_offset) {
        if !need_zip {
            return Ok((data.len(), data.len(), data.len(), 0, 0, Vec::new()));
        }
        return Err("archive directory truncated".to_string());
    }
    let base_offset = if eocd - cdir_size > cdir_offset {
        eocd - cdir_size - cdir_offset
    } else {
        0
    };
    let pass_off0 = base_offset;
    let dir_offset = cdir_offset + base_offset;
    let dir_size = cdir_size;
    let cdir_start = eocd - cdir_size;
    let mut dir_entry = cdir_start;
    let mut minoff = data.len();
    for _ in 0..num_files {
        if dir_entry + 46 > cdir_start + dir_size {
            return Err("truncated directory".to_string());
        }
        if u32le(data, dir_entry) != 0x0201_4b50 {
            return Err("wrong header signature".to_string());
        }
        let pathlen = u16le(data, dir_entry + 28) as usize;
        let extra = u16le(data, dir_entry + 30) as usize;
        let comlen = u16le(data, dir_entry + 32) as usize;
        let localhdr_off = u32le(data, dir_entry + 42) as usize;
        let local_abs = base_offset.saturating_add(localhdr_off);
        if cdir_start < 30
            || local_abs > cdir_start - 30
            || local_abs + 4 > data.len()
            || u32le(data, local_abs) != 0x0403_4b50
        {
            return Err("Failed to find local header".to_string());
        }
        if localhdr_off < minoff {
            minoff = localhdr_off;
        }
        dir_entry += 46 + pathlen + comlen + extra;
    }
    if dir_entry < cdir_start + dir_size {
        return Err("short file count".to_string());
    }
    let pass_offset0 = minoff + base_offset;
    let mut pass_offset = pass_offset0;
    let mut pass_buf = Vec::new();
    if pass_offset >= 6
        && pass_offset - 4 > 0
        && pass_offset - 4 + 4 <= data.len()
        && u32le(data, pass_offset - 4) == 0x5a5a_4b50
    {
        let i = data[pass_offset - 5] as usize;
        if pass_offset >= 5 + i {
            let pass_start = pass_offset - 5 - i;
            if pass_start + i < data.len() {
                pass_buf.push(i as u8);
                pass_buf.extend_from_slice(&data[pass_start..pass_start + i]);
                pass_offset = if i != 0 { pass_offset - 5 - i } else { pass_offset };
            }
        }
    }
    let _ = pass_off0;
    Ok((
        base_offset,
        pass_offset,
        dir_offset,
        num_files,
        dir_size,
        {
            let mut v = pass_buf;
            if v.is_empty() {
                v.clear();
            }
            v
        },
    ))
}

fn parse_archive(
    data: &[u8],
    need_zip: bool,
    password: Option<&str>,
) -> Result<ParsedArchive, String> {
    let (base_offset, pass_offset, dir_offset, num_files, _dir_size, mut pass_buf) =
        parsed_archive_find_toc(data, need_zip)?;
    if !need_zip && num_files == 0 {
        return Ok(ParsedArchive {
            base_offset,
            pass_offset,
            directory_offset: dir_offset,
            pass_buf,
            entries: Vec::new(),
        });
    }
    if need_zip {
        if let Some(pw) = password {
            let pwbytes = pw.as_bytes();
            if pwbytes.len() > 255 || pwbytes.contains(&0xff) {
                return Err("illegal password".to_string());
            }
            if !pwbytes.is_empty() && pass_buf.first().copied().unwrap_or(0) == 0 {
                let mut pb = Vec::with_capacity(1 + pwbytes.len());
                pb.push(pwbytes.len() as u8);
                for &b in pwbytes.iter().rev() {
                    pb.push(rotate_password_byte(b));
                }
                pass_buf = pb;
            }
        }
    }
    if need_zip
        && (base_offset >= data.len()
            || pass_offset >= data.len()
            || dir_offset >= data.len())
    {
        return Err("bad zip data".to_string());
    }
    let mut entries = Vec::new();
    if num_files > 0 && dir_offset < data.len() {
        let eocd = find_eocd(data).unwrap_or(data.len().saturating_sub(22));
        let cdir_size = if eocd >= data.len() - 22 {
            u32le(data, eocd + 12) as usize
        } else {
            0
        };
        let _ = cdir_size;
        // Walk central directory entries from dir_offset (== cdir_start + baseOffset).
        let mut q = dir_offset;
        for _ in 0..num_files {
            if q + 46 > data.len() {
                break;
            }
            if u32le(data, q) != 0x0201_4b50 {
                break;
            }
            let flags_c = u16le(data, q + 8);
            let method_c = u16le(data, q + 10);
            let mtime_c = u16le(data, q + 12);
            let mdate_c = u16le(data, q + 14);
            let crc_c = u32le(data, q + 16);
            let comp_c = u32le(data, q + 20);
            let uncomp_c = u32le(data, q + 24);
            let pathlen = u16le(data, q + 28) as usize;
            let extra = u16le(data, q + 30) as usize;
            let comlen = u16le(data, q + 32) as usize;
            let localhdr_off = u32le(data, q + 42) as usize;
            if q + 46 + pathlen + extra + comlen > data.len() {
                break;
            }
            let mut path = decode_name(&data[q + 46..q + 46 + pathlen]);
            let mut isdir = false;
            if path.ends_with('/') {
                path.pop();
                isdir = true;
            }
            if path == "." || path == ".." {
                q += 46 + pathlen + extra + comlen;
                continue;
            }
            let lq = base_offset.saturating_add(localhdr_off);
            if lq + 30 > data.len() {
                q += 46 + pathlen + extra + comlen;
                continue;
            }
            let lflags = u16le(data, lq + 6);
            let lmethod = u16le(data, lq + 8);
            let lmtime = u16le(data, lq + 10);
            let lmdate = u16le(data, lq + 12);
            let lcrc = u32le(data, lq + 14);
            let lcomp = u32le(data, lq + 18);
            let luncomp = u32le(data, lq + 22);
            let lpathlen = u16le(data, lq + 26) as usize;
            let lextra = u16le(data, lq + 28) as usize;
            let mut nbcompr = lcomp as i32 as i64;
            let gq = !isdir && lcomp == 0 && luncomp == 0 && lcrc == 0;
            let (crc, dos_time, dos_date, size, method) = if gq {
                nbcompr = comp_c as i32 as i64;
                (
                    crc_c,
                    mtime_c,
                    mdate_c,
                    uncomp_c as i32 as i64,
                    method_c,
                )
            } else {
                (
                    lcrc,
                    lmtime,
                    lmdate,
                    luncomp as i32 as i64,
                    lmethod,
                )
            };
            let offs = lq
                .saturating_add(30)
                .saturating_add(lpathlen)
                .saturating_add(lextra);
            if offs.saturating_add(nbcompr.max(0) as usize) > data.len() {
                q += 46 + pathlen + extra + comlen;
                continue;
            }
            let encrypted = (lflags & 1) != 0 && nbcompr > 12;
            let mtime = dos_time_date(dos_date, dos_time);
            entries.push(ParsedEntry {
                path,
                is_dir: isdir,
                offset: offs,
                size,
                comp_size: nbcompr,
                method,
                crc32: crc,
                mtime,
                encrypted,
            });
            let _ = flags_c;
            q += 46 + pathlen + extra + comlen;
        }
    }
    let _ = dir_offset;
    Ok(ParsedArchive {
        base_offset,
        pass_offset,
        directory_offset: dir_offset,
        pass_buf,
        entries,
    })
}

// ── entry decoding / channel ────────────────────────────────────────

fn is_crypt_header_valid(e: &ZipEntryData, crypt_header: &[u8; 12]) -> bool {
    let (dos_time, _) = to_dos_time_date(e.mtime);
    if crypt_header[11] == ((dos_time >> 8) & 0xff) as u8 {
        return true;
    }
    if e.crc32 != 0 {
        return crypt_header[11] == ((e.crc32 >> 24) & 0xff) as u8;
    }
    true
}

fn build_password_from_passbuf(pass_buf: &[u8]) -> Vec<u8> {
    let len = pass_buf.first().copied().unwrap_or(0) as usize;
    if len == 0 || pass_buf.len() < len + 1 {
        return Vec::new();
    }
    let mut pw = Vec::with_capacity(len);
    for i in 0..len {
        pw.push(rotate_password_byte(pass_buf[len - i]));
    }
    pw
}

fn keys_for_entry(e: &ZipEntryData, pass_buf: &[u8]) -> Result<ZipCrypto, String> {
    if pass_buf.first().copied().unwrap_or(0) == 0 {
        return Err("decryption failed - no password provided".to_string());
    }
    let pw = build_password_from_passbuf(pass_buf);
    Ok(ZipCrypto::init(&pw))
}

fn decode_zip_header(e: &ZipEntryData, pass_buf: &[u8], raw: &[u8]) -> Result<ZipCrypto, String> {
    if raw.len() < 12 {
        return Err("decryption failed: truncated decryption header".to_string());
    }
    let mut keys = keys_for_entry(e, pass_buf)?;
    let mut plain = [0u8; 12];
    for i in 0..12 {
        plain[i] = keys.zdecode(raw[i]);
    }
    if !is_crypt_header_valid(e, &plain) {
        return Err("invalid password".to_string());
    }
    Ok(keys)
}

fn validate_crypt_header(
    e: &ZipEntryData,
    s: &ZipFsState,
    pass_buf: &[u8],
) -> Result<(), String> {
    let Some(m) = s.mounts.iter().find(|m| m.id == e.mount_id) else {
        return Err("invalid password".to_string());
    };
    if e.offset < 0 || e.offset as usize + 12 > m.data.len() {
        return Err("decryption failed: truncated decryption header".to_string());
    }
    let raw = &m.data[e.offset as usize..e.offset as usize + 12];
    decode_zip_header(e, pass_buf, raw).map(|_| ())
}

fn decode_entry(s: &ZipFsState, e: &ZipEntryData) -> Result<Vec<u8>, String> {
    if let Some(d) = &e.data {
        return Ok(d.clone());
    }
    let Some(m) = s.mounts.iter().find(|m| m.id == e.mount_id) else {
        return Err("bad zip data".to_string());
    };
    if e.is_dir {
        return Ok(Vec::new());
    }
    if e.size < 0 || e.comp_size < 0 {
        return Err("file size error (may be zip64)".to_string());
    }
    if e.method != 0 && e.method != 8 {
        return Err("unsupported compression method".to_string());
    }
    let offs = if e.offset < 0 { return Err("bad zip data".to_string()); } else { e.offset as usize };
    if offs >= m.data.len() {
        return Err("file size error (may be zip64)".to_string());
    }
    let comp_size = e.comp_size as usize;
    let end = offs.saturating_add(comp_size);
    if end > m.data.len() {
        return Err("decompression error".to_string());
    }
    let raw = &m.data[offs..end];
    let mut out: Vec<u8>;
    if e.encrypted {
        if raw.len() < 12 {
            return Err("decryption failed: truncated decryption header".to_string());
        }
        let mut keys = decode_zip_header(e, &m.pass_buf, raw)?;
        if e.method == 8 {
            let mut dec = Vec::with_capacity(raw.len() - 12);
            for &b in &raw[12..] {
                dec.push(keys.zdecode(b));
            }
            out = miniz_oxide::inflate::decompress_to_vec(&dec)
                .map_err(|_| "decompression error".to_string())?;
            if out.len() as i64 != e.size {
                return Err("decompression error".to_string());
            }
        } else {
            if comp_size <= 12 || (comp_size - 12) != e.size as usize {
                return Err("decompression error".to_string());
            }
            out = Vec::with_capacity(comp_size - 12);
            for &b in &raw[12..] {
                out.push(keys.zdecode(b));
            }
        }
    } else if e.method == 8 {
        if comp_size == 0 && e.size == 0 {
            out = Vec::new();
        } else {
            out = miniz_oxide::inflate::decompress_to_vec(raw)
                .map_err(|_| "decompression error".to_string())?;
            if out.len() as i64 != e.size {
                return Err("decompression error".to_string());
            }
        }
    } else {
        let size = e.size as usize;
        if size > raw.len() {
            return Err("decompression error".to_string());
        }
        out = raw[..size].to_vec();
    }
    if e.crc32 != 0 {
        let c = crc32(&out, 0);
        if c != e.crc32 {
            return Err("invalid CRC".to_string());
        }
    }
    Ok(out)
}

pub struct ZipChannel {
    state: Arc<Mutex<ZipFsState>>,
    entry_name: String,
    mount_id: u64,
    data: Vec<u8>,
    cursor: usize,
    num_bytes: usize,
    max_write: i64,
    readable: bool,
    writable: bool,
    append_every: bool,
    done: bool,
    at_eof: bool,
    is_dir: bool,
    is_vol_prefix: bool,
}

impl ZipChannel {
    fn write_commit(&mut self) {
        if !self.writable || self.done {
            return;
        }
        self.done = true;
        let mut s = lock(&self.state);
        if let Some(e) = s.entries.get_mut(&self.entry_name) {
            let mut data = std::mem::take(&mut self.data);
            data.truncate(self.num_bytes);
            let len = data.len() as i64;
            e.data = Some(data);
            e.size = len;
            e.comp_size = len;
            e.method = 0;
            e.crc32 = 0;
            e.mtime = now_secs();
            e.encrypted = false;
            e.is_dir = false;
            e.is_vol_prefix = false;
            e.offset = 0;
        }
    }
    fn release(&mut self) {
        if let Some(m) = lock(&self.state).mounts.iter_mut().find(|m| m.id == self.mount_id) {
            if m.num_open > 0 {
                m.num_open -= 1;
            }
        }
    }
}

impl crate::channel::Channel for ZipChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.is_dir && !self.is_vol_prefix {
            return Err(io::Error::from_raw_os_error(21));
        }
        if self.cursor >= self.num_bytes {
            self.at_eof = true;
            return Ok(0);
        }
        let n = buf.len().min(self.num_bytes - self.cursor);
        let end = self.cursor + n;
        if end <= self.data.len() {
            buf[..n].copy_from_slice(&self.data[self.cursor..end]);
        } else {
            buf[..n].fill(0);
        }
        self.cursor = end;
        if self.cursor >= self.num_bytes {
            self.at_eof = true;
        }
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        if self.is_dir && !self.is_vol_prefix {
            return Err(io::Error::from_raw_os_error(21));
        }
        if self.cursor >= self.num_bytes {
            self.at_eof = true;
            return Ok(None);
        }
        let rest_end = self.num_bytes.min(self.data.len());
        let rest = &self.data[self.cursor..rest_end];
        let nl = rest.iter().position(|&b| b == b'\n');
        let (line, consumed) = match nl {
            Some(i) => (&rest[..i], i + 1),
            None => (rest, rest.len()),
        };
        self.cursor += consumed;
        if self.cursor >= self.num_bytes {
            self.at_eof = true;
        }
        let mut s = String::from_utf8_lossy(line).to_string();
        if s.ends_with('\r') {
            s.pop();
        }
        Ok(Some(s))
    }
    fn read_all(&mut self) -> io::Result<String> {
        if self.is_dir && !self.is_vol_prefix {
            return Err(io::Error::from_raw_os_error(21));
        }
        if self.cursor >= self.num_bytes {
            self.at_eof = true;
            return Ok(String::new());
        }
        let end = self.num_bytes.min(self.data.len());
        let s = String::from_utf8_lossy(&self.data[self.cursor..end]).to_string();
        self.cursor = self.num_bytes;
        self.at_eof = true;
        Ok(s)
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "channel wasn't opened for writing",
            ));
        }
        if data.is_empty() {
            return Ok(0);
        }
        if self.append_every {
            self.cursor = self.num_bytes;
        }
        let end = self.cursor.saturating_add(data.len());
        if end as i64 > self.max_write {
            return Err(io::Error::new(io::ErrorKind::Other, "file too large"));
        }
        if end > self.data.len() {
            self.data.resize(end, 0);
        }
        self.data[self.cursor..end].copy_from_slice(data);
        self.cursor = end;
        if self.cursor > self.num_bytes {
            self.num_bytes = self.cursor;
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        if self.is_dir && !self.is_vol_prefix {
            return Err(io::Error::from_raw_os_error(22));
        }
        let end = if self.is_vol_prefix { self.num_bytes } else { self.num_bytes };
        let pos = match whence {
            io::SeekFrom::Start(o) => o as i128,
            io::SeekFrom::End(o) => end as i128 + o as i128,
            io::SeekFrom::Current(o) => self.cursor as i128 + o as i128,
        };
        if pos < 0 {
            return Err(io::Error::from_raw_os_error(22));
        }
        if self.writable {
            if pos > self.max_write as i128 {
                return Err(io::Error::from_raw_os_error(22));
            }
            let p = pos as usize;
            if p > self.num_bytes {
                self.num_bytes = p;
                if self.num_bytes > self.data.len() {
                    self.data.resize(self.num_bytes, 0);
                }
            }
            self.cursor = p;
            self.at_eof = false;
        } else {
            if pos > end as i128 {
                return Err(io::Error::from_raw_os_error(22));
            }
            self.cursor = pos as usize;
            self.at_eof = self.cursor >= end;
        }
        Ok(self.cursor as u64)
    }
    fn tell(&mut self) -> io::Result<u64> {
        Ok(self.cursor as u64)
    }
    fn eof(&self) -> bool {
        self.at_eof
    }
    fn set_at_eof(&mut self) {
        self.at_eof = true;
    }
    fn close(mut self: Box<Self>) -> io::Result<()> {
        self.write_commit();
        self.release();
        Ok(())
    }
    fn close_at_exit(mut self: Box<Self>) -> io::Result<()> {
        self.write_commit();
        self.release();
        Ok(())
    }
    fn is_readable(&self) -> bool {
        self.readable
    }
    fn is_writable(&self) -> bool {
        self.writable
    }
    fn channel_type(&self) -> &'static str {
        "zipfs"
    }
    fn set_length(&mut self, len: u64) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not writable"));
        }
        if len as i64 > self.max_write {
            return Err(io::Error::new(io::ErrorKind::Other, "file too large"));
        }
        let n = len as usize;
        if n > self.data.len() {
            self.data.resize(n, 0);
        }
        self.data.truncate(n);
        self.num_bytes = n;
        if self.cursor > n {
            self.cursor = n;
        }
        Ok(())
    }
}

// ── zip writing (mkzip / mkimg / lmkimg / lmkzip) ───────────────────

pub struct ZipAddSource {
    pub name: String,
    pub data: Vec<u8>,
    pub mtime: i64,
}

pub fn deflate_raw(data: &[u8]) -> Vec<u8> {
    crate::interp::commands::zlib::deflate_raw(data, 9)
}

/// Build a full archive (optionally as an image with prefix bytes and
/// password trailer) using Tcl's zipfs layout.
pub fn build_archive(
    sources: &[ZipAddSource],
    password: Option<&[u8]>,
    image_prefix: &[u8],
) -> Result<Vec<u8>, String> {
    if let Some(pw) = password {
        if pw.len() > 255 || pw.contains(&0xff) {
            return Err("illegal password".to_string());
        }
    }
    let pw: Option<&[u8]> = password.filter(|p| !p.is_empty());
    let mut out: Vec<u8> = Vec::new();
    if !image_prefix.is_empty() {
        out.extend_from_slice(image_prefix);
    }
    if let Some(p) = pw {
        // Password trailer as written by ZipFSMkZipOrImg.
        let mut passbuf: Vec<u8> = Vec::new();
        for &b in p.iter().rev() {
            passbuf.push(rotate_password_byte(b));
        }
        passbuf.push(p.len() as u8);
        passbuf.extend_from_slice(&0x5a5a_4b50u32.to_le_bytes());
        out.extend_from_slice(&passbuf);
    }
    let data_start = out.len();
    let mut records: Vec<CenRec> = Vec::new();
    let mut names_seen: BTreeSet<String> = BTreeSet::new();
    for src in sources {
        let name = src.name.trim_start_matches('/').to_string();
        if name.is_empty() {
            continue;
        }
        if !names_seen.insert(name.clone()) {
            return Err(format!("non-unique path name \"{}\"", src.name));
        }
        let crc = crc32(&src.data, 0);
        let header_pos = out.len();
        let name_bytes = name.as_bytes();
        // local header placeholder + name
        out.extend_from_slice(&[0u8; 30]);
        out.extend_from_slice(name_bytes);
        let mut align: u16 = 0;
        let len_so_far = 30 + name_bytes.len();
        let misalign = (len_so_far + header_pos) & 3;
        if misalign != 0 {
            let a = 4 + misalign;
            align = a as u16;
            let mut abuf = [0u8; 8];
            abuf[0..2].copy_from_slice(&0xffffu16.to_le_bytes());
            abuf[2..4].copy_from_slice(&((a - 4) as u16).to_le_bytes());
            abuf[4..8].copy_from_slice(&0x0302_0100u32.to_le_bytes());
            out.extend_from_slice(&abuf[..a]);
        }
        let mut keys_after_hdr: Option<ZipCrypto> = None;
        let mut encrypted = false;
        if let Some(p) = pw {
            let mut keys = ZipCrypto::init(p);
            let mut hdr = [0u8; 12];
            // First 10 plaintext bytes are random in Tcl; any bytes work.
            let mut seed = (crc as u64).wrapping_mul(0x9E3779B97F4A7C15)
                ^ (header_pos as u64).wrapping_mul(0xBF58476D1CE4E5B9)
                ^ (name_bytes.len() as u64);
            for i in 0..10 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let plain = (seed & 0xff) as u8;
                hdr[i] = keys.zencode(plain);
            }
            hdr[10] = keys.zencode(((crc >> 16) & 0xff) as u8);
            hdr[11] = keys.zencode(((crc >> 24) & 0xff) as u8);
            out.extend_from_slice(&hdr);
            keys_after_hdr = Some(keys);
            encrypted = true;
        }
        let payload_start = out.len();
        let deflated = deflate_raw(&src.data);
        let use_deflate = !deflated.is_empty() && deflated.len() < src.data.len();
        let (method, payload): (u16, Vec<u8>) = if use_deflate {
            (8, deflated)
        } else {
            (0, src.data.clone())
        };
        let comp_size = payload.len() + if encrypted { 12 } else { 0 };
        if encrypted {
            let keys = keys_after_hdr.as_mut().unwrap();
            for &b in &payload {
                let e = keys.zencode(b);
                out.push(e);
            }
        } else {
            out.extend_from_slice(&payload);
        }
        let _ = payload_start;
        let (dos_time, dos_date) = to_dos_time_date(src.mtime);
        // Fill local header.
        let flags: u16 = 0x0800 | if encrypted { 1 } else { 0 };
        let mut lh = [0u8; 30];
        lh[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        lh[4..6].copy_from_slice(&20u16.to_le_bytes());
        lh[6..8].copy_from_slice(&flags.to_le_bytes());
        lh[8..10].copy_from_slice(&method.to_le_bytes());
        lh[10..12].copy_from_slice(&dos_time.to_le_bytes());
        lh[12..14].copy_from_slice(&dos_date.to_le_bytes());
        lh[14..18].copy_from_slice(&crc.to_le_bytes());
        lh[18..22].copy_from_slice(&(comp_size as u32).to_le_bytes());
        lh[22..26].copy_from_slice(&(src.data.len() as u32).to_le_bytes());
        lh[26..28].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        lh[28..30].copy_from_slice(&align.to_le_bytes());
        out[header_pos..header_pos + 30].copy_from_slice(&lh);
        records.push(CenRec {
            name,
            crc,
            comp_size,
            size: src.data.len(),
            method,
            encrypted,
            header_pos,
            mtime: src.mtime,
        });
    }
    let dir_start = out.len();
    for r in &records {
        let nb = r.name.as_bytes();
        let (dt, dd) = to_dos_time_date(r.mtime);
        let mut ch = [0u8; 46];
        ch[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
        ch[4..6].copy_from_slice(&20u16.to_le_bytes());
        ch[6..8].copy_from_slice(&20u16.to_le_bytes());
        let flags: u16 = 0x0800 | if r.encrypted { 1 } else { 0 };
        ch[8..10].copy_from_slice(&flags.to_le_bytes());
        ch[10..12].copy_from_slice(&r.method.to_le_bytes());
        ch[12..14].copy_from_slice(&dt.to_le_bytes());
        ch[14..16].copy_from_slice(&dd.to_le_bytes());
        ch[16..20].copy_from_slice(&r.crc.to_le_bytes());
        ch[20..24].copy_from_slice(&(r.comp_size as u32).to_le_bytes());
        ch[24..28].copy_from_slice(&(r.size as u32).to_le_bytes());
        ch[28..30].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        ch[42..46].copy_from_slice(&((r.header_pos - data_start) as u32).to_le_bytes());
        out.extend_from_slice(&ch);
        out.extend_from_slice(nb);
    }
    let dir_size = out.len() - dir_start;
    let count = records.len() as u16;
    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd[8..10].copy_from_slice(&count.to_le_bytes());
    eocd[10..12].copy_from_slice(&count.to_le_bytes());
    eocd[12..16].copy_from_slice(&(dir_size as u32).to_le_bytes());
    eocd[16..20].copy_from_slice(&((dir_start - data_start) as u32).to_le_bytes());
    out.extend_from_slice(&eocd);
    Ok(out)
}

struct CenRec {
    name: String,
    crc: u32,
    comp_size: usize,
    size: usize,
    method: u16,
    encrypted: bool,
    header_pos: usize,
    mtime: i64,
}

/// Build a simple stored ZIP (used for the embedded stdlib container).
pub fn build_stored_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    struct R {
        name: String,
        crc: u32,
        size: usize,
        off: usize,
    }
    let mut recs = Vec::new();
    for (name, data) in entries {
        let off = out.len();
        let crc = crc32(data, 0);
        let nb = name.as_bytes();
        let mut lh = [0u8; 30];
        lh[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        lh[4..6].copy_from_slice(&20u16.to_le_bytes());
        lh[6..8].copy_from_slice(&0x0800u16.to_le_bytes());
        lh[14..18].copy_from_slice(&crc.to_le_bytes());
        lh[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
        lh[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
        lh[26..28].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&lh);
        out.extend_from_slice(nb);
        out.extend_from_slice(data);
        recs.push(R {
            name: name.clone(),
            crc,
            size: data.len(),
            off,
        });
    }
    let dir_start = out.len();
    for r in &recs {
        let nb = r.name.as_bytes();
        let mut ch = [0u8; 46];
        ch[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
        ch[4..6].copy_from_slice(&20u16.to_le_bytes());
        ch[6..8].copy_from_slice(&20u16.to_le_bytes());
        ch[8..10].copy_from_slice(&0x0800u16.to_le_bytes());
        ch[16..20].copy_from_slice(&r.crc.to_le_bytes());
        ch[20..24].copy_from_slice(&(r.size as u32).to_le_bytes());
        ch[24..28].copy_from_slice(&(r.size as u32).to_le_bytes());
        ch[28..30].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        ch[42..46].copy_from_slice(&(r.off as u32).to_le_bytes());
        out.extend_from_slice(&ch);
        out.extend_from_slice(nb);
    }
    let dir_size = out.len() - dir_start;
    let count = recs.len() as u16;
    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd[8..10].copy_from_slice(&count.to_le_bytes());
    eocd[10..12].copy_from_slice(&count.to_le_bytes());
    eocd[12..16].copy_from_slice(&(dir_size as u32).to_le_bytes());
    eocd[16..20].copy_from_slice(&(dir_start as u32).to_le_bytes());
    out.extend_from_slice(&eocd);
    out
}

/// `zipfs mkkey` (tclZipfs.c ZipFSMkKeyObjCmd).
pub fn mkkey(password: &str) -> Result<Vec<u8>, String> {
    let bytes = password.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() > 255 || bytes.contains(&0xff) {
        return Err("illegal password".to_string());
    }
    let mut out = Vec::with_capacity(1 + bytes.len() + 4);
    for &b in bytes.iter().rev() {
        out.push(rotate_password_byte(b));
    }
    out.push(out.len() as u8);
    out.extend_from_slice(&0x5a5a_4b50u32.to_le_bytes());
    Ok(out)
}

/// Extract the plain (non-zip) prefix of an image file, plus any password
/// trailer (tclZipfs.c ZipFSFindTOC needZip=0 semantics).
pub fn image_prefix_of(data: &[u8]) -> (Vec<u8>, Vec<u8>) {
    match parsed_archive_find_toc(data, false) {
        Ok((_base, pass_off, _dir, num_files, _ds, pass_buf)) => {
            if num_files == 0 {
                (data.to_vec(), pass_buf)
            } else {
                let cut = pass_off.min(data.len());
                (data[..cut].to_vec(), pass_buf)
            }
        }
        Err(_) => (data.to_vec(), Vec::new()),
    }
}

// ── legacy helper compatibility ─────────────────────────────────────

/// Parse raw ZIP bytes into (path, content) pairs (kept for legacy callers).
pub fn parse_zip(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let parsed = parse_archive(data, true, None)?;
    let s = ZipFsState::default();
    // Build a temporary state with an empty archive-like mount target.
    let mut st = s;
    st.mounts.push(Mount {
        id: 0,
        mount_point: "//zipfs:/".to_string(),
        target: String::new(),
        data: Arc::new(data.to_vec()),
        pass_buf: parsed.pass_buf.clone(),
        pass_offset: parsed.pass_offset,
        base_offset: parsed.base_offset,
        directory_offset: parsed.directory_offset,
        num_open: 0,
    });
    let mut out = Vec::new();
    for e in parsed.entries {
        let full = map_path_to_zipfs("//zipfs:/", &format!("/{}", e.path));
        let ent = ZipEntryData {
            name: full.clone(),
            mount_id: 0,
            is_dir: e.is_dir,
            is_vol_prefix: false,
            offset: e.offset as i64,
            size: e.size,
            comp_size: e.comp_size,
            method: e.method,
            crc32: e.crc32,
            mtime: e.mtime,
            encrypted: e.encrypted,
            data: None,
        };
        if let Ok(bytes) = decode_entry(&st, &ent) {
            out.push((e.path, bytes));
        }
    }
    Ok(out)
}

/// Construct ZIP container with stored entries (legacy helper).
pub fn build_zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    build_stored_zip(files)
}

// Keep a public alias for old callers constructing read-only channels.
pub struct InMemChannel {
    data: &'static [u8],
    pos: usize,
    at_eof: bool,
}

impl InMemChannel {
    pub fn new(data: &'static [u8]) -> Self {
        Self {
            data,
            pos: 0,
            at_eof: false,
        }
    }
}

impl crate::channel::Channel for InMemChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() {
            self.at_eof = true;
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - self.pos);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        if self.pos >= self.data.len() {
            self.at_eof = true;
        }
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        if self.pos >= self.data.len() {
            self.at_eof = true;
            return Ok(None);
        }
        let rest = &self.data[self.pos..];
        let nl = rest.iter().position(|&b| b == b'\n');
        let (line, consumed) = match nl {
            Some(i) => (&rest[..i], i + 1),
            None => (rest, rest.len()),
        };
        self.pos += consumed;
        if self.pos >= self.data.len() {
            self.at_eof = true;
        }
        let mut s = String::from_utf8_lossy(line).to_string();
        if s.ends_with('\r') {
            s.pop();
        }
        Ok(Some(s))
    }
    fn read_all(&mut self) -> io::Result<String> {
        let s = String::from_utf8_lossy(&self.data[self.pos..]).to_string();
        self.pos = self.data.len();
        self.at_eof = true;
        Ok(s)
    }
    fn write_bytes(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::ReadOnlyFilesystem,
            "zipfs channel is read-only",
        ))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        let len = self.data.len() as i64;
        let pos = match whence {
            io::SeekFrom::Start(o) => o as i64,
            io::SeekFrom::End(o) => len + o,
            io::SeekFrom::Current(o) => self.pos as i64 + o,
        };
        if pos < 0 || pos > len {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid seek offset"));
        }
        self.pos = pos as usize;
        self.at_eof = self.pos as i64 >= len;
        Ok(self.pos as u64)
    }
    fn tell(&mut self) -> io::Result<u64> {
        Ok(self.pos as u64)
    }
    fn eof(&self) -> bool {
        self.at_eof
    }
    fn set_at_eof(&mut self) {
        self.at_eof = true;
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
    fn is_readable(&self) -> bool {
        true
    }
    fn is_writable(&self) -> bool {
        false
    }
    fn channel_type(&self) -> &'static str {
        "zipfs"
    }
}
