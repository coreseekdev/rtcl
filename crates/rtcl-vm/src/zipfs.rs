//! ZipFS——Tcl 9 的 ZIP 归档虚拟文件系统（`zipfs` 命令族）。
//!
//! 归档（ZIP 容器）挂载为只读目录树：`//zipfs:/<mountpoint>/...`，
//! file 面命令（exists/isfile/isdirectory/readable/read/open）与
//! `source` 透过 [`ZipFs::resolve`] 命中挂载数据。
//!
//! - 读取：ZIP 中央目录解析（EOCD 扫描）+ 本地头跳转；method 0
//!   （stored）直读、method 8（deflate）经 miniz_oxide 原始 deflate
//!   解压；加密位（bit 0）条目报错。
//! - 写出：`mkzip` 以 stored 条目构造容器（CRC32 复用 zlib 模块的
//!   表实现）；deflate 写面后续扩展。
//! - 启动挂载（`embed-stdlib` feature）：内嵌脚本库挂载于
//!   `//zipfs:/app/tcl_library`（tclsh 9.1 oracle 布局同形——
//!   `::tcl_library` 即此路径，pkgconfig scriptdir 同源）。
use std::io;

use std::collections::BTreeMap;
use std::rc::Rc;

/// 一个挂载卷：挂载根 + 解压后的文件树（相对路径 → 内容）。
pub struct ZipMount {
    pub root: String,
    /// Source path (normalized absolute) or `"Memory Buffer"` for mountdata;
    /// `zipfs mount <mountpoint>` returns this.
    pub target: String,
    /// ARCH-TODO F1（2026-12-06）：值 = 'static 字节切片——blob 面直切
    /// BLOB（零拷贝零分配），运行时面（zipfs mountdata）Box::leak。
    /// 卷生命周期 = 进程级（oracle zipfs 同形），泄漏以卷大小为界。
    /// F1 余项（2026-12-06）：表本体 `Rc` 共享——挂载后只读（resolve/
    /// exists/keys 全读面），标准库卷（vendored blob / 覆盖目录 walk）
    /// 进程级物化一次，每 Interp 挂载 = Rc 引用计数一跳（原每 Interp
    /// 844 键重建 BTreeMap）；unmount = 丢引用，卷间隔离不变。
    pub files: Rc<BTreeMap<String, &'static [u8]>>,
}

/// Canonicalize a zipfs mount point: `""` / `"/"` → `//zipfs:/`,
/// `"foo"` / `"/foo"` / `"//zipfs:/foo"` → `//zipfs:/foo`.
pub fn normalize_mountpoint(root: &str) -> String {
    let mut r = root;
    if let Some(rest) = r.strip_prefix("//zipfs:") {
        r = rest;
    }
    let rel = r.trim_start_matches('/');
    if rel.is_empty() {
        "//zipfs:/".to_string()
    } else {
        format!("//zipfs:/{}", rel)
    }
}

#[derive(Default)]
pub struct ZipFs {
    pub mounts: Vec<ZipMount>,
}

