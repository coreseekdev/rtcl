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
- 启动注入：统一的 `Interp::new_with_options(InterpOptions { mounts, net })`
  在 boot 前挂载多个 VFS 并注入宿主网络服务；`Interp::new()` 等价默认
  options（默认宿主文件系统，如 `NativeFs` 于 `/`）。`mounts` 允许同时
  传入多个 `(prefix, Box<dyn HostFs>)` 实例，按绝对路径前缀挂载（Linux
  mount 语义，如 `/`、`/llm`、`/tmp` 同时存在，最长前缀路由，见
  `LLM-VFS-2026-12.md` §1.2）；`net` 为 `Option<Box<dyn HostNet>>`。
  不再提供按组合爆炸增长的 `new_with_*` 构造变体（无
  `new_with_host_fs`/`new_with_mounts`/`new_with_mounts_and_net` 等）。
  **mount 表在构造时固定，当前不支持运行时修改**（无 `set_mounts`；
  `MountTable` 的 `mount/umount` 为内部私有面）。native 已落地
  （host::MountTable）；wasm 侧 options 入口已接入：
  `rtcl_new_handle_with_options({ mounts: [{ prefix, fs }, ...] })` /
  `rtcl_new_handle_bare_with_options`（旧 `rtcl_new_handle_with_fs` 单实例
  构造变体已删除；`RtclHandle::set_fs` 运行期 VFS 替换仍保留）。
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

## 7. Phase 1b：socket 传输抽象为 NetAddr / NetStream / NetListener 并注入

- `NetAddr { ip, hostname, port }` 取代 `std::net::SocketAddr` 作为通道
  元数据（`Channel::sock_peer_addr/sock_local_addr/sock_local_addrs`、
  `accept_pending` 返回 `NetAddr`）；`-peername/-sockname` 的渲染不再依赖
  native getnameinfo（由后端在 NetAddr 中给出 hostname）。
- `NetStream`/`NetListener` 扩展为完整传输契约：连接状态
  `connect_state(ConnectState)` / `take_connect_error` / `socket_error` /
  `shutdown_side` / `poll_ready` / `watch_handles` / `dup_handle` /
  keepalive/nodelay；`HostNet::connect/listen` 返回 `NetOpenError`
  （message 或 errno），`listen` 支持 wildcard 多端点 `local_addrs`。
- `TcpChannel` 只持有 `Option<Box<dyn NetStream>>`，`TcpServerChannel` 只
  持有 `Box<dyn NetListener>`；缓冲/编码/EOL/async 补齐/半关/事件泵逻辑
  留在解释器通道层。原 native raw socket 实现（async connect、本地
  bind、wildcard 双族 listen、端口 0 跨族同步、SO_ERROR/keepalive/
  nodelay）收进 `host.rs::NativeNet`；`std::net` 不再外泄到 channel/命令层。
- `ChannelTable` 持有 `Rc<dyn HostNet>` 并随 `Interp::new*` 注入；默认
  native 构建选 `NativeNet`，wasm/自定义宿主可注入自己的 HostNet；
  `set_host_net` 与子解释器 `inherit_from` 同步更新通道表（共享实例）。
- 新增 `host::net_tests::socket_commands_use_injected_net_and_child_shares_it`：
  MockNet 上完成 `socket`/`gets`/`puts`/`flush`/`-peername` 且子解释器共享
  同一 MockNet；不触达 OS socket。
- 验证：`cargo test -p rtcl-vm --lib` 954/954（HostNet 改造后）+ net_tests
  1/1；`cargo check -p rtcl-wasm --target wasm32-unknown-unknown`、
  reduced features（无 net / net+exec）、`rtcl-native --features net` 通过；
  debug rtcl 对 sockev_* / chan_io_p23 / g2_buffered_readevent / x13_interp_share
  / pushchan_pipe 探针 smoke 全部 rc=0 且行为保持。

## 8. Phase 2：DebugState/DebugView 与 trace/info 命令视图解耦

按“调试寄存器”边界拆分核心状态记录与命令解析/渲染：

