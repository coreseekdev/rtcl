//! ZipFS — Tcl 9.1 `zipfs` virtual filesystem.
//!
//! This is a Rust port of generic/tclZipfs.c.  The model mirrors the C
//! implementation: a flat map of fully-qualified virtual paths
//! (`//zipfs:/...`), each entry pointing at a mounted archive (or a
//! synthetic tree mount).  Mounts own their entries; unmount removes only
//! the entries belonging to that mount.  First-mounted entry wins on path
//! collisions (important for nested mounts).

use std::cell::{RefCell, RefMut};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::rc::Rc;
use std::sync::OnceLock;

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
    (d[o] as u32) | ((d[o + 1] as u32) << 8) | ((d[o + 2] as u32) << 16) | ((d[o + 3] as u32) << 24)
}

fn crc32(data: &[u8], seed: u32) -> u32 {
    crate::interp::commands::zlib::crc32(data, seed)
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
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

#[cfg(not(all(unix, feature = "clock")))]
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

#[cfg(not(all(unix, feature = "clock")))]
fn dos_time_date(dos_date: u16, dos_time: u16) -> i64 {
    let year = (((dos_date & 0xfe00) >> 9) as i64) + 1980;
    let mon = ((dos_date & 0x01e0) >> 5) as i64;
    let day = (dos_date & 0x001f) as i64;
    let hour = ((dos_time & 0xf800) >> 11) as i64;
    let min = ((dos_time & 0x07e0) >> 5) as i64;
    let sec = ((dos_time & 0x001f) as i64) << 1;
    days_from_civil(year, mon, day) * 86400 + hour * 3600 + min * 60 + sec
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
    let days = when.div_euclid(86400);
    let rem = when.rem_euclid(86400);
    let (year, mon, day) = civil_from_days(days);
    let dos_time =
        ((rem / 3600) as u16) << 11 | (((rem % 3600) / 60) as u16) << 5 | ((rem % 60) as u16) >> 1;
    let dos_date = (((year.saturating_sub(1980) as u16) & 0x7f) << 9)
        | (((mon as u16) & 0xf) << 5)
        | (day as u16 & 0x1f);
    (dos_time, dos_date)
}

// ── ZipCrypto ───────────────────────────────────────────────────────

fn crc_table() -> &'static [u32; 256] {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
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
        0x00, 0x80, 0x40, 0xC0, 0x20, 0xA0, 0x60, 0xE0, 0x10, 0x90, 0x50, 0xD0, 0x30, 0xB0, 0x70,
        0xF0,
    ];
    (byte & 0x0f) | PWROT[((byte >> 4) & 0x0f) as usize]
}

fn check_password(pw: &[u8]) -> Result<(), String> {
    if pw.len() > 255 || pw.contains(&0xff) {
        Err("illegal password".to_string())
    } else {
        Ok(())
    }
}

fn password_trailer(pw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + pw.len() + 4);
    for &b in pw.iter().rev() {
        out.push(rotate_password_byte(b));
    }
    out.push(pw.len() as u8);
    out.extend_from_slice(&0x5a5a_4b50u32.to_le_bytes());
    out
}

