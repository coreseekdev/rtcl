# rtcl ↔ Tcl 9.1 命令参考（docs/commands）

> 对标 oracle：tclsh **9.1.0**（`.refer/tcl910/inst/bin/tclsh9.1`，
> `bash tools/setup-tcl91.sh` 备齐参考树）。每命令一个文件，名字空间
> 作前缀（`::` → `-`）：`string.md`、`oo-define-method.md`、
> `tcl-mathop-op-add.md`。状态徽章：
> ✅ 两端一致 ｜ 🧪 在册但有已知差异记录 ｜ ❌ rtcl 缺失 ｜ ➕ rtcl 扩展。

## 统计（boot 清单面，实测口径）

| 状态 | 数量 |
|---|---|
| ✅ | 280 |
| 🧪 | 42 |
| ❌ | 213 |
| ➕ | 46 |
| 合计 | 581 |

双端一致面：顶层命令 117/117、`::tcl::mathop` 27、`::tcl::dict` 22、
`::oo` 全家（14+18+12+7+15+14）、`patchlevel` 9.1.0。

## ① 缺失（oracle 在册、rtcl 缺面）

归属 TODO.md「T10 清单对齐」逐项台账；按族聚合：

| 族 | 数量 |
|---|---|
| `::tcl::file::*` | 37 |
| `::tcl::info::*` | 27 |
| `::tcl::string::*` | 23 |
| `::tcl::chan::*` | 20 |
| `::tcl::namespace::*` | 19 |
| `::tcl::zipfs::*` | 16 |
| `::tcl::clock::*` | 14 |
| `::tcl::array::*` | 13 |
| `::tcl::zlib::*` | 10 |
| `::tcl::encoding::*` | 7 |
| `::tcl::timer::*` | 6 |
| `::tcl::unsupported::*` | 6 |
| `::tcl::binary::*` | 4 |
| `::tcl::process::*` | 4 |
| `::tcl::unicode::*` | 4 |
| `::tcl::prefix::*` | 3 |

最大族明细（`::tcl::*` 平行拆分命令形态，如 `::tcl::string::length`）：

