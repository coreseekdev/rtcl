# icu 加载面矩阵（ARCH-TODO E2 守卫，2026-12-05）：
# - loadIcu 之前 icu::* 不存在（oracle 同形：invalid command name；
#   rtcl 曾启动即注册恒值面——证伪点）；
# - loadIcu arity 文案（usage 空串仍带尾空格——Tcl_WrongNumArgs 渲染形）；
# - loadIcu 后 icu::* 6 命令在册（info commands 可列）；
# - detect/normalize 共有值域（rtcl 值域 = 合法 UTF-8，恒 UTF-8 陈述
#   与 oracle 对 ASCII 输入同值；normalize 走真表）。
# 不钉（KNOWN-STUBS 立案的分歧面）：converters/aliases 名册（oracle =
# 系统 ICU 232 项，rtcl 显式不支持）、convertto/from 的非内建编码错误
# 文案（oracle = ICU U_FILE_ACCESS_ERROR 族）、namespace children
# ::tcl::unsupported（rtcl 的 clock/grapheme 为平注册命令非子命名空间）。
puts [catch {::tcl::unsupported::icu::detect a} m]; puts $m
puts [llength [info commands ::tcl::unsupported::icu::*]]
catch {::tcl::unsupported::loadIcu x} m; puts $m
::tcl::unsupported::loadIcu
puts [llength [info commands ::tcl::unsupported::icu::*]]
puts [::tcl::unsupported::icu::detect a]
puts [string length [::tcl::unsupported::icu::normalize e\u0301]]
catch {::tcl::unsupported::icu::converters zz} m; puts $m
catch {::tcl::unsupported::icu::aliases} m; puts $m