fn pass_buf_from_password(pw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + pw.len());
    out.push(pw.len() as u8);
    for &b in pw.iter().rev() {
        out.push(rotate_password_byte(b));
    }
    out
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
    let b = raw.as_bytes();
    let bad_unc = raw.starts_with("//") && !raw.starts_with("//zipfs:");
    let bad_drive = b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic();
    if bad_unc || bad_drive || raw.starts_with("\\\\") {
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

#[derive(Clone, Default)]
pub struct ZipEntryData {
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

impl ZipEntryData {
    fn empty(mount_id: u64, is_dir: bool, mtime: i64) -> Self {
        Self {
            mount_id,
            is_dir,
            mtime,
            ..Self::default()
        }
    }

    fn set_volatile(&mut self, data: Vec<u8>, mtime: i64) {
        let len = data.len() as i64;
        self.data = Some(data);
        self.size = len;
        self.comp_size = len;
        self.method = 0;
        self.crc32 = 0;
        self.offset = 0;
        self.encrypted = false;
        self.is_dir = false;
        self.is_vol_prefix = false;
        self.mtime = mtime;
    }
}

/// 挂载归档字节：内嵌 stdlib 容器走 `'static` 借用（零拷贝、不触堆），
/// 磁盘读入/运行期构造走共享 `Vec`。
#[derive(Clone)]
enum ArchiveData {
    Static(&'static [u8]),
    Owned(Rc<Vec<u8>>),
}

impl std::ops::Deref for ArchiveData {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            ArchiveData::Static(s) => s,
            ArchiveData::Owned(v) => v.as_slice(),
        }
    }
}

#[derive(Clone)]
struct Mount {
    id: u64,
    mount_point: String,
    target: String,
    data: ArchiveData,
    /// [len, rotated-reversed password bytes...]
    pass_buf: Vec<u8>,
    base_offset: usize,
    num_open: usize,
}

/// Zip 目录项表：共享只读 base + 少量 delta（mount/覆写/删除才落 delta；
/// snapshot 后父/子首次写入只复制小 delta，不整表复制 845 项目录）。
#[derive(Clone, Default)]
struct ZipEntries {
    base: Rc<BTreeMap<String, ZipEntryData>>,
    delta: BTreeMap<String, Option<ZipEntryData>>,
}

impl ZipEntries {
    fn get(&self, key: &str) -> Option<&ZipEntryData> {
        match self.delta.get(key) {
            Some(v) => v.as_ref(),
            None => self.base.get(key),
        }
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut ZipEntryData> {
        if !self.delta.contains_key(key) {
            let v = self.base.get(key)?.clone();
            self.delta.insert(key.to_string(), Some(v));
        }
        self.delta.get_mut(key).and_then(|v| v.as_mut())
    }

    fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    fn insert(&mut self, key: String, value: ZipEntryData) {
        self.delta.insert(key, Some(value));
    }

    fn keys(&self) -> impl Iterator<Item = &String> + '_ {
        self.iter().map(|(k, _)| k)
    }

    fn iter(&self) -> impl Iterator<Item = (&String, &ZipEntryData)> + '_ {
        let delta = &self.delta;
        self.base
            .iter()
            .filter(move |(k, _)| !delta.contains_key(k.as_str()))
            .chain(
                delta
                    .iter()
                    .filter_map(|(k, v)| v.as_ref().map(|val| (k, val))),
            )
    }

    fn retain<F: FnMut(&String, &ZipEntryData) -> bool>(&mut self, mut f: F) {
        let dkeys: Vec<String> = self.delta.keys().cloned().collect();
        for k in dkeys {
            let keep = match self.delta.get(&k) {
                Some(Some(v)) => f(&k, v),
                _ => false,
            };
            if !keep {
                if self.base.contains_key(&k) {
                    self.delta.insert(k, None);
                } else {
                    self.delta.remove(&k);
                }
            }
        }
        let base_removed: Vec<String> = self
            .base
            .iter()
            .filter(|(k, v)| !self.delta.contains_key(k.as_str()) && !f(k, v))
            .map(|(k, _)| k.clone())
            .collect();
        for k in base_removed {
            self.delta.insert(k, None);
        }
    }

    fn compact(&mut self) {
        if self.delta.is_empty() {
            return;
        }
        let mut merged = (*self.base).clone();
        for (k, v) in std::mem::take(&mut self.delta) {
            match v {
                Some(v) => {
                    merged.insert(k, v);
                }
                None => {
                    merged.remove(&k);
                }
            }
        }
        self.base = Rc::new(merged);
    }
}

#[derive(Clone, Default)]
pub struct ZipFsState {
    entries: ZipEntries,
    mounts: Vec<Mount>,
    /// 延迟编目的可信静态归档（内嵌标准库容器）：首次访问 zipfs 才解析
    /// 中央目录/建表（空启动/不触 zipfs 的程序免 300KB+ 常驻堆与页触）。
    pending: Vec<Mount>,
    next_id: u64,
}

struct ZipStateCell {
    inner: RefCell<ZipFsState>,
}

impl ZipStateCell {
    fn new(state: ZipFsState) -> Self {
        Self {
            inner: RefCell::new(state),
        }
    }

    fn unit_ref(&self) -> std::cell::Ref<'_, ZipFsState> {
        self.inner.borrow()
    }

    fn unit_mut(&self) -> std::cell::RefMut<'_, ZipFsState> {
        self.inner.borrow_mut()
    }
}

pub struct ZipFs {
    /// 单线程解释器/通道共享状态：`Rc<RefCell<..>>` 无 OS 锁。快照隔离
    /// 由 `ZipEntries` base(Rc)+delta 承担：clone 只复制小 mounts/delta
    /// 并共享只读目录 base。
    inner: Rc<ZipStateCell>,
}

impl Default for ZipFs {
    fn default() -> Self {
        Self {
            inner: Rc::new(ZipStateCell::new(ZipFsState::default())),
        }
    }
}

impl Clone for ZipFs {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
        }
    }
}

