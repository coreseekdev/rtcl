//! zlib push 活通道变换 —— `ZlibTransformChannel` 包装实现。
//!
//! 设计（task/pushchan 批）：独立包装实现 [`Channel`]，不动 trait 面、
//! 复用 ChannelReader 管线——`zlib push` 把表内通道换成本包装
//! （config/注册序原位保留），`chan pop` 经 [`Channel::unwrap_transform`]
//! 解包一层。全部读路径（read/gets/chan copy/fcopy/事件泵）对包装透明。
//!
//! oracle 钉形契约（tclsh 9.1.0，pushchan_* 探针为准）：
//! - 写侧：全部压缩输出滞留包装内直至定稿；`flush` 不外送字节（65KB
//!   大写 + flush 后文件 0 字节）；pop/close 定稿（Z_FINISH + 容器尾）
//!   一次写出。字节面与 one-shot 全等（`zlib push gzip` + close 的文件
//!   内容 == `zlib gzip` 同输入——小输入域）。
//! - 读侧：增量排水（read N/gets 跨块）；流尾即变换通道 EOF（底层残余
//!   字节无视，eof=1）；底层 EOF 而流未完 = **楔死态**：read 得已解前
//!   缀后返回空、eof 恒 0、gets 恒 -1、不报错（oracle 实测）。
//! - 错误面（读侧裸消息、errorCode 不动、错误粘滞可重复抛）：gunzip 坏
//!   magic / zlib 坏头 → `incorrect header check`；gzip CRC / ISIZE 尾
//!   校验 → `incorrect data check` / `incorrect length check`；首块
//!   BTYPE=3 → `invalid block type`、stored LEN≠~NLEN → `invalid stored
//!   block lengths`。其余破坏流形态 miniz 无位级分类（DIVERGENCES 归档）。
//! - fconfigure：全查询尾部追加 `-checksum <n> -dictionary <回显>`；
//!   gunzip 换 `-header <gz_header dict>`（memset-0 两态视图，与
//!   `$s header` 同源）。单键查询 -checksum 全模式、-dictionary 除
//!   gunzip、-header 仅 gunzip（严格全名匹配，`-check` 前缀报 bad
//!   option）；set 形不收（只读）。

use std::io;

use crate::channel::{Channel, ZlibSetOutcome, ZlibTransformInfo};
use crate::interp::commands::zlib::{
    adler32 as zlib_adler32, crc32 as zlib_crc32, GzFooterFail, GzPhase, PutFlush, ZErr, ZMode,
    ZStreamState,
};

/// 读侧 zlib 错误的透传标记。read_io_err 以**裸消息**上抛（无
/// `error reading` 前缀、errorCode 置 NONE——oracle 实测：变换通道的
/// 读错误不走 chan 错误壳）。
#[derive(Debug)]
pub struct ZlibReadError(pub String);

impl std::fmt::Display for ZlibReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ZlibReadError {}

/// 解压侧一次底层读入的块长（与 P1/P9 的 READ_CHUNK 同量级）。
const PULL_CHUNK: usize = 64 * 1024;

/// zlib 变换包装：写侧 = 压缩器（输出滞留至定稿），读侧 = 增量解压
/// 排水队列 + 楔死态。引擎复用 zlib.rs 的 [`ZStreamState`]（流命令同
/// 源——字节面/容器尾/校验和语义天然一致）。
/// pull_once 的错误二分（X13/zlib-8.3）：内层瞬态无数据（非阻塞
/// EAGAIN——不粘滞、让回泵程）与致命 zlib/IO 错误（粘滞面）。
enum PullError {
    WouldBlock,
    Fatal(String),
}