- `::tcl::file::*`：`::tcl::file::atime`、`::tcl::file::attributes`、`::tcl::file::channels`、`::tcl::file::copy`、`::tcl::file::delete`、`::tcl::file::dirname`、`::tcl::file::executable`、`::tcl::file::exists`、`::tcl::file::extension`、`::tcl::file::home`、`::tcl::file::isdirectory`、`::tcl::file::isfile`、`::tcl::file::join`、`::tcl::file::link`、`::tcl::file::lstat`、`::tcl::file::mkdir`、`::tcl::file::mtime`、`::tcl::file::nativename`、`::tcl::file::normalize`、`::tcl::file::owned`、`::tcl::file::pathtype`、`::tcl::file::readable`、`::tcl::file::readlink`、`::tcl::file::rename`、`::tcl::file::rootname`、`::tcl::file::separator`、`::tcl::file::size`、`::tcl::file::split`、`::tcl::file::stat`、`::tcl::file::system`、`::tcl::file::tail`、`::tcl::file::tempdir`、`::tcl::file::tempfile`、`::tcl::file::tildeexpand`、`::tcl::file::type`、`::tcl::file::volumes`、`::tcl::file::writable`
- `::tcl::info::*`：`::tcl::info::args`、`::tcl::info::body`、`::tcl::info::cmdcount`、`::tcl::info::cmdtype`、`::tcl::info::commands`、`::tcl::info::complete`、`::tcl::info::constant`、`::tcl::info::consts`、`::tcl::info::coroutine`、`::tcl::info::default`、`::tcl::info::errorstack`、`::tcl::info::exists`、`::tcl::info::frame`、`::tcl::info::functions`、`::tcl::info::globals`、`::tcl::info::hostname`、`::tcl::info::level`、`::tcl::info::library`、`::tcl::info::loaded`、`::tcl::info::locals`、`::tcl::info::nameofexecutable`、`::tcl::info::patchlevel`、`::tcl::info::procs`、`::tcl::info::script`、`::tcl::info::sharedlibextension`、`::tcl::info::tclversion`、`::tcl::info::vars`
- `::tcl::string::*`：`::tcl::string::cat`、`::tcl::string::compare`、`::tcl::string::equal`、`::tcl::string::first`、`::tcl::string::index`、`::tcl::string::insert`、`::tcl::string::is`、`::tcl::string::last`、`::tcl::string::length`、`::tcl::string::map`、`::tcl::string::match`、`::tcl::string::range`、`::tcl::string::repeat`、`::tcl::string::replace`、`::tcl::string::reverse`、`::tcl::string::tolower`、`::tcl::string::totitle`、`::tcl::string::toupper`、`::tcl::string::trim`、`::tcl::string::trimleft`、`::tcl::string::trimright`、`::tcl::string::wordend`、`::tcl::string::wordstart`
- `::tcl::chan::*`：`::tcl::chan::blocked`、`::tcl::chan::close`、`::tcl::chan::copy`、`::tcl::chan::create`、`::tcl::chan::eof`、`::tcl::chan::event`、`::tcl::chan::flush`、`::tcl::chan::gets`、`::tcl::chan::isbinary`、`::tcl::chan::names`、`::tcl::chan::pending`、`::tcl::chan::pipe`、`::tcl::chan::pop`、`::tcl::chan::postevent`、`::tcl::chan::push`、`::tcl::chan::puts`、`::tcl::chan::read`、`::tcl::chan::seek`、`::tcl::chan::tell`、`::tcl::chan::truncate`
- `::tcl::namespace::*`：`::tcl::namespace::children`、`::tcl::namespace::code`、`::tcl::namespace::current`、`::tcl::namespace::delete`、`::tcl::namespace::ensemble`、`::tcl::namespace::eval`、`::tcl::namespace::exists`、`::tcl::namespace::export`、`::tcl::namespace::forget`、`::tcl::namespace::import`、`::tcl::namespace::inscope`、`::tcl::namespace::origin`、`::tcl::namespace::parent`、`::tcl::namespace::path`、`::tcl::namespace::qualifiers`、`::tcl::namespace::tail`、`::tcl::namespace::unknown`、`::tcl::namespace::upvar`、`::tcl::namespace::which`
- `::tcl::zipfs::*`：`::tcl::zipfs::Find`、`::tcl::zipfs::canonical`、`::tcl::zipfs::exists`、`::tcl::zipfs::find`、`::tcl::zipfs::info`、`::tcl::zipfs::list`、`::tcl::zipfs::lmkimg`、`::tcl::zipfs::lmkzip`、`::tcl::zipfs::mkimg`、`::tcl::zipfs::mkkey`、`::tcl::zipfs::mkzip`、`::tcl::zipfs::mount`、`::tcl::zipfs::mountdata`、`::tcl::zipfs::root`、`::tcl::zipfs::tcl_library_init`、`::tcl::zipfs::unmount`
- `::tcl::clock::*`：`::tcl::clock::ConvertLocalToUTC`、`::tcl::clock::GetDateFields`、`::tcl::clock::GetJulianDayFromEraYearMonthDay`、`::tcl::clock::GetJulianDayFromEraYearWeekDay`、`::tcl::clock::add`、`::tcl::clock::catch`、`::tcl::clock::clicks`、`::tcl::clock::format`、`::tcl::clock::getenv`、`::tcl::clock::microseconds`、`::tcl::clock::milliseconds`、`::tcl::clock::monotonic`、`::tcl::clock::scan`、`::tcl::clock::seconds`
- `::tcl::array::*`：`::tcl::array::anymore`、`::tcl::array::default`、`::tcl::array::donesearch`、`::tcl::array::exists`、`::tcl::array::for`、`::tcl::array::get`、`::tcl::array::names`、`::tcl::array::nextelement`、`::tcl::array::set`、`::tcl::array::size`、`::tcl::array::startsearch`、`::tcl::array::statistics`、`::tcl::array::unset`
- `::tcl::zlib::*`：`::tcl::zlib::adler32`、`::tcl::zlib::compress`、`::tcl::zlib::crc32`、`::tcl::zlib::decompress`、`::tcl::zlib::deflate`、`::tcl::zlib::gunzip`、`::tcl::zlib::gzip`、`::tcl::zlib::inflate`、`::tcl::zlib::push`、`::tcl::zlib::stream`
- `::tcl::encoding::*`：`::tcl::encoding::convertfrom`、`::tcl::encoding::convertto`、`::tcl::encoding::dirs`、`::tcl::encoding::names`、`::tcl::encoding::profiles`、`::tcl::encoding::system`、`::tcl::encoding::user`
- `::tcl::timer::*`：`::tcl::timer::at`、`::tcl::timer::cancel`、`::tcl::timer::idle`、`::tcl::timer::in`、`::tcl::timer::info`、`::tcl::timer::sleep`
- `::tcl::binary::*`：`::tcl::binary::decode`、`::tcl::binary::encode`、`::tcl::binary::format`、`::tcl::binary::scan`
- `::tcl::process::*`：`::tcl::process::autopurge`、`::tcl::process::list`、`::tcl::process::purge`、`::tcl::process::status`
- `::tcl::unicode::*`：`::tcl::unicode::tonfc`、`::tcl::unicode::tonfd`、`::tcl::unicode::tonfkc`、`::tcl::unicode::tonfkd`
- `::tcl::prefix::*`：`::tcl::prefix::all`、`::tcl::prefix::longest`、`::tcl::prefix::match`