#[derive(Clone, Default)]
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
    fn lock(&self) -> RefMut<'_, ZipFsState> {
        let mut g = self.inner.unit_mut();
        if !g.pending.is_empty() {
            g.ensure_catalog();
        }
        g
    }

    pub fn snapshot(&self) -> ZipFs {
        // 不触发 pending catalog 物化；clone 后的 ZipEntries 仍共享
        // 只读 base，只复制小 delta/mounts，父/子后续写各自落自己的状态。
        let g = self.inner.unit_ref();
        ZipFs {
            inner: Rc::new(ZipStateCell::new(g.clone())),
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
            .mount_for(e.mount_id)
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
        let mut g = self.lock();
        let s = &mut *g;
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
        self.mount_archive_data(
            ArchiveData::Owned(Rc::new(data)),
            mountpoint,
            target,
            password,
            need_zip,
        )
    }

    /// 挂载构建期内嵌的 `'static` 归档（借用，不复制）。
    pub fn mount_archive_static(
        &self,
        data: &'static [u8],
        mountpoint: &str,
        target: &str,
        password: Option<&str>,
        need_zip: bool,
    ) -> Result<String, String> {
        // 静态只用于构建期内嵌可信容器（见 parse_archive_trusted）。
        // 挂载只登记待编目；首次 zipfs 访问时（ZipFs::lock）才解析中央
        // 目录并建表——启动阶段不触容器页也不物化 catalog。
        let _ = (password, need_zip);
        let mp = try_normalize_mountpoint(mountpoint)?;
        let mut g = self.lock();
        let s = &mut *g;
        if let Some(existing) = s.mounts.iter().find(|m| m.mount_point == mp) {
            return Err(format!("{} is already mounted on {}", existing.target, mp));
        }
        let id = s.next_id;
        s.next_id += 1;
        s.pending.push(Mount {
            id,
            mount_point: mp.clone(),
            target: target.to_string(),
            data: ArchiveData::Static(data),
            pass_buf: Vec::new(),
            base_offset: 0,
            num_open: 0,
        });
        Ok(mp)
    }

    fn mount_archive_data(
        &self,
        data: ArchiveData,
        mountpoint: &str,
        target: &str,
        password: Option<&str>,
        need_zip: bool,
    ) -> Result<String, String> {
        let mp = try_normalize_mountpoint(mountpoint)?;
        let parsed = parse_archive(&data, need_zip, password)?;
        let mut g = self.lock();
        let s = &mut *g;
        if let Some(existing) = s.mounts.iter().find(|m| m.mount_point == mp) {
            return Err(format!("{} is already mounted on {}", existing.target, mp));
        }
        let id = s.next_id;
        s.next_id += 1;
        let mount = Mount {
            id,
            mount_point: mp.clone(),
            target: target.to_string(),
            data,
            pass_buf: parsed.pass_buf.clone(),
            base_offset: parsed.base_offset,
            num_open: 0,
        };
        s.catalog(parsed, mount);
        s.entries.compact();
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

    pub fn mount_tree(&mut self, root: &str, files: std::rc::Rc<BTreeMap<String, &'static [u8]>>) {
        let norm = normalize_mountpoint(root);
        let mut g = self.lock();
        let s = &mut *g;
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
            data: ArchiveData::Owned(Rc::new(Vec::new())),
            pass_buf: Vec::new(),
            base_offset: 0,
            num_open: 0,
        };
        s.mounts.push(mount);
        if !s.entries.contains_key(&norm) {
            s.entries
                .insert(norm.clone(), ZipEntryData::empty(id, true, now));
        }
        for (k, bytes) in files.iter() {
            let full = normalize_zipfs_path(&format!(
                "{}/{}",
                norm.trim_end_matches('/'),
                k.trim_start_matches('/')
            ));
            if !s.entries.contains_key(&full) {
                let len = bytes.len() as i64;
                s.entries.insert(
                    full.clone(),
                    ZipEntryData {
                        size: len,
                        comp_size: len,
                        data: Some(bytes.to_vec()),
                        ..ZipEntryData::empty(id, false, now)
                    },
                );
            }
            s.ensure_parent_dirs(&full, id, 0, now);
        }
        s.entries.compact();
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
                p.strip_prefix(base)
            } else {
                p.strip_prefix(base).and_then(|r| r.strip_prefix('/'))
            };
            let Some(rel) = rel.filter(|r| !r.is_empty()) else {
                continue;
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
            let is_dir = s.entries.get(&p).map(|e| e.is_dir).unwrap_or(true);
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
        let mut g = self.lock();
        let s = &mut *g;
        let Some(e) = s.entries.get_mut(&norm) else {
            return Err("operation not supported".to_string());
        };
        e.set_volatile(bytes, now_secs());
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
        let m = mode.to_ascii_lowercase();
        let m = m.trim_end_matches(|c| c == 'b' || c == 't');
        let plus = m.contains('+');
        let (readable, writable, trunc, append_initial, append_every) =
            match m.chars().next().unwrap_or('r') {
                'r' => (true, plus, false, false, false),
                'w' => (plus, true, true, false, false),
                'a' => (plus, true, false, true, !plus),
                _ => return Err(format!("invalid access mode \"{}\"", mode)),
            };
        if writable && wrmax <= 0 {
            return Err("writes not permitted: permission denied".to_string());
        }
        let mut g = self.lock();
        let s = &mut *g;
        let Some(e) = s.entries.get(&norm).cloned() else {
            return Err(if writable {
                format!("file \"{}\" not created: operation not supported", norm)
            } else {
                format!("file \"{}\" not found: no such file or directory", norm)
            });
        };
        let mount_idx = s.mounts.iter().position(|m| m.id == e.mount_id);
        let (archive_len, pass_buf, base_offset) = match mount_idx.map(|i| &s.mounts[i]) {
            Some(m) => (m.data.len(), m.pass_buf.clone(), m.base_offset),
            None => (0, Vec::new(), 0),
        };
        if e.size < 0
            || e.comp_size < 0
            || (e.data.is_none()
                && e.offset >= 0
                && e.offset as usize >= archive_len
                && archive_len > 0
                && !e.is_vol_prefix)
        {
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
        }
        let is_vol_prefix = !writable && e.is_vol_prefix;
        let data = if writable && trunc {
            Vec::new()
        } else if writable {
            match &e.data {
                Some(d) => d.clone(),
                None => decode_entry(&s, &e)?,
            }
        } else if e.is_vol_prefix {
            let base = base_offset.min(archive_len);
            mount_idx.map_or_else(Vec::new, |mi| s.mounts[mi].data[..base].to_vec())
        } else if e.is_dir {
            Vec::new()
        } else {
            decode_entry(&s, &e)?
        };
        let num_bytes = data.len();
        let cursor = if writable && append_initial {
            num_bytes
        } else {
            0
        };
        let chan = ZipChannel {
            state: Rc::clone(&self.inner),
            entry_name: norm,
            mount_id: e.mount_id,
            data,
            cursor,
            num_bytes,
            max_write: wrmax,
            readable,
            writable,
            append_every,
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
    /// 延迟编目的可信静态挂载落地（parse_archive_trusted 只见 EOCD/中央
    /// 目录，不触本地头页）。
    fn ensure_catalog(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        for mut mount in pending {
            if let Ok(parsed) = parse_archive_trusted(&mount.data) {
                mount.pass_buf = parsed.pass_buf.clone();
                mount.base_offset = parsed.base_offset;
                self.catalog(parsed, mount);
            }
        }
        self.entries.compact();
    }

    fn ensure_parent_dirs(&mut self, full: &str, mount_id: u64, offset: i64, mtime: i64) {
        let mut parent = full;
        while let Some(idx) = parent.rfind('/') {
            if idx <= 9 {
                break;
            }
            parent = &parent[..idx];
            if self.entries.contains_key(parent) {
                break;
            }
            let name = parent.to_string();
            let entry = ZipEntryData {
                offset,
                ..ZipEntryData::empty(mount_id, true, mtime)
            };
            self.entries.insert(name, entry);
        }
    }

    fn mount_for(&self, id: u64) -> Option<&Mount> {
        self.mounts.iter().find(|m| m.id == id)
    }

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
                let boundary =
                    pb.len() == mb.len() || mb[pb.len()] == b'/' || pb.len() == 9 || pb.len() == 0;
                if boundary {
                    return true;
                }
            }
        }
        false
    }
    fn stat(&self, path: &str) -> Option<ZipStat> {
        if let Some(e) = self.entries.get(path) {
            let m = self.mount_for(e.mount_id);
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
                ..Default::default()
            });
        }
        self.contains_mount_point(path).then(|| ZipStat {
            is_dir: true,
            mtime: now_secs(),
            synthetic: true,
            ..Default::default()
        })
    }

    fn catalog(&mut self, parsed: ParsedArchive, mount: Mount) {
        let mp = mount.mount_point.clone();
        let id = mount.id;
        let mut names_in_archive = BTreeSet::new();
        // Insert mount point root entry if not already present.
        if !self.entries.contains_key(&mp) {
            let name = mp.clone();
            self.entries.insert(
                mp.clone(),
                ZipEntryData {
                    is_vol_prefix: parsed.base_offset != 0,
                    offset: parsed.base_offset as i64,
                    ..ZipEntryData::empty(id, true, now_secs())
                },
            );
        }
        self.mounts.push(mount);
        for ent in parsed.entries {
            let full = map_path_to_zipfs(&mp, &ent.path);
            if !names_in_archive.insert(full.clone()) || self.entries.contains_key(&full) {
                continue;
            }
            let depth = full.matches('/').count();
            self.entries.insert(
                full.clone(),
                ZipEntryData {
                    offset: ent.offset as i64,
                    size: ent.size,
                    comp_size: ent.comp_size,
                    method: ent.method,
                    crc32: ent.crc32,
                    encrypted: ent.encrypted,
                    ..ZipEntryData::empty(id, ent.is_dir, ent.mtime)
                },
            );
            // Implicit directories.
            if !ent.is_dir && depth > 3 {
                self.ensure_parent_dirs(&full, id, ent.offset as i64, ent.mtime);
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
    pass_buf: Vec<u8>,
    entries: Vec<ParsedEntry>,
}

fn cp437_decode(bytes: &[u8]) -> String {
    const HIGH: [u16; 128] = [
        199, 252, 233, 226, 228, 224, 229, 231, 234, 235, 232, 239, 238, 236, 196, 197, 201, 230,
        198, 244, 246, 242, 251, 249, 255, 214, 220, 162, 163, 165, 8359, 402, 225, 237, 243, 250,
        241, 209, 170, 186, 191, 8976, 172, 189, 188, 161, 171, 187, 9617, 9618, 9619, 9474, 9508,
        9569, 9570, 9558, 9557, 9571, 9553, 9559, 9565, 9564, 9563, 9488, 9492, 9524, 9516, 9500,
        9472, 9532, 9566, 9567, 9562, 9556, 9577, 9574, 9568, 9552, 9580, 9575, 9576, 9572, 9573,
        9561, 9560, 9554, 9555, 9579, 9578, 9496, 9484, 9608, 9604, 9612, 9616, 9600, 945, 223,
        915, 960, 931, 963, 181, 964, 934, 920, 937, 948, 8734, 966, 949, 8745, 8801, 177, 8805,
        8804, 8992, 8993, 247, 8776, 176, 8729, 183, 8730, 8319, 178, 9632, 160,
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
) -> Result<(usize, usize, usize, usize, Vec<u8>), String> {
    let empty = || (data.len(), data.len(), data.len(), 0, Vec::new());
    macro_rules! bail_toc {
        ($msg:literal) => {
            return if need_zip {
                Err($msg.to_string())
            } else {
                Ok(empty())
            };
        };
    }
    let Some(eocd) = find_eocd(data) else {
        bail_toc!("archive directory end signature not found");
    };
    let num_files = u16le(data, eocd + 8) as usize;
    if num_files == 0 {
        bail_toc!("empty archive");
    }
    let cdir_size = u32le(data, eocd + 12) as usize;
    let cdir_offset = u32le(data, eocd + 16) as usize;
    if !(cdir_offset <= eocd && cdir_size <= eocd - cdir_offset) {
        bail_toc!("archive directory truncated");
    }
    let base_offset = (eocd - cdir_size).saturating_sub(cdir_offset);
    let dir_offset = cdir_offset + base_offset;
    let cdir_start = eocd - cdir_size;
    let mut dir_entry = cdir_start;
    let mut minoff = data.len();
    for _ in 0..num_files {
        if dir_entry + 46 > cdir_start + cdir_size {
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
        minoff = minoff.min(localhdr_off);
        dir_entry += 46 + pathlen + comlen + extra;
    }
    if dir_entry < cdir_start + cdir_size {
        return Err("short file count".to_string());
    }
    let mut pass_offset = minoff + base_offset;
    let mut pass_buf = Vec::new();
    if pass_offset >= 6
        && pass_offset - 4 > 0
        && pass_offset <= data.len()
        && u32le(data, pass_offset - 4) == 0x5a5a_4b50
    {
        let i = data[pass_offset - 5] as usize;
        if pass_offset >= 5 + i {
            let pass_start = pass_offset - 5 - i;
            if pass_start + i < data.len() {
                pass_buf.push(i as u8);
                pass_buf.extend_from_slice(&data[pass_start..pass_start + i]);
                if i != 0 {
                    pass_offset -= 5 + i;
                }
            }
        }
    }
    Ok((base_offset, pass_offset, dir_offset, num_files, pass_buf))
}

fn parse_archive(
    data: &[u8],
    need_zip: bool,
    password: Option<&str>,
) -> Result<ParsedArchive, String> {
    let (base_offset, pass_offset, dir_offset, num_files, mut pass_buf) =
        parsed_archive_find_toc(data, need_zip)?;
    if !need_zip && num_files == 0 {
        return Ok(ParsedArchive {
            base_offset,
            pass_buf,
            entries: Vec::new(),
        });
    }
    if need_zip {
        if let Some(pw) = password {
            let pwbytes = pw.as_bytes();
            check_password(pwbytes)?;
            if !pwbytes.is_empty() && pass_buf.first().copied().unwrap_or(0) == 0 {
                pass_buf = pass_buf_from_password(pwbytes);
            }
        }
    }
    if need_zip
        && (base_offset >= data.len() || pass_offset >= data.len() || dir_offset >= data.len())
    {
        return Err("bad zip data".to_string());
    }
    let mut entries = Vec::new();
    if num_files > 0 && dir_offset < data.len() {
        // Walk central directory entries from dir_offset (== cdir_start + baseOffset).
        let mut q = dir_offset;
        for _ in 0..num_files {
            if q + 46 > data.len() || u32le(data, q) != 0x0201_4b50 {
                break;
            }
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
            let entry_len = 46 + pathlen + extra + comlen;
            if q + entry_len > data.len() {
                break;
            }
            let mut path = decode_name(&data[q + 46..q + 46 + pathlen]);
            let mut isdir = false;
            if path.ends_with('/') {
                path.pop();
                isdir = true;
            }
            if path == "." || path == ".." {
                q += entry_len;
                continue;
            }
            let lq = base_offset.saturating_add(localhdr_off);
            if lq + 30 > data.len() {
                q += entry_len;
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
                (crc_c, mtime_c, mdate_c, uncomp_c as i32 as i64, method_c)
            } else {
                (lcrc, lmtime, lmdate, luncomp as i32 as i64, lmethod)
            };
            let offs = lq
                .saturating_add(30)
                .saturating_add(lpathlen)
                .saturating_add(lextra);
            if offs.saturating_add(nbcompr.max(0) as usize) > data.len() {
                q += entry_len;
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
            q += entry_len;
        }
    }
    Ok(ParsedArchive {
        base_offset,
        pass_buf,
        entries,
    })
}

/// 可信静态归档（构建期内嵌容器）目录解析：只读 EOCD 与中央目录，
/// 不逐条目读本地头（本地头散布在整个数据区，会让 3.5MB 容器全部
/// 缺页常驻）。容器由 build.rs 生成：stored、无 extra、无加密、mtime=0，
/// 本地头固定 `30 + 原始名字节数`，条目字段与中央目录逐字段相同。
fn parse_archive_trusted(data: &[u8]) -> Result<ParsedArchive, String> {
    let eocd =
        find_eocd(data).ok_or_else(|| "archive directory end signature not found".to_string())?;
    let num_files = u16le(data, eocd + 8) as usize;
    if num_files == 0 {
        return Err("empty archive".to_string());
    }
    let cdir_size = u32le(data, eocd + 12) as usize;
    let cdir_offset = u32le(data, eocd + 16) as usize;
    if !(cdir_offset <= eocd && cdir_size <= eocd - cdir_offset) {
        return Err("archive directory truncated".to_string());
    }
    let base_offset = (eocd - cdir_size).saturating_sub(cdir_offset);
    let cdir_start = eocd - cdir_size;
    let mut entries = Vec::with_capacity(num_files);
    let mut q = cdir_start;
    for _ in 0..num_files {
        if q + 46 > data.len() || u32le(data, q) != 0x0201_4b50 {
            return Err("truncated directory".to_string());
        }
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
        let entry_len = 46 + pathlen + extra + comlen;
        if q + entry_len > data.len() {
            return Err("truncated directory".to_string());
        }
        let raw_name = &data[q + 46..q + 46 + pathlen];
        let mut path = decode_name(raw_name);
        let mut is_dir = false;
        if path.ends_with('/') {
            path.pop();
            is_dir = true;
        }
        if path == "." || path == ".." {
            q += entry_len;
            continue;
        }
        let lq = base_offset.saturating_add(localhdr_off);
        // 不读本地头：名字长度与中央目录相同、无 extra。
        let offs = lq.saturating_add(30).saturating_add(raw_name.len());
        let comp = comp_c as i32 as i64;
        if offs.saturating_add(comp.max(0) as usize) > data.len() {
            q += entry_len;
            continue;
        }
        entries.push(ParsedEntry {
            path,
            is_dir,
            offset: offs,
            size: uncomp_c as i32 as i64,
            comp_size: comp,
            method: method_c,
            crc32: crc_c,
            mtime: dos_time_date(mdate_c, mtime_c),
            encrypted: false,
        });
        q += entry_len;
    }
    Ok(ParsedArchive {
        base_offset,
        pass_buf: Vec::new(),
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

fn keys_for_entry(_e: &ZipEntryData, pass_buf: &[u8]) -> Result<ZipCrypto, String> {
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

fn validate_crypt_header(e: &ZipEntryData, s: &ZipFsState, pass_buf: &[u8]) -> Result<(), String> {
    let Some(m) = s.mounts.iter().find(|m| m.id == e.mount_id) else {
        return Err("invalid password".to_string());
    };
    if e.offset < 0 || e.offset as usize + 12 > m.data.len() {
        return Err("decryption failed: truncated decryption header".to_string());
    }
    let raw = &m.data[e.offset as usize..e.offset as usize + 12];
    decode_zip_header(e, pass_buf, raw).map(|_| ())
}

fn zdecode_all(keys: &mut ZipCrypto, data: &[u8]) -> Vec<u8> {
    data.iter().map(|&b| keys.zdecode(b)).collect()
}

fn inflate_checked(data: &[u8], size: i64) -> Result<Vec<u8>, String> {
    let out = miniz_oxide::inflate::decompress_to_vec(data)
        .map_err(|_| "decompression error".to_string())?;
    if out.len() as i64 != size {
        return Err("decompression error".to_string());
    }
    Ok(out)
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
    let offs = if e.offset < 0 {
        return Err("bad zip data".to_string());
    } else {
        e.offset as usize
    };
    if offs >= m.data.len() {
        return Err("file size error (may be zip64)".to_string());
    }
    let comp_size = e.comp_size as usize;
    let end = offs.saturating_add(comp_size);
    if end > m.data.len() {
        return Err("decompression error".to_string());
    }
    let raw = &m.data[offs..end];
    let out = if e.encrypted {
        if raw.len() < 12 {
            return Err("decryption failed: truncated decryption header".to_string());
        }
        let mut keys = decode_zip_header(e, &m.pass_buf, raw)?;
        let dec = zdecode_all(&mut keys, &raw[12..]);
        if e.method == 8 {
            inflate_checked(&dec, e.size)?
        } else {
            if comp_size <= 12 || (comp_size - 12) != e.size as usize {
                return Err("decompression error".to_string());
            }
            dec
        }
    } else if e.method == 8 {
        if comp_size == 0 && e.size == 0 {
            Vec::new()
        } else {
            inflate_checked(raw, e.size)?
        }
    } else {
        let size = e.size as usize;
        if size > raw.len() {
            return Err("decompression error".to_string());
        }
        raw[..size].to_vec()
    };
    if e.crc32 != 0 {
        let c = crc32(&out, 0);
        if c != e.crc32 {
            return Err("invalid CRC".to_string());
        }
    }
    Ok(out)
}

pub struct ZipChannel {
    state: Rc<ZipStateCell>,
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
    fn check_dir_read(&self, code: i32) -> io::Result<()> {
        if self.is_dir && !self.is_vol_prefix {
            Err(io::Error::from_raw_os_error(code))
        } else {
            Ok(())
        }
    }

    fn write_commit(&mut self) {
        if !self.writable || self.done {
            return;
        }
        self.done = true;
        let mut g = self.state.unit_mut();
        let s = &mut *g;
        if let Some(e) = s.entries.get_mut(&self.entry_name) {
            let mut data = std::mem::take(&mut self.data);
            data.truncate(self.num_bytes);
            e.set_volatile(data, now_secs());
        }
    }
    fn release(&mut self) {
        let mut g = self.state.unit_mut();
        let s = &mut *g;
        if let Some(m) = s.mounts.iter_mut().find(|m| m.id == self.mount_id) {
            if m.num_open > 0 {
                m.num_open -= 1;
            }
        }
    }
    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.write_commit();
        self.release();
        Ok(())
    }
}

impl crate::channel::Channel for ZipChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check_dir_read(21)?;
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
        self.check_dir_read(21)?;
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
        self.check_dir_read(21)?;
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
        self.check_dir_read(22)?;
        let end = self.num_bytes;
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
    fn close(self: Box<Self>) -> io::Result<()> {
        self.finish()
    }
    fn close_at_exit(self: Box<Self>) -> io::Result<()> {
        self.finish()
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
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not writable",
            ));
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

struct CenRec {
    name: String,
    crc: u32,
    comp_size: usize,
    size: usize,
    method: u16,
    flags: u16,
    dos_time: u16,
    dos_date: u16,
    header_pos: usize,
}

fn local_header(r: &CenRec, extra: u16) -> [u8; 30] {
    let mut h = [0u8; 30];
    h[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
    h[4..6].copy_from_slice(&20u16.to_le_bytes());
    h[6..8].copy_from_slice(&r.flags.to_le_bytes());
    h[8..10].copy_from_slice(&r.method.to_le_bytes());
    h[10..12].copy_from_slice(&r.dos_time.to_le_bytes());
    h[12..14].copy_from_slice(&r.dos_date.to_le_bytes());
    h[14..18].copy_from_slice(&r.crc.to_le_bytes());
    h[18..22].copy_from_slice(&(r.comp_size as u32).to_le_bytes());
    h[22..26].copy_from_slice(&(r.size as u32).to_le_bytes());
    h[26..28].copy_from_slice(&(r.name.len() as u16).to_le_bytes());
    h[28..30].copy_from_slice(&extra.to_le_bytes());
    h
}

fn finish_zip(out: &mut Vec<u8>, recs: &[CenRec], data_start: usize) {
    let dir_start = out.len();
    for r in recs {
        let nb = r.name.as_bytes();
        let mut h = [0u8; 46];
        h[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
        h[4..6].copy_from_slice(&20u16.to_le_bytes());
        h[6..8].copy_from_slice(&20u16.to_le_bytes());
        h[8..10].copy_from_slice(&r.flags.to_le_bytes());
        h[10..12].copy_from_slice(&r.method.to_le_bytes());
        h[12..14].copy_from_slice(&r.dos_time.to_le_bytes());
        h[14..16].copy_from_slice(&r.dos_date.to_le_bytes());
        h[16..20].copy_from_slice(&r.crc.to_le_bytes());
        h[20..24].copy_from_slice(&(r.comp_size as u32).to_le_bytes());
        h[24..28].copy_from_slice(&(r.size as u32).to_le_bytes());
        h[28..30].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        h[42..46].copy_from_slice(&((r.header_pos - data_start) as u32).to_le_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(nb);
    }
    let dir_size = (out.len() - dir_start) as u32;
    let count = recs.len() as u16;
    let mut h = [0u8; 22];
    h[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    h[8..10].copy_from_slice(&count.to_le_bytes());
    h[10..12].copy_from_slice(&count.to_le_bytes());
    h[12..16].copy_from_slice(&dir_size.to_le_bytes());
    h[16..20].copy_from_slice(&((dir_start - data_start) as u32).to_le_bytes());
    out.extend_from_slice(&h);
}

/// Build a full archive (optionally as an image with prefix bytes and
/// password trailer) using Tcl's zipfs layout.
pub fn build_archive(
    sources: &[ZipAddSource],
    password: Option<&[u8]>,
    image_prefix: &[u8],
) -> Result<Vec<u8>, String> {
    if let Some(pw) = password {
        check_password(pw)?;
    }
    let pw: Option<&[u8]> = password.filter(|p| !p.is_empty());
    let mut out: Vec<u8> = Vec::new();
    if !image_prefix.is_empty() {
        out.extend_from_slice(image_prefix);
    }
    if let Some(p) = pw {
        // Password trailer as written by ZipFSMkZipOrImg.
        out.extend_from_slice(&password_trailer(p));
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
        let misalign = (30 + name_bytes.len() + header_pos) & 3;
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
            for h in hdr.iter_mut().take(10) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *h = keys.zencode((seed & 0xff) as u8);
            }
            hdr[10] = keys.zencode(((crc >> 16) & 0xff) as u8);
            hdr[11] = keys.zencode(((crc >> 24) & 0xff) as u8);
            out.extend_from_slice(&hdr);
            keys_after_hdr = Some(keys);
            encrypted = true;
        }
        let deflated = deflate_raw(&src.data);
        let (method, payload): (u16, Vec<u8>) =
            if !deflated.is_empty() && deflated.len() < src.data.len() {
                (8, deflated)
            } else {
                (0, src.data.clone())
            };
        let comp_size = payload.len() + if encrypted { 12 } else { 0 };
        if let Some(keys) = keys_after_hdr.as_mut() {
            out.extend(payload.iter().map(|&b| keys.zencode(b)));
        } else {
            out.extend_from_slice(&payload);
        }
        let (dos_time, dos_date) = to_dos_time_date(src.mtime);
        let rec = CenRec {
            name,
            crc,
            comp_size,
            size: src.data.len(),
            method,
            flags: 0x0800 | encrypted as u16,
            dos_time,
            dos_date,
            header_pos,
        };
        out[header_pos..header_pos + 30].copy_from_slice(&local_header(&rec, align));
        records.push(rec);
    }
    finish_zip(&mut out, &records, data_start);
    Ok(out)
}

/// Build a simple stored ZIP appended to `out` (first byte = zip start).
/// Offsets are relative to the zip start, so a prefix can sit in front
/// without a second copy of the payload.  Shared with build.rs's AOT
/// stdlib container (`zipstored`).
#[cfg(feature = "tcl-stdlib")]
pub fn build_stored_zip_into(out: &mut Vec<u8>, entries: &[(String, &[u8])]) {
    crate::zipstored::build_stored_zip_into(out, entries);
}

/// Build a simple stored ZIP (borrowed payloads — no intermediate copies).
#[cfg(feature = "tcl-stdlib")]
pub fn build_stored_zip(entries: &[(String, &[u8])]) -> Vec<u8> {
    let est: usize = entries
        .iter()
        .map(|(n, d)| 76 + 2 * n.len() + d.len())
        .sum::<usize>()
        + 22;
    let mut out = Vec::with_capacity(est);
    build_stored_zip_into(&mut out, entries);
    out
}

/// `zipfs mkkey` (tclZipfs.c ZipFSMkKeyObjCmd).
pub fn mkkey(password: &str) -> Result<Vec<u8>, String> {
    let bytes = password.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    check_password(bytes)?;
    Ok(password_trailer(bytes))
}

/// Extract the plain (non-zip) prefix of an image file, plus any password
/// trailer (tclZipfs.c ZipFSFindTOC needZip=0 semantics).
pub fn image_prefix_of(data: &[u8]) -> (Vec<u8>, Vec<u8>) {
    match parsed_archive_find_toc(data, false) {
        Ok((_base, pass_off, _dir, num_files, pass_buf)) => {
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

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn snapshot_shares_catalog_and_isolates_writes() {
        let mut parent = ZipFs::default();
        let mut files = BTreeMap::new();
        files.insert("a.txt".to_string(), &b"hello"[..] as &'static [u8]);
        parent.mount_tree("//zipfs:/app", std::rc::Rc::new(files));
        assert_eq!(parent.read_file("//zipfs:/app/a.txt").unwrap(), b"hello");

        let child = parent.snapshot();
        parent
            .overwrite_entry("//zipfs:/app/a.txt", b"parent".to_vec())
            .unwrap();
        assert_eq!(parent.read_file("//zipfs:/app/a.txt").unwrap(), b"parent");
        assert_eq!(child.read_file("//zipfs:/app/a.txt").unwrap(), b"hello");

        child.unmount("//zipfs:/app").unwrap();
        assert!(parent.exists("//zipfs:/app/a.txt"));
        assert!(!child.exists("//zipfs:/app/a.txt"));
    }
}