- 新增 `interp/debug.rs`:
  - `DebugState` 接管原 `TraceState`（变量 trace 宿主计数、重入守卫、
    command/execution trace 注册表、xtrace 回调等），`Interp.trace`
    字段更名为 `Interp.debug`；核心仍直访字段保持热路径零间接。
  - `DebugView<'a>` / `DebugSnapshot` / `DebugFrameRegister` /
    `TraceRegisters` 只读寄存器视图：命令计数、当前源/行、TIP #280
    命令帧寄存器（类型/文件绝对化/行/命令文本/level 键/proc/lambda）、
    错误状态（errorInfo/errorCode/errorStack）、trace 注册摘要。
    `Interp::debug_snapshot()` 提供稳定只读快照供宿主/未来调试模块读取。
  - `DebugState` 提供命令视图唯一写入 API：`register_command_trace` /
    `unregister_command_trace` / `command_traces` / `register_exec_trace` /
    `unregister_exec_trace` / `exec_traces`，视图层不再 take/restore 内部表。
  - 原 `commands/trace.rs` 中的 trace 触发引擎（exec_fire_*、
    exec_step_begin/end、fire_cmd_traces、rekey/wipe 等）迁入
    `interp/debug.rs`，核心触发逻辑与命令解析彻底分离。
- 新增 `commands/debug/` 命令视图层：
  - `debug/trace.rs`（原 commands/trace.rs）只保留 trace 命令参数解析、
    错误文案/渲染，通过 DebugState 注册/查询 API 操作 trace；模块经
    `commands::trace` 重新导出保持注册/引用路径兼容。
  - `debug/info.rs` 提取 `info cmdcount/errorstack/level/frame/stacktrace`
    五个调试寄存器子命令，经 `DebugView` 读状态并渲染；`misc::cmd_info`
    在子命令解析后先转发该视图层（其余 info 子命令保持原位）。
- 验证：新增 `debug::tests::debug_snapshot_reads_trace_and_error_registers`；
  `cargo test -p rtcl-vm --lib` **956/956**；misc 单元 80/80、debug/trace
  单元 17/17；wasm32 cargo check 通过；40 个含 trace/info 探针与 base
  二进制逐字节对比仅进程号差异（无行为回归）。

## 9. Phase 3：RuntimeShared + fork_child 启动蓝图复用

子解释器不再重放标准库脚本，改为主解释器启动模板共享：

- 新增 `interp/runtime.rs`：
  - `RuntimeShared` 挂在 `Interp.shared: Rc<RuntimeShared>`：解释器树共享
    同一 `oo_counter` 与一份不可变 `BootBlueprint`。
  - 根解释器构造时在 `load_stdlib` 前捕获 `BootPre`（命名空间注册序/
    unknown/path 基线），`load_stdlib` + `seed_command_order` 后捕获
    `BootBlueprint`：标准库完成后的 `CommandTable`（克隆共享
    `Rc<ProcDef>`/`Rc<EnsembleDef>`/已编译 `Rc<ByteCode>`；命令/元数据
    表精确保持 tclsh 启动序）、非 `::oo*` 命名空间元数据与新增注册序、
    namespace unknown/path 增量、`PackageState`、全局 VarArena（克隆值
    共享 Rc 字符串；应用时保留子解释器新读的 `env`/`tcl_platform` 数组）、
    `command_categories`/`command_meta`、`tier1_epoch`。
  - `BootBlueprint::apply` 把这些模板套到子解释器骨架：命令表/变量表等
    可变状态 child-local，`ProcDef`/`ByteCode`/Ensemble 模板 Rc 共享；
    `::oo::ObjN` 动态命名空间由子解释器自己的 `oo::init` 按共享计数器
    生成（模板只合并非 `::oo*` 命名空间，避免基址串扰）。