pub struct ZlibTransformChannel {
    inner: Box<dyn Channel>,
    engine: ZStreamState,
    /// push 的模式快照（gunzip 的 fconfigure 键面不同）。
    is_gunzip: bool,
    /// push 时 `-dictionary` 的原值（fconfigure 回显；压缩效果未实现
    /// ——miniz 无预置字典支持，DIVERGENCES 在案）。
    dict_echo: String,
    // ── 读侧 ──
    /// 已解压未排水的字节（fill_buf 从这里出）。
    out: Vec<u8>,
    out_pos: usize,
    inner_eof: bool,
    /// 流收束（尾块/尾校验完成）——此后 EOF，底层残余字节无视。
    stream_done: bool,
    at_eof: bool,
    /// 瞬态无数据位（非阻塞内层 EAGAIN——fcopy 源 pending 裁决面）。
    would_block: bool,
    /// 粘滞错误（oracle：坏流后续读重复抛同一错误，eof 恒 0）。
    read_error: Option<String>,
    /// zlib 格式头检查一次性标记（CMF/FLG % 31——miniz 的同类检查在
    /// 引擎内，包装前置检查为了 oracle 文案）。
    zlib_header_checked: bool,
    zlib_header_first_two: Vec<u8>,
    /// 已喂引擎的次数（首块错误分类只在单块域内可信）。
    feed_count: usize,
    /// 首块前 5 字节（BTYPE/stored 长度判别）。
    first_five: Vec<u8>,
    // ── 写侧 ──
    /// flush 前滞留的**原始输入**（oracle：变换 flush 时才喂引擎——
    /// checksum-after-flush 钉形：puts 后 -checksum 恒初值，flush 后
    /// 才动）。
    in_buf: Vec<u8>,
    /// 定稿前滞留的压缩输出（oracle：flush 不外送，pop/close 定稿一次写出）。
    acc: Vec<u8>,
    finalized: bool,
    /// 内层 buffering 模式（Full：puts 滞留至显式 flush；Line：换行即喂引擎；None：即写即喂）。
    buffering: crate::channel::Buffering,
    // ── 读侧校验和（z_stream.adler 视图）──
    /// 解压侧按**引擎产出**累计（oracle 钉形：chan gunzip 中途读 3 字
    /// 节，-checksum 已是全 body 的 crc32——产出向，与流命令的排水向
    /// 不同源；raw inflate 初值恒 0 且不更新）。
    read_checksum: u32,
}

impl ZlibTransformChannel {
    pub(crate) fn new(
        inner: Box<dyn Channel>,
        engine: ZStreamState,
        mode: ZMode,
        dict_echo: String,
        buffering: crate::channel::Buffering,
    ) -> Self {
        ZlibTransformChannel {
            inner,
            engine,
            is_gunzip: mode == ZMode::DecGzip,
            dict_echo,
            out: Vec::new(),
            out_pos: 0,
            inner_eof: false,
            stream_done: false,
            at_eof: false,
            would_block: false,
            read_error: None,
            zlib_header_checked: false,
            zlib_header_first_two: Vec::new(),
            feed_count: 0,
            first_five: Vec::new(),
            in_buf: Vec::new(),
            acc: Vec::new(),
            finalized: false,
            buffering,
            // 解压侧 z_stream.adler 初值（oracle 钉形）：gzip crc 恒 0、
            // **raw inflate 恒 0**（tcl 变换的解压向 raw 视图与流命令
            // 的恒 1 不同源）、zlib 格式 adler 自 1 起；压缩侧走引擎
            //（compress/gzip 初值与 one-shot 同源）。
            read_checksum: if mode.uses_crc() || mode == ZMode::DecRaw {
                0
            } else {
                1
            },
        }
    }

