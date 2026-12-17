# HostVfs / 通道内化 / 启动注入服务（Phase 1 架构重构）

> 分支：`feat/wasm-world`。方向来自用户裁定：file/io/channel/encoding
> 先重构降低解耦风险；native 与 wasm 统一走 SQLite-VFS 式抽象文件接口，
> VFS 实例在解释器启动时给出，网络同样服务化；`chan_io` 抽象内化在
> 解释器内（不拆外部模块）；调试状态（trace/info）、子解释器复用与 TclOO
> 解耦在后续阶段（Phase 2-4）。

## 1. HostVfs / VfsFile（SQLite-VFS 风格句柄）

`crates/rtcl-vm/src/host.rs` 演进既有 `HostFs`（`pub use HostFs as HostVfs`）：

- `HostFs`（= HostVfs）所有方法改为 `&self`，实例可按 `Rc<dyn HostFs>`
  在解释器/子解释器间共享；宿主命名空间/目录操作：
  `open(path, mode, spec, perms) -> Box<dyn VfsFile>`、`stat_full`、
  `mkdir/mkdir_mode`、`delete/rename/copy`、`list_dir`、`pwd/cd`、
  `read_file/read_file_bytes/write_file_bytes`、`tempfile/temp_dir`、
  `set_times`、`read_link/symlink/hard_link/chmod/chown/make_fifo`。
- **`VfsFile`** 只提供裸字节文件句柄：`read/write/flush/seek/tell/truncate/
  size/sync/close`（unix 可暴露 `raw_fd` 供 native dup/事件环使用）。
  `HostFs::open` 不再返回 Tcl `Channel`；`VfsOpenSpec` 承载结构化打开
  flags（read/write/append/seek_to_end/create/truncate/exclusive/binary）。
- `NativeFs`：完整 std::fs VFS 后端，**会话 cwd 存在实例内
  （`RefCell<PathBuf>`）**，不再调用进程全局 `std::env::set_current_dir`；
  多个解释器/world 的 `cd` 隔离；创建时继承进程当前 cwd 保持 tclsh 行为。
- `JsFs`（`crates/rtcl-wasm/src/fs_bridge.rs`）：实现同一 VFS 契约，
  返回 `JsVfsFile`（原 `JsChannel` 的字节方法收窄为 VfsFile）；JS handle
  对象只做原始 read/write/seek/tell/close，不再承担 Tcl 通道协议。
- 启动注入：`Interp::new_with_host_fs(fs)` /
  `Interp::new_with_host_fs_and_net(fs, net)` 在 boot 前挂载 VFS；
  `Interp::new()` 默认 `NativeFs::new()`；wasm 新增
  `rtcl_new_handle_with_fs(fs)` / `rtcl_new_handle_bare_with_fs(fs)`
  在 `Interp` 构造前注册 `JsFs`；`RtclHandle::set_fs` 保留兼容并替换实例。
- `HostServices`：`host_fs: Rc<dyn HostFs>`、`http: Rc<dyn HostHttp>`、
  `net: Rc<dyn HostNet>`、console/clock 已 Rc；`Interp::inherit_from`
  现在共享 VFS/HTTP/Net 实例（此前子解释器会重建 NativeFs、丢失宿主 VFS）。

## 2. 通道内化 / FileChannel 包装 VfsFile

- `channel.rs` 新增 `VfsIo`（Read/Write/Seek 适配任意 `VfsFile`），
  `FileChannel` 的 `FileMode` 改为 `BufReader<VfsIo>` / `VfsIo`；所有
  缓冲、行读、行结束翻译、编码、seek/tell、append/ReadWrite 逻辑保持
  逐字不变，后端从 std::fs::File/JS 通道解耦为 VFS 句柄。
- `channel::open_file_channel_vfs(host, path, mode, perms)` 在通道层解析
  Tcl access 串、传结构化 `VfsOpenSpec` 给 VFS、返回内部 `FileChannel`；
  `cmd_open` 改走此入口；`file_channel_from_vfs` 供 `file tempfile`
  独占创建后直接挂入通道表。旧 `ChannelTable::open_file` 保留兼容。
- `chan_io` 命令仍在解释器内部：`fconfigure -stat` 改读
  `host_fs.stat_full`（不再 `std::fs::metadata`）；通道表/变换/编码/
  reflected/copy 逻辑均在解释器内，只有 VFS/network 是宿主边界。

## 3. 命令层去 std::fs 直连（本轮范围）