impl ZipFs {
    /// 最长前缀命中：路径解析到某个挂载卷的相对路径。
    fn locate<'a>(&'a self, path: &str) -> Option<(&'a ZipMount, String)> {
        let p = path.strip_prefix("//zipfs:/").unwrap_or(path);
        let mut best: Option<(&'a ZipMount, String)> = None;
        for m in &self.mounts {
            let root = m.root.trim_start_matches("//zipfs:/").trim_end_matches('/');
            // 严格前缀：p == root（卷根）或 p = root/<rest>。
            let rel = if p == root {
                String::new()
            } else {
                match p.strip_prefix(&format!("{}/", root)) {
                    Some(r) => r.to_string(),
                    None => continue,
                }
            };
            match best {
                Some((bm, _)) if bm.root.len() >= m.root.len() => {}
                _ => best = Some((m, rel)),
            }
        }
        best
    }

    /// 路径命中文件内容（挂载内相对路径精确匹配）。
    pub fn resolve(&self, path: &str) -> Option<&'static [u8]> {
        let (m, rel) = self.locate(path)?;
        m.files.get(&rel).copied()
    }

    /// 路径存在（挂载根、文件，或某挂载文件的前缀 = 目录）。
    pub fn exists(&self, path: &str) -> bool {
        match self.locate(path) {
            Some((m, rel)) => {
                rel.is_empty()
                    || m.files.contains_key(&rel)
                    || m.files.keys().any(|k| k.starts_with(&format!("{}/", rel)))
            }
            None => false,
        }
    }

    /// 目录判定：挂载卷根或存在以该前缀为目录的挂载文件。
    pub fn is_dir(&self, path: &str) -> bool {
        match self.locate(path) {
            Some((m, rel)) => {
                rel.is_empty() || m.files.keys().any(|k| k.starts_with(&format!("{}/", rel)))
            }
            None => false,
        }
    }

    /// 按 Tcl 路径分段语义（`*` 不跨 `/`）在挂载目录 `dir` 下匹配 `pattern`
    /// （供 `glob -directory //zipfs:... -join * pkgIndex.tcl` 等使用，
    /// 解决 ARCH-TODO N8，让真实 `::tclPkgUnknown` 直接走通 zipfs VFS）。
    pub fn glob_entries(&self, dir: &str, pattern: &str, dirs_only: bool) -> Vec<String> {
        let dirn = dir.trim_end_matches('/');
        let pat_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
        let match_segs = |rel: &str| -> bool {
            if pat_segs.is_empty() {
                return true;
            }
            let segs: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
            segs.len() == pat_segs.len()
                && segs
                    .iter()
                    .zip(pat_segs.iter())
                    .all(|(s, p)| crate::interp::glob_match(p, s))
        };
        let mut out: Vec<String> = Vec::new();
        let mut seen_dirs = std::collections::BTreeSet::new();
        let dir_prefix = format!("{}/", dirn);
        for p in self.list_all() {
            let Some(tail) = p.strip_prefix(&dir_prefix) else {
                continue;
            };
            // Synthesize intermediate directories under `dir`.
            let mut acc = String::new();
            let parts: Vec<&str> = tail.split('/').collect();
            for seg in &parts[..parts.len().saturating_sub(1)] {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(seg);
                if match_segs(&acc) && seen_dirs.insert(acc.clone()) {
                    out.push(format!("{}/{}", dirn, acc));
                }
            }
            if !dirs_only && match_segs(tail) {
                out.push(p);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// 全部挂载文件的全路径清单（卷根 + 相对路径）。
    pub fn list_all(&self) -> Vec<String> {
        let mut out = Vec::new();
        for m in &self.mounts {
            let root = m.root.trim_end_matches('/');
            for k in m.files.keys() {
                out.push(format!("{}/{}", root, k));
            }
        }
        out.sort();
        out
    }

    /// 目录内清单（zipfs find：`dir` 下（含子目录）匹配通配的文件）。
    pub fn find(&self, dir: &str, pattern: &str) -> Vec<String> {
        let dirn = dir.trim_end_matches('/');
        self.list_all()
            .into_iter()
            .filter(|p| {
                let within = p == dirn || p.starts_with(&format!("{}/", dirn));
                within
                    && (pattern.is_empty() || {
                        let tail = p[dirn.len()..].trim_start_matches('/');
                        crate::interp::glob_match(pattern, tail)
                    })
            })
            .collect()
    }

    /// 挂载（内存树形态；mountpoint = //zipfs:/ 开头的卷根）。表入卷
    /// 后只读；调用方可用共享表（标准库卷——进程级物化一次）或一次性
    /// 表（`zipfs mount` 运行时解析面）包 `Rc::new` 传入。
    pub fn mount_tree(&mut self, root: &str, files: Rc<BTreeMap<String, &'static [u8]>>) {
        let norm = normalize_mountpoint(root);
        self.mount_tree_target(&norm, files, &norm);
    }

    pub fn mount_tree_target(
        &mut self,
        root: &str,
        files: Rc<BTreeMap<String, &'static [u8]>>,
        target: &str,
    ) {
        let root = normalize_mountpoint(root);
        self.mounts.retain(|m| m.root != root);
        self.mounts.push(ZipMount {
            root,
            target: target.to_string(),
            files,
        });
    }

    /// Target of the mount at `mountpoint` (exact canonical match), if any.
    pub fn mount_target(&self, mountpoint: &str) -> Option<&str> {
        let norm = normalize_mountpoint(mountpoint);
        self.mounts
            .iter()
            .find(|m| m.root == norm)
            .map(|m| m.target.as_str())
    }

    pub fn is_mounted(&self, mountpoint: &str) -> bool {
        self.mount_target(mountpoint).is_some()
    }

    /// Alternating mountpoint/target pair list (`zipfs mount` with no args).
    pub fn mount_pairs(&self) -> Vec<(String, String)> {
        self.mounts
            .iter()
            .map(|m| (m.root.clone(), m.target.clone()))
            .collect()
    }

    /// 卸载（卷根精确匹配）；返回是否确有卷被卸。
    pub fn unmount(&mut self, root: &str) -> bool {
        let norm = normalize_mountpoint(root);
        let n = self.mounts.len();
        self.mounts.retain(|m| m.root != norm);
        self.mounts.len() != n
    }
}

// ── ZIP 容器解析 ────────────────────────────────────────────────────

fn u16le(d: &[u8], o: usize) -> usize {
    (d[o] as usize) | ((d[o + 1] as usize) << 8)
}
fn u32le(d: &[u8], o: usize) -> u32 {
    (d[o] as u32) | ((d[o + 1] as u32) << 8) | ((d[o + 2] as u32) << 16) | ((d[o + 3] as u32) << 24)
}

/// 解析 ZIP 字节串 → (相对路径, 内容) 列表（目录条目剔除）。
pub fn parse_zip(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    // EOCD 扫描：从尾部 22 字节起向后找 0x06054b50。
    let mut eocd = None;
    let scan_start = data.len().saturating_sub(66 * 1024);
    let mut i = data.len().checked_sub(22).ok_or("empty zip")?;
    loop {
        if u32le(data, i) == 0x0605_4b50 {
            eocd = Some(i);
            break;
        }
        if i == scan_start {
            break;
        }
        i -= 1;
    }
    let eocd = eocd.ok_or("not a zip archive (no EOCD)")?;
    let count = u16le(data, eocd + 10);
    let cd_off = u32le(data, eocd + 16) as usize;

    let mut out = Vec::with_capacity(count);
    let mut p = cd_off;
    for _ in 0..count {
        if p + 46 > data.len() || u32le(data, p) != 0x0201_4b50 {
            return Err("corrupt central directory".to_string());
        }
        let method = u16le(data, p + 10);
        let csize = u32le(data, p + 20) as usize;
        let name_len = u16le(data, p + 28);
        let extra_len = u16le(data, p + 30);
        let comment_len = u16le(data, p + 32);
        let lho = u32le(data, p + 42) as usize;
        let name = String::from_utf8_lossy(&data[p + 46..p + 46 + name_len]).to_string();
        p += 46 + name_len + extra_len + comment_len;

        if name.ends_with('/') {
            continue; // 目录条目
        }
        // 本地头：名字/额外字段长度在中央目录与本地头可能不同——以本地头为准。
        if lho + 30 > data.len() || u32le(data, lho) != 0x0403_4b50 {
            return Err(format!("corrupt local header for {}", name));
        }
        let lname = u16le(data, lho + 26);
        let lextra = u16le(data, lho + 28);
        let dstart = lho + 30 + lname + lextra;
        let dend = dstart.checked_add(csize).ok_or("bad compressed size")?;
        if dend > data.len() {
            return Err(format!("truncated entry {}", name));
        }
        let raw = &data[dstart..dend];
        let content = match method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(raw)
                .map_err(|e| format!("inflate {} failed: {:?}", name, e))?,
            _ => return Err(format!("unsupported compression method {} in {}", method, name)),
        };
        if name.contains('\u{0}') {
            continue;
        }
        out.push((name, content));
    }
    Ok(out)
}

/// 构造 ZIP 容器（stored 条目；CRC32 复用 zlib 模块）。
pub fn build_zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let crc = |d: &[u8]| crate::interp::commands::zlib::crc32(d, 0);
    let mut out = Vec::new();
    let mut central: Vec<(String, u32, usize, usize)> = Vec::new(); // name, crc, csize, lho
    for (name, content) in files {
        let lho = out.len();
        let nb = name.as_bytes();
        let crc_v = crc(content);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mtime
        out.extend_from_slice(&0u16.to_le_bytes()); // mdate
        out.extend_from_slice(&crc_v.to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(nb);
        out.extend_from_slice(content);
        central.push((name.clone(), crc_v, content.len(), lho));
    }
    let cd_start = out.len();
    for (name, crc_v, csize, lho) in &central {
        let nb = name.as_bytes();
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version made
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method
        out.extend_from_slice(&0u16.to_le_bytes()); // mtime
        out.extend_from_slice(&0u16.to_le_bytes()); // mdate
        out.extend_from_slice(&crc_v.to_le_bytes());
        out.extend_from_slice(&(*csize as u32).to_le_bytes());
        out.extend_from_slice(&(*csize as u32).to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(&0u16.to_le_bytes()); // comment
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // int attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
        out.extend_from_slice(&(*lho as u32).to_le_bytes());
        out.extend_from_slice(nb);
    }
    let cd_size = out.len() - cd_start;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cd_size as u32).to_le_bytes());
    out.extend_from_slice(&(cd_start as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

// ── 内存通道（挂载文件的 open/read 面）────────────────────────────

/// 挂载文件的只读内存通道：`open //zipfs:/...` 经此走标准通道机制
/// （read/gets/read_all/eof/seek 全套），写面报错。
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