    /// 读侧错误 → 带 [`ZlibReadError`] 标记的 io::Error（read_io_err
    /// 下浮转换后以裸消息上抛）。
    fn zlib_read_error(msg: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, ZlibReadError(msg.to_string()))
    }

    /// 引擎错误的 oracle 文案分类（读侧）。
    fn classify_engine_error(&self, e: ZErr) -> String {
        if self.engine.compressing() {
            // 压缩侧引擎错误（写侧）——不经读路径，落通用文案。
            return e.message.to_string();
        }
        // gz_phase 只在 gunzip 引擎里推进（raw/zlib 恒 NeedHeader——
        // 不看相位，走首块分类）。
        if self.is_gunzip && self.engine.gz_phase() == GzPhase::NeedHeader {
            // gunzip 坏 magic / 头坏段。
            return "incorrect header check".to_string();
        }
        if self.is_gunzip && self.engine.gz_phase() == GzPhase::Footer {
            return match self.engine.gz_footer_fail() {
                Some(GzFooterFail::Crc) => "incorrect data check".to_string(),
                Some(GzFooterFail::Length) => "incorrect length check".to_string(),
                None => "incorrect data check".to_string(),
            };
        }
        // 首块形态分类（单块喂入、零输出域内可信）：BTYPE=3 与 stored
        // LEN≠~NLEN 是 oracle 的两个钉形文案；其余破坏形态 miniz 无位级
        // 分类，落 `invalid block type`（zlib 块级通用文案，归档分歧）。
        if self.feed_count <= 1 && self.out.is_empty() && self.out_pos == 0 {
            if let Some(&b0) = self.first_five.first() {
                let btype = (b0 >> 1) & 3;
                if btype == 3 {
                    return "invalid block type".to_string();
                }
                if btype == 0 && self.first_five.len() >= 5 {
                    let len = u16::from_le_bytes([self.first_five[1], self.first_five[2]]);
                    let nlen = u16::from_le_bytes([self.first_five[3], self.first_five[4]]);
                    if len != !nlen {
                        return "invalid stored block lengths".to_string();
                    }
                }
            }
            return "invalid block type".to_string();
        }
        "invalid block type".to_string()
    }

    /// zlib 格式解压的 CMF/FLG 头检查（前置，为了 `incorrect header
    /// check` 文案；跨块收集首两字节）。gunzip 的头检查在引擎的 gzip
    /// 容器解析内；inflate 是 raw（无头）；只有 decompress（zlib 格式）
    /// 走这里的检查。
    fn pre_check_zlib_header(&mut self, chunk: &[u8]) -> std::result::Result<(), String> {
        if !self.engine.zlib_format() || self.zlib_header_checked {
            return Ok(());
        }
        let need = 2 - self.zlib_header_first_two.len();
        self.zlib_header_first_two
            .extend_from_slice(&chunk[..need.min(chunk.len())]);
        if self.zlib_header_first_two.len() < 2 {
            return Ok(()); // 头两字节未齐——引擎侧继续等
        }
        self.zlib_header_checked = true;
        let cmf = self.zlib_header_first_two[0] as u32;
        let flg = self.zlib_header_first_two[1] as u32;
        if (cmf << 8 | flg) % 31 != 0 {
            return Err("incorrect header check".to_string());
        }
        Ok(())
    }

    /// 从内层拉一块喂引擎、排水进 out。
    fn pull_once(&mut self) -> std::result::Result<bool, PullError> {
        let mut buf = [0u8; PULL_CHUNK];
        let n = self
            .inner
            .read_bytes(&mut buf)
            .map_err(|e| match e.kind() {
                io::ErrorKind::WouldBlock => PullError::WouldBlock,
                _ => PullError::Fatal(e.to_string()),
            })?;
        if n == 0 {
            // n=0 的两义性（zlib-8.5 钉形 2026-12-10）：内层**真 EOF**
            // （文件读尽/管道写端已关）= 楔死态锁存（oracle truncated
            // 钉形）；内层**瞬时无数据**（非阻塞管道 EAGAIN——rtcl 的
            // 管道读此刻回 Ok(0)，写端未关、后续字节到达即产）= 瞬态面
            // 不锁存，读得空、事件再驱（oracle 管道变换同步冲刷的
            // 中途可读形）。以 [`Channel::eof`] 判真 EOF。
            self.inner_eof = self.inner.eof();
            if !self.inner_eof {
                // 瞬态无数据：按 WouldBlock 让出（ensure_data 返空、
                // would_block 置位、事件泵/定时器继续——写端后到的字节
                // 走 fd readable 边沿再驱）。
                return Err(PullError::WouldBlock);
            }
            return Ok(false);
        }
        self.feed_count += 1;
        if self.first_five.len() < 5 {
            let take = 5 - self.first_five.len();
            self.first_five.extend_from_slice(&buf[..take.min(n)]);
        }
        self.pre_check_zlib_header(&buf[..n])
            .map_err(PullError::Fatal)?;
        if let Err(e) = self.engine.put(&buf[..n], PutFlush::None) {
            return Err(PullError::Fatal(self.classify_engine_error(e)));
        }
        // get(-1) 驱动解压（处理 pending 入 out_buf）并整体排水。
        let drained = match self.engine.get(-1) {
            Ok(d) => d,
            Err(e) => return Err(PullError::Fatal(self.classify_engine_error(e))),
        };
        let produced = !drained.is_empty();
        if produced {
            // 解压侧 z_stream.adler 视图按引擎产出累计（oracle 钉形：
            // 中途读 -checksum 已含全部产出——产出向；raw 不计）。
            if !self.engine.compressing() {
                match self.engine_mode_class() {
                    ModeClass::Gzip => {
                        self.read_checksum = zlib_crc32(&drained, self.read_checksum);
                    }
                    ModeClass::Zlib => {
                        self.read_checksum = zlib_adler32(&drained, self.read_checksum);
                    }
                    ModeClass::Raw => {}
                }
            }
            self.out.extend_from_slice(&drained);
        }
        if self.engine.stream_done() {
            self.stream_done = true;
            // 多流拼接（zlib-13.2，oracle Ticket f70ce1fead）：流尾后
            // 引擎 pending 里剩的是内层被 64K 块过读的**下一条流前缀**
            // ——可 seek 的内层（文件）把读位退回流边界，字节归还内层
            // （pop 后的再 push 从边界续读）；不可 seek 的内层（管道）
            // 按楔死态归档语义丢弃。
            let leftover = self.engine.pending_leftover();
            if leftover > 0 {
                let back = self.inner.seek(io::SeekFrom::Current(-(leftover as i64)));
                if back.is_ok() {
                    self.engine.clear_pending();
                }
            }
        }
        Ok(produced)
    }

    /// 解压侧格式判别（校验和函数选择：gunzip→crc32、decompress→
    /// adler32、inflate(raw)→不计）。
    fn engine_mode_class(&self) -> ModeClass {
        if self.is_gunzip {
            ModeClass::Gzip
        } else if self.engine.zlib_format() {
            ModeClass::Zlib
        } else {
            ModeClass::Raw
        }
    }

    /// 保证 out 有可读数据（或到达 EOF/楔死态）。
    fn ensure_data(&mut self) -> io::Result<()> {
        if let Some(msg) = &self.read_error {
            return Err(Self::zlib_read_error(msg));
        }
        self.would_block = false;
        loop {
            if self.out_pos < self.out.len() {
                return Ok(());
            }
            if self.stream_done {
                // 流尾即变换通道 EOF（底层残余字节无视——oracle 钉形）。
                self.at_eof = true;
                return Ok(());
            }
            if self.inner_eof {
                // 楔死态：流未完、底层已尽——不置 EOF、不报错，
                // read 得空/gets 得 -1（oracle truncated 钉形）。
                return Ok(());
            }
            match self.pull_once() {
                Ok(produced) => {
                    if produced {
                        // 数据到位：reader 在空表上预置的 EOF 位撤销
                        //（瞬态面不作 EOF——真实 EOF 走 stream_done）。
                        self.at_eof = false;
                    }
                }
                Err(PullError::WouldBlock) => {
                    // 瞬态无数据（非阻塞内层 EAGAIN）：不置 EOF、不粘滞
                    //——read 得空 / gets -1（iocmd-32.3 的 fcopy 异步泵面：
                    // 数据未达即让回泵程， accept 继续走）。
                    return Ok(());
                }
                Err(PullError::Fatal(msg)) => {
                    self.read_error = Some(msg.clone());
                    return Err(Self::zlib_read_error(&msg));
                }
            }
        }
    }

    fn available(&self) -> &[u8] {
        &self.out[self.out_pos.min(self.out.len())..]
    }

    fn consume(&mut self, n: usize) {
        let n = n.min(self.out.len() - self.out_pos);
        self.out_pos += n;
        if self.out_pos == self.out.len() {
            self.out.clear();
            self.out_pos = 0;
        }
    }

    /// 写侧定稿（pop/close）：滞留输入喂引擎 + Z_FINISH + 容器尾一次
    /// 写出（oracle：输出滞留至此）。幂等——pop 解包与 close 共用。
    fn finalize_write(&mut self) -> io::Result<()> {
        if !self.finalized {
            self.finalized = true;
            if self.engine.compressing() {
                self.feed_engine();
                // 空输入的 Z_FINISH 是唯一放行的空 put（流引擎同款语义）；
                // gzip/zlib 容器头在首个非空 put（或此处的 finalize）发出。
                let _ = self.engine.put(&[], PutFlush::Finish);
                self.acc.extend_from_slice(&self.engine.take_output());
            }
            let mut offset = 0usize;
            while offset < self.acc.len() {
                let n = self.inner.write_bytes(&self.acc[offset..])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "write returned 0"));
                }
                offset += n;
            }
            self.inner.flush()?;
            self.acc.clear();
        }
        Ok(())
    }

    /// 喂引擎（oracle 时序：变换 flush 时才把滞留输入交给引擎——
    /// checksum-after-flush 钉形；产出滞留 acc，不外送）。
    fn feed_engine(&mut self) {
        if self.in_buf.is_empty() {
            return;
        }
        let data = std::mem::take(&mut self.in_buf);
        let _ = self.engine.put(&data, PutFlush::None);
        self.acc.extend_from_slice(&self.engine.take_output());
    }
}