`interp/commands/io.rs`：
- `file copy` 递归 / symlink / FIFO：`host_fs.symlink/make_fifo/copy`；
- `file link` 读写链接/创建：`host_fs.read_link/symlink/hard_link/stat_full`；
- `file tempfile/tempdir`：`host_fs.open`（exclusive）+ `temp_dir()` +
  `mkdir_mode(0o700)`；`file attributes` 权限/属主：`host_fs.chmod/chown`；
- zipfs→native 复制：`host_fs.mkdir/write_file_bytes/read_file_bytes`；
- `force_make_tree_writable` 改经 host_fs stat/chmod；
`interp/commands/misc.rs`：`::tcl::zipfs::mkzip/lmkzip/read` 走
`host_fs.read_file_bytes/stat_full/write_file_bytes`；`info frame` 相对
文件名绝对化用 `host_fs.pwd()`；`interp create` 的 `TCL_LIBRARY/init.tcl`
读取走父解释器 `host_fs.read_file`。
`interp/commands/chan_io.rs`：`-stat` 走 VFS；exec pipe/redirect 专属的
native fd 处理保留在 `#[cfg(all(unix, feature="exec"))]` 的 `HostExec`
路径（后续阶段归入 HostExec/HostFd VFS 适配）。
`os.rs` 的 HOME/tempdir env 读取与 `misc.rs` zipfs 内建镜像/`current_exe`
等平台查询暂留待 HostEnv/后续增量。

## 4. 网络服务骨架

`host.rs` 新增 `NetStream` / `NetListener` / `HostNet`（connect/listen +
NetConnectOptions/NetListenOptions）与 `NullNet`、`NativeNet`
（std::net::TcpStream/TcpListener 基础阻塞实现）；`HostServices.net` 启动
注入/子解释器共享；`Interp::set_host_net`；`rtcl-native --features net`
`install` 注入 `NativeNet`。现有 `socket` 命令通道实现仍走既有 native
TCP 通道代码（后续把 TcpChannel/TcpServerChannel 改包 HostNet 的
NetStream/NetListener，再接通 wasm/JS 网络桥）。

## 5. 验证

- `cargo test -p rtcl-vm --lib`：**954 passed**（含新增
  `host::vfs_tests::commands_use_injected_vfs_and_child_shares_it`：
  MockVfs 上完成 file mkdir/open/puts/read/size/copy + 子解释器共享 VFS；
  `native_vfs_cwd_is_per_instance`：两个 NativeFs 的 cd 互不影响）。
- `cargo test -p rtcl-wasm --lib` 4/4；`cargo check -p rtcl-cli`、
  `cargo check -p rtcl-native --features net`、wasm32 check 通过。
- `./build.sh --world --compiler` 成功（引擎 raw 4,571,788 / opt 3,598,564
  / gzip 1,404,374 B）；`test.js` 26/26、`test-world.mjs` 111/111、
  `test-worker.mjs` 3/3、`judge/crash-wasm.mjs` ALL PASS (52)。

## 6. Phase 1b：HostHandle 句柄抽象（fd → handler）

把通道/子进程接口中的裸 OS fd 收束为实现无关句柄：

- `host.rs` 新增 `HostHandle` trait（`duplicate` / `poll_ready` 返回
  `HandleReadiness` / unix 可选能力 `raw_fd` 与 `duplicate_owned_fd`）
  及 `BorrowedFdHandle`/`OwnedFdHandle` 适配器；`poll_ready` 以
  `libc::poll` 实现阻塞/超时探测。没有 fd 的宿主句柄（未来 wasm/Js）
  只需实现 read/write 等待语义即可，不依赖 OS fd。
- `Channel::dup_for_child` 返回 `Option<Box<dyn HostHandle>>`；文件、
  TCP、pipe、std 通道的内部 `dup_raw`/`OwnedFd` 返回全部换成句柄；
  `Channel::watch_handles` 取代旧 `watch_fds`，事件泵内部才经
  `raw_fd()` 提取 native pollfd（zlib 变换通道透传内层句柄）。
- `chan_io::Target::Chan` 与 `exec_cmd` 重定向表项改为持有
  `Box<dyn HostHandle>`；`exec` 仅在 spawn 边界经 `duplicate_owned_fd`
  取 OS fd（无此能力的宿主句柄报 Unsupported 而非假设 fd）。
- 验证：`cargo test -p rtcl-vm --lib` 954/954；default 特性 `cargo check`
  与 wasm32 `cargo check -p rtcl-wasm` 通过。

下一增量：socket 元数据（`SocketAddr`/`TcpStream`）抽象为 `NetAddr` /
HostNet 传输，并接通注入的 `HostNet`。
