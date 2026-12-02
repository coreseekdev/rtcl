# oofix — OO 报错面三修钉形（oracle 逐字节；oomem 验收期发现的三分歧）
#
# ① does_not_refer! 的 errorCode 空名元素：空名 lookup 失败的 EC 是
#   4 元列表（puts 渲染 `TCL LOOKUP OBJECT {}`——显式空元素引号），
#   非空名渲染无花括号（oo-call-1.17 面）。
# ② oo::define 多词形槽错误的 errorInfo：直抛槽错误（查找失败/
#   self-mix/constructor 元数）= 单一外层帧 `while executing
#   "oo::define C <words>"`；脚本形 3 帧序（首帧 + `(in definition
#   script …)` + 外层）不回归；private/self 子语境自带出口标记
#   （self 的标记词是 "class object"）。
# ③ `<cls> new` 缺构造参数的 wrong-args 报错形：消息以类命令调用词
#   渲染（`should be "CC new x"`），内部 `::oo::ObjN constructor x`
#   形不出 new；构造器体内真实错误与 `next` 调起的上游构造器 arity
#   原样传播。
# 纪律：不打印对象实例名（::oo::ObjN 双端计数有既有偏移）；errorInfo
# 钉形一律裸 catch 语句（if-wrapped catch 的标记行有既有分歧面）。

proc head {label} { puts "== $label" }

# ── ① 空名 errorCode ────────────────────────────────────────────────

oo::class create CB { method existing {} {return x} }

head "f1-mixin-empty-script"
set c [catch {oo::define CB {mixin {}}} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "f1-mixin-empty-multi"
set c [catch {oo::define CB mixin {}} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "f1-superclass-empty"
set c [catch {oo::define CB {superclass {}}} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "f1-define-empty-name"
set c [catch {oo::define "" { }} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "f1-objdefine-empty-name"
set c [catch {oo::objdefine "" { }} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "f1-copy-empty-name"
set c [catch {oo::copy "" tgt} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "f1-infoclass-empty-name"
set c [catch {info class methods ""} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

# 非空名对照（无花括号，不回归）
head "f1-nonempty-control"
set c [catch {oo::define CB mixin nosuchobj} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

# ── ② define 槽错误 errorInfo 帧序 ──────────────────────────────────

head "f2-mixin-lookup-multi"
catch {oo::define CB mixin nosuchobj} m
puts "m=<$m>"; puts $::errorInfo

head "f2-superclass-lookup-multi"
catch {oo::define CB superclass nosuchcls} m
puts "m=<$m>"; puts $::errorInfo

head "f2-mix-self-multi"
catch {oo::define CB mixin CB} m
puts "m=<$m>"; puts $::errorInfo

head "f2-objdefine-mixin-lookup-multi"
catch {oo::objdefine CB mixin nosuchobj} m
puts "m=<$m>"; puts $::errorInfo

head "f2-deletemethod-missing-multi"
catch {oo::define CB deletemethod nosuch} m
puts "m=<$m>"; puts $::errorInfo

head "f2-renamemethod-missing-multi"
catch {oo::define CB renamemethod nosuch newn} m
puts "m=<$m>"; puts $::errorInfo

head "f2-definitionnamespace-missing-multi"
catch {oo::define CB definitionnamespace nosuchns} m
puts "m=<$m>"; puts $::errorInfo

head "f2-superclass-circular-multi"
catch {oo::define CB superclass CB} m
puts "m=<$m>"; puts $::errorInfo

head "f2-constructor-arity-multi"
catch {oo::define CB constructor x} m
puts "m=<$m>"; puts $::errorInfo

# 脚本形帧序（既有对齐面，不回归）
head "f2-mixin-lookup-script"
catch {oo::define CB {mixin nosuchobj}} m
puts "m=<$m>"; puts $::errorInfo

head "f2-error-slot-script"
catch {oo::define CB {error foo}} m
puts "m=<$m>"; puts $::errorInfo

head "f2-invalid-slot-multi"
catch {oo::define CB nosuchslot foo} m
puts "m=<$m>"; puts $::errorInfo

# private 子语境：多词形与脚本形的出口标记
head "f2-private-nosuch-multi"
catch {oo::define CB private nosuch} m
puts "m=<$m>"; puts $::errorInfo

head "f2-private-nosuch-script"
catch {oo::define CB {private nosuch}} m
puts "m=<$m>"; puts $::errorInfo

head "f2-private-script-multi"
catch {oo::define CB private {nosuch too}} m
puts "m=<$m>"; puts $::errorInfo

# self 子语境（class object 标记）
head "f2-self-nosuch-multi"
catch {oo::define CB self nosuchword} m
puts "m=<$m>"; puts $::errorInfo

head "f2-self-nosuch-script"
catch {oo::define CB {self nosuchword}} m
puts "m=<$m>"; puts $::errorInfo

# `mixin`（无参清空）双端一致维持
head "f2-mixin-clear"
oo::class create MX { method mm {} {return mx} }
set c [catch {oo::define CB mixin MX} m]
set s1 [info class mixins CB]
set c2 [catch {oo::define CB mixin} m]
set s2 [info class mixins CB]
puts "clear|c=$c c2=$c2|[list $s1 $s2]"

# ── ③ new 缺参 wrong-args 报错形 ────────────────────────────────────

oo::class create CC { constructor {x} { set _ 1 } }

head "f3-new-noargs"
set c [catch {CC new} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"
puts $::errorInfo

head "f3-new-twoargs"
set c [catch {CC new a b} m]
puts "c=$c m=<$m>"
puts $::errorInfo

head "f3-new-qualified"
set c [catch {::CC new} m]
puts "c=$c m=<$m>"

head "f3-new-in-namespace"
namespace eval nn {
    set c [catch {CC new} m]
    puts "c=$c m=<$m>"
}

head "f3-new-defaults-args-spec"
oo::class create DD { constructor {a {b 5} args} { set _ 1 } }
set c [catch {DD new} m]
puts "c=$c m=<$m>"

head "f3-new-empty-ctor-spec"
oo::class create EC2 { constructor {} { set _ 1 } }
set c [catch {EC2 new 5} m]
puts "c=$c m=<$m>"

head "f3-new-chain-spec"
oo::class create CA { constructor {x} { set _ 1 } }
oo::class create CX { superclass CA; constructor {y z} { set _ 1 } }
set c [catch {CX new 1} m]
puts "c=$c m=<$m>"
set c [catch {CX new 1 2} m]
puts "c2=$c"
oo::class create CY { superclass CA }
set c [catch {CY new} m]
puts "c3=$c m=<$m>"
set c [catch {CY new 1 2} m]
puts "c4=$c m=<$m>"

head "f3-new-ctor-body-error-passthrough"
oo::class create EE { constructor {x} { error boom } }
set c [catch {EE new 1} m]
puts "c=$c m=<$m>"
puts $::errorInfo

head "f3-next-ctor-arity-passthrough"
oo::class create B2 { superclass CA; constructor {y z} { next; set _ 1 } }
set c [catch {B2 new 1 2} m]
puts "c=$c m=<$m>"
puts $::errorInfo

head "f3-new-valid-noerror"
set c [catch {CC new 5} m]
puts "c=$c m-isset=[info exists m]"