/// 解压格式判别（校验和函数选择）。
enum ModeClass {
    Gzip,
    Zlib,
    Raw,
}

impl ZlibTransformChannel {
    /// 变换层 flush 的真实外送（fconfigure -flush 面）：滞留输入喂引擎
    /// （Sync/Full 冲刷位直达 miniz），产出连旧滞留一并写穿内层——
    /// oracle `fconfigure $fd -flush sync` 后文件即有压缩前缀字节
    ///（flush-comp-sync 钉形 2026-12-10）。Err = (消息, errorCode)。
    fn transform_flush(&mut self, flush: PutFlush) -> Result<(), (String, &'static str)> {
        // PutFlush 非 Copy——put 与哨兵补发按枚举位各自取值。
        let sentinel = match flush {
            PutFlush::None => PutFlush::None,
            PutFlush::Sync => PutFlush::Sync,
            PutFlush::Full => PutFlush::Full,
            PutFlush::Finish => PutFlush::Finish,
        };
        if !self.in_buf.is_empty() {
            let data = std::mem::take(&mut self.in_buf);
            self.engine
                .put(&data, flush)
                .map_err(|e| (e.message.to_string(), "NONE"))?;
            self.acc.extend_from_slice(&self.engine.take_output());
            // 哨兵补发：空输入冲刷使已喂块完整可解（oracle Z_SYNC_FLUSH
            // 契约——管道面 8.5 的中途可读钉形；put 的空输入早退绕行）。
            self.engine
                .flush_only(sentinel)
                .map_err(|e| (e.message.to_string(), "NONE"))?;
            self.acc.extend_from_slice(&self.engine.take_output());
        } else {
            // flush 前无写入的调用面：哨兵单发（幂等语义与 oracle 一致——
            // 空流的 Z_SYNC_FLUSH 也出空 stored 块标记）。
            self.engine
                .flush_only(sentinel)
                .map_err(|e| (e.message.to_string(), "NONE"))?;
            self.acc.extend_from_slice(&self.engine.take_output());
        }
        // 产出外送（含此前滞留的 acc——定稿前唯一的外送点）。
        if !self.acc.is_empty() {
            let mut offset = 0usize;
            while offset < self.acc.len() {
                let n = self
                    .inner
                    .write_bytes(&self.acc[offset..])
                    .map_err(|e| (e.to_string(), "NONE"))?;
                if n == 0 {
                    break;
                }
                offset += n;
            }
            self.acc.drain(..offset);
            let _ = self.inner.flush();
        }
        Ok(())
    }
}