## ② 行为差异（在册，有台账记录）

来源：`judge/gates/probe-baseline.txt`（当前 4 项基线 DIFF）、
`specs/DIVERGENCES.md`（D-x 台账）、TODO.md T1-T10 工作组。
涉及命令（🧪）：

`append`、`array`、`break`、`catch`、`chan`、`clock`、`const`、`dict`、`encoding`、`eof`、`error`、`eval`、`exec`、`exit`、`file`、`fileevent`、`for`、`format`、`glob`、`global`、`incr`、`info`、`interp`、`lappend`、`lmap`、`proc`、`read`、`regsub`、`return`、`scan`、`set`、`socket`、`string`、`throw`、`time`、`trace`、`try`、`unknown`、`unset`、`update`、`vwait`、`yield`

## ③ 参数面差异

每命令文件含 9.1 手册 SYNOPSIS（METHOD 锚定到子命令级）与 rtcl
`info usage` 并排，可直接人工比对；规则化 diff 未自动化——已知
参数面条目见 TODO T1（format/scan size 修饰符）、T4（子命令面）、
PRODUCTION.md D-1（占位形式 wrong # args）。待补：逐命令 synopsis
→ usage 结构化比对器。

## ④ rtcl-only（➕）

`*`、`+`、`-`、`/`、`::history`、`alias`、`case`、`collect`、`debug`、`defer`、`disassemble`、`env`、`exists`、`finalize`、`getref`、`job`、`json`、`json::decode`、`json::encode`、`kill`、`local`、`loop`、`lsubst`、`pack`、`rand`、`range`、`readdir`、`ref`、`setref`、`sleep`、`stacktrace`、`taint`、`tcl::process`、`tcl_endOfWord`、`tcl_startOfNextWord`、`tcl_startOfPreviousWord`、`tcl_wordBreakAfter`、`tcl_wordBreakBefore`、`unpack`、`untaint`、`upcall`、`wait`、`xtrace`、`{file copy}`、`{file delete force}`、`{namespace inscope}`

## ⑤ 名字空间与包面差异

- `children ::tcl`：oracle 多 15 个（`::tcl::Pkg/array/binary/chan/clock/encoding/file/info/mathfunc/namespace/prefix/process/string/timer/unicode/zipfs/zlib`），rtcl 多 `::tcl::tm`（eager）。
- `package names`：oracle 6 项内建 provide（Tcl 9.1.0 / tcl 9.1.0 / tcl::tommath 9.1.0 / TclOO 1.3.1 / tcl::oo 1.3.1 / tcl::zlib 2.0.1），rtcl 空表。
- 顶层 `info procs` 形态：oracle `unknown`（init.tcl proc）/rtcl `throw`（stdlib proc）；见 T10。

## 文件名映射

- `::` → `-`；空格/花括号去除（`{file copy}` → `file-copy.md`）。
- mathop 符号：`+ → tcl-mathop-op-add`、`* → op-mul`、`/ → op-div`、`% → op-mod`、`** → op-pow`、`& → op-band`、`| → op-bor`、`^ → op-bxor`、`~ → op-bnot`、`! → op-not`、`<< → op-shl`、`>> → op-shr`、`< <= > >= → op-lt/le/gt/ge`、`== != → op-eq/ne`；词形（eq/ne/in/ni/lt/le/gt/ge）直用原名。
- 个别名字串产生同文件（别名收敛，如 `::history` → `history.md`）。

## 再生成

```bash
bash tools/setup-tcl91.sh            # 备齐 .refer/tcl910（幂等）
python3 tools/cmddoc/inventory.py --update   # 实测清单 → inventory.json
python3 tools/cmddoc/gen_docs.py     # 本目录全部 md
```