- `Interp` 构造拆分：`new_bare_with_shared` 构造 pre-stdlib 骨架
  （builtins/特殊变量/OO core）；`new_with_oo_counter_and_host` 负责
  完整启动并发布蓝图；新增 `Interp::fork_child(parent)`：骨架 →
  `inherit_from`（宿主服务/限额/zipfs/raw_strings 共享）→ 套用父树蓝图，
  蓝图缺失（父启动失败）时退回完整启动路径。
- `interp create`（`commands/interp_cmd.rs`）改用 `Interp::fork_child`，
  删除重复 `inherit_from`；CLI 变量清理、`TCL_LIBRARY` 预初始化脚本与
  `-safe` 隐藏面保持原序。
- 新增 `runtime::tests::fork_child_shares_blueprint_and_isolates_state`：
  验证 stdlib `ProcDef` Rc 共享（`Rc::ptr_eq`）、子解释器只继承纯净
  启动面（不继承父用户 proc）、子修改不泄漏父、OO creationid 继续共享
  计数序列。
- 验证：`cargo test -p rtcl-vm --lib` 956/956（切 fork_child 后全量）；
  runtime 单测 1/1；wasm32/reduced feature check 通过；debug rtcl
  `interp create` 冒烟（子命令/命名空间/全局变量/package/tcl_library/
  OO class 创建调用）与 100 次 create/delete ≈0.93s 通过。

## 10. Phase 4：ObjectSystem 钩子边界与 TclOO 可选 feature

- 新增 `interp/object_system.rs`：
  - 定义核心 `ObjectSystem` hook trait（全部方法带 no-op 默认实现）与
    `NoObjectSystem`（ZST），`ObjectState` 按 feature 别名到
    `commands::oo::OoState` 或 `NoObjectSystem`；`ObjectActiveMethod` 同样
    按 feature 提供不透明协程快照类型。
  - 核心只经 `object_system::*` 钩子访问对象系统：命名空间生命周期
    （`is_object_ns`/`is_delegate_parent_ns`/`record_ns_insert/delete`/
    `ns_has_delegate_child`/`oo_namespace_children_keys`）、命令/帧生命周期
    （`has_virtual_my*`/`prelink_ns_name`/`frame_keys*`/`in_define_body_at`/
    `define_cmd_prefix_active`/`take|restore_renamed_my_commands`/`obj_contains`/
    `is_hidden_ns_cmd`）、协程语境（`take|restore_active_methods`/
    `ctx_suspend|ctx_resume`/`prop_cfg_busy`/`next_frame_active_at`）、
    bytecode/info 视图（`bytecode_*`/`cmd_info_entry`/`cmd_namespace_entry`）。
    核心源码不再出现 `commands::oo::` 或直接访问 OoState 字段；关闭 feature
    时核心仍以同一接口编译。
- `commands::oo` 整模块由 `oo` feature 门控；`rtcl-vm` 新增 `oo` feature
  并纳入 `rtcl_std`/`embedded`（默认开启，既有构建/命令面不变）；
  `rtcl-core`/`rtcl-wasm` 增加 `oo` 透传并纳入 std-track/core/wasi 轨。
- 验证：
  - `cargo test -p rtcl-vm --lib` **958/958**（含默认 oo 下的
    `object_system_hooks_expose_tcloo_surface`）；不启用 oo 构建下
    `object_system_hooks_are_noop_without_oo_feature` 通过（`info commands
    ::oo::*` 为空、`oo::class` 不存在），no-oo 配置 `cargo test` 1/1。
  - `cargo check`：rtcl-cli / rtcl-native --features net / rtcl-wasm
    wasm32 target / no-oo 组合通过。
  - 体积（同 features 集合，wasm32 release）：带 oo raw **4,595,529 B** /
    wasm-opt -Oz **3,941,506 B**；关闭 oo raw **4,106,240 B** / opt
    **3,514,552 B**——去掉 **489,289 B raw（10.65%）/ 426,954 B opt
    （10.83%）**。
  - `build.sh --world` 全量管线：raw 4,595,593 / opt 3,619,566 / gzip
    1,414,451 B；Node 测试 test.js 26/26、test-world 111/111、
    test-worker 3/3、crash-wasm 52/52。