impl Channel for ZlibTransformChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.ensure_data()?;
        let avail = self.available();
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        // 直读路径（trait 完备性兜底——rtcl 的文本读走 fill_buf 块面）。
        let mut line = Vec::new();
        loop {
            self.ensure_data()?;
            let avail = self.available();
            if avail.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            match avail.iter().position(|&b| b == b'\n') {
                Some(k) => {
                    line.extend_from_slice(&avail[..k]);
                    self.consume(k + 1);
                    return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
                }
                None => {
                    line.extend_from_slice(avail);
                    let n = avail.len();
                    self.consume(n);
                    if self.at_eof || self.inner_eof {
                        return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
                    }
                }
            }
        }
    }

    fn read_all(&mut self) -> io::Result<String> {
        let mut acc = Vec::new();
        loop {
            self.ensure_data()?;
            let avail = self.available();
            if avail.is_empty() {
                break;
            }
            acc.extend_from_slice(avail);
            let n = avail.len();
            self.consume(n);
            if self.at_eof {
                break;
            }
        }
        Ok(String::from_utf8_lossy(&acc).into_owned())
    }

    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        // oracle 时序：Full 缓冲把写入滞留到 flush 才喂引擎（checksum
        // 在 flush 后才动——checksum-after-flush 钉形）；Line 见换行即
        // 喂；**None 即写即喂**（zlib-8.9：`-buffering none` 后 puts 即
        // 可查 -checksum 为 adler(body)）；压缩产出再滞留到定稿才外送。
        self.in_buf.extend_from_slice(data);
        let feed_now = self.engine.compressing()
            && match self.buffering {
                crate::channel::Buffering::None => true,
                crate::channel::Buffering::Line => data.contains(&b'\n'),
                crate::channel::Buffering::Full => false,
            };
        if feed_now {
            self.feed_engine();
        }
        Ok(data.len())
    }

    fn set_transform_buffering(&mut self, b: crate::channel::Buffering) {
        self.buffering = b;
    }

    fn clear_at_eof(&mut self) {
        // 用户级 EOF 由下一次读触发（与 pipeline 通道同律，zlib-8.5）。
        self.at_eof = false;
    }

    fn flush(&mut self) -> io::Result<()> {
        // oracle：变换层 flush 喂引擎但**不外送**压缩字节（65KB 大写 +
        // flush 后文件 0 字节钉形）；底层透传（其输出恒空，等价无操作）。
        if self.engine.compressing() {
            self.feed_engine();
        }
        self.inner.flush()
    }

    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        // oracle：变换通道 seek → `error during seek on "x": invalid
        // argument`（EINVAL）。
        Err(io::Error::from_raw_os_error(22))
    }

    fn tell(&mut self) -> io::Result<u64> {
        // oracle：`chan tell` 恒 -1（cmd_tell 把 Err 映射为 -1）。
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no position on transform channel",
        ))
    }

    /// EOF 视图：真 EOF（stream_done/底层尽）——**瞬态 blocked 面不视
    /// EOF**（reader 在空表上预置 at_eof；blocked 位在席 = 让回泵程——
    /// iocmd-8.3 的 fcopy 源 pending 裁决 = blocked && !eof）。
    fn eof(&self) -> bool {
        self.at_eof && !self.would_block
    }

    fn set_at_eof(&mut self) {
        // oracle：zlib 通道 EOF 位 = **流干净终结**面（engine eof()：
        // end_seen + 排水空 + gzip phase Done——pushchan_read/pipe 的
        // clean eof=1 钉形）；截断/坏流/空流错误面 eof 恒 0（
        // pushchan_err e-trunc/e-empty 钉形 2026-12-10——read 管线的
        // set_at_eof 触底位不得越过未终结态）。
        if self.engine.eof() {
            self.at_eof = true;
        }
    }

    /// 读快路径的块面：返回已解压排水队列的连续片段。空表 = 真 EOF 或
    /// 瞬态无数据——瞬态面置 blocked 位、**不落 EOF**（fcopy 源 pending
    /// 裁决 = blocked && !eof——iocmd-8.3 的异步泵面）。
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.ensure_data()?;
        let empty = self.available().is_empty();
        if empty && !self.at_eof && !self.stream_done && !self.inner_eof {
            self.would_block = true;
        }
        Ok(self.available())
    }

    fn buf_consume(&mut self, n: usize) {
        self.consume(n);
    }

    fn close(mut self: Box<Self>) -> io::Result<()> {
        self.finalize_write()?;
        self.inner.close()
    }

    fn close_at_exit(mut self: Box<Self>) -> io::Result<()> {
        // 进程离场路径同定稿（尽力而为，不阻塞离场）。
        let _ = self.finalize_write();
        self.inner.close_at_exit()
    }

    fn is_readable(&self) -> bool {
        self.inner.is_readable()
    }

    fn is_writable(&self) -> bool {
        self.inner.is_writable()
    }

    fn configure(&mut self, cfg: &crate::channel::ChannelConfig) {
        self.buffering = cfg.buffering;
        self.inner.configure(cfg);
    }

    fn channel_type(&self) -> &'static str {
        self.inner.channel_type()
    }

    fn pids(&self) -> Vec<u32> {
        self.inner.pids()
    }

    fn sock_peer_addr(&mut self) -> Option<io::Result<crate::host::NetAddr>> {
        self.inner.sock_peer_addr()
    }

    fn sock_local_addr(&self) -> Option<io::Result<crate::host::NetAddr>> {
        self.inner.sock_local_addr()
    }

    fn sock_connecting(&mut self) -> Option<bool> {
        self.inner.sock_connecting()
    }

    fn sock_error(&mut self) -> Option<Option<io::Error>> {
        self.inner.sock_error()
    }

    fn sock_keepalive(&self) -> Option<io::Result<bool>> {
        self.inner.sock_keepalive()
    }

    /// X13/zlib-8.3（oracle 栈面律）：变换**透明**于阻塞控制——
    /// fcopy 的源非阻塞化（SetChannelOption -blocking）必须落到内层
    /// fd，否则后台拷贝读阻塞（accept 泵无法推进 = 死锁）。
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        self.inner.set_sock_blocking(enable)
    }

    fn input_blocked(&self) -> bool {
        self.would_block
    }

    fn set_input_blocked(&mut self, blocked: bool) {
        self.would_block = blocked;
    }

    fn set_sock_keepalive(&mut self, enable: bool) -> Option<io::Result<()>> {
        self.inner.set_sock_keepalive(enable)
    }

    fn sock_nodelay(&self) -> Option<io::Result<bool>> {
        self.inner.sock_nodelay()
    }

    fn set_sock_nodelay(&mut self, enable: bool) -> Option<io::Result<()>> {
        self.inner.set_sock_nodelay(enable)
    }

    fn flush_deferred(&self) -> bool {
        // full/line 缓冲下 puts 的自动 flush 不喂引擎（full 留到显式 flush；
        // line 由 write_bytes 见 '\n' 喂引擎；none 即写即喂）。
        self.buffering != crate::channel::Buffering::None || self.inner.flush_deferred()
    }

    fn accept_pending(
        &mut self,
    ) -> Vec<io::Result<(Box<dyn crate::host::NetStream>, crate::host::NetAddr)>> {
        self.inner.accept_pending()
    }

    fn sock_local_addrs(&self) -> Option<io::Result<Vec<crate::host::NetAddr>>> {
        self.inner.sock_local_addrs()
    }

    #[cfg(feature = "net")]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        self.inner.watch_handles()
    }

    #[cfg(feature = "net")]
    fn poll_readiness(
        &mut self,
        want_read: bool,
        want_write: bool,
    ) -> Option<crate::channel::Readiness> {
        let has_out = want_read && self.out_pos < self.out.len();
        // 流已干净终结（stream_done/at_eof）= readable-至-EOF 面：处理器
        // 需收到一次「读空 + eof」事件（zlib-8.5 的收尾 {}；与文件通道
        // has_buf 同律——底层 fd 已 HUP 但排水队列空）。
        let at_stream_end = want_read && (self.stream_done || self.at_eof);
        match self.inner.poll_readiness(want_read && !has_out, want_write) {
            Some(mut r) => {
                if has_out || at_stream_end {
                    r.readable = true;
                }
                Some(r)
            }
            None if has_out || at_stream_end => Some(crate::channel::Readiness {
                readable: true,
                writable: false,
            }),
            None => None,
        }
    }

    // ── 变换栈缝 ──

    fn unwrap_transform(&mut self) -> Option<Box<dyn Channel>> {
        // 解包前定稿：滞留压缩输出写回内层（oracle：pop 对未 flush 数据
        // 隐式定稿——pop-unflushed 钉形）。定稿失败不阻塞解包（pop 的
        // oracle 成功面优先；内层状态不受影响）。内层占位换出（原包装
        // 随 pop 丢弃，占位即终结态）。
        let _ = self.finalize_write();
        Some(std::mem::replace(
            &mut self.inner,
            Box::new(crate::channel::SinkChannel),
        ))
    }

    fn zlib_transform_info(&self) -> Option<ZlibTransformInfo> {
        Some(ZlibTransformInfo {
            // z_stream.adler 视图：压缩侧 = 引擎输入向（flush 喂引擎时
            // 更新——oracle checksum-after-flush 钉形）；解压侧 = 产出向
            //（中途读即含全部产出——oracle gunzip-checksum-mid 钉形）。
            checksum: if self.engine.compressing() {
                self.engine.checksum()
            } else {
                self.read_checksum
            },
            // -dictionary 键：gzip 形无（gunzip 单键报 bad option、gzip
            // 全查询无此键——zlib-8.7 oracle 钉形），其余模式有（回显
            // push 的 -dictionary 原值）。
            dict: if self.engine.gzip_format() {
                None
            } else {
                Some(self.dict_echo.clone())
            },
            // -header 键：仅 gunzip（memset-0 两态视图，流命令 $s header
            // 同源）。gzip 写侧的 -header 不回显（oracle 单键查询 bad
            // option 钉形）。
            header: if self.is_gunzip {
                Some(self.engine.gz_header_view())
            } else {
                None
            },
            // 设置面 bad-option 尾段（oracle ZlibTransformSetOption 的
            // per-mode 列表，实测钉形 2026-12-10）。
            set_extra: if self.engine.compressing() {
                if self.engine.gzip_format() {
                    "or -flush"
                } else {
                    "-dictionary, or -flush"
                }
            } else if self.engine.gzip_format() {
                "-flush, or -limit"
            } else {
                "-dictionary, or -limit"
            },
        })
    }

    fn zlib_transform_set_option(&mut self, option: &str, value: &str) -> Option<ZlibSetOutcome> {
        Some(match option {
            // -flush：仅压缩侧（oracle haveFlushOpt = DEFLATE）；解压侧
            // 落 Bad（per-mode 列表——flush-decomp-rd 钉形）。
            "-flush" if self.engine.compressing() => match value {
                "full" => match self.transform_flush(PutFlush::Full) {
                    Ok(()) => ZlibSetOutcome::Ok,
                    Err((msg, error_code)) => ZlibSetOutcome::Err { msg, error_code },
                },
                "sync" => match self.transform_flush(PutFlush::Sync) {
                    Ok(()) => ZlibSetOutcome::Ok,
                    Err((msg, error_code)) => ZlibSetOutcome::Err { msg, error_code },
                },
                _ => ZlibSetOutcome::Err {
                    msg: format!("unknown -flush type \"{value}\": must be full or sync"),
                    error_code: "TCL VALUE FLUSH",
                },
            },
            // -dictionary：非 gzip 形（compress/decompress）接受——回显
            // 更新（oracle dict-comp/dict-decomp-rd 钉形 0||）；压缩效果
            // miniz 无预置字典支持（DIVERGENCES 在案）。gzip 形落 Bad
            //（dict-gzip 钉形：列表只到 -flush）。
            "-dictionary" if !self.engine.gzip_format() => {
                // 解压变换的设置面：预设字典**生效**（FDICT 头识别/
                // 剥离——zlib-8.12 的 fconfigure 后置字典面）；压缩侧
                // 头未出时同样落引擎（FDICT 头字节）。
                self.engine.set_dictionary(value.as_bytes().to_vec());
                self.dict_echo = value.to_string();
                ZlibSetOutcome::Ok
            }
            // -limit：仅解压侧值校验（oracle 先值后转发：70000 越界 =
            // READLIMIT 错、5 合法 = 转发父通道 → file 无 setproc =
            // bad option——limit-decomp-rd 钉形）。压缩侧落 Bad
            //（limit-comp 钉形）。
            "-limit" if !self.engine.compressing() => match value.parse::<i64>() {
                Ok(n) if (1..=65536).contains(&n) => ZlibSetOutcome::Bad,
                _ => ZlibSetOutcome::Err {
                    msg: "-limit must be between 1 and 65536".to_string(),
                    error_code: "TCL VALUE READLIMIT",
                },
            },
            _ => ZlibSetOutcome::Bad,
        })
    }
}
