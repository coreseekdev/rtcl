# oofix2 — OO 报错面残差六项钉形（oracle tclsh 9.1.0 逐字节）
#
# ① <cls> create 缺构造参数：消息以类调用词 + create + 实例词 + 形参谱
#   渲染；meta create 与普通 create 同用 `objectName ?arg ...?`（不出
#   `?definitionScript?`）。
# ② method 元数/选项谱：`method name ?option? args body`；选项
#   -export/-private/-unexport 支持唯一前缀，坏词/歧义词的 EC 为
#   `TCL LOOKUP INDEX {export flag} <词>`；定义词在语境外观测时
#   method 收 3 或 4 词，constructor/destructor 先查语境再查元数
#   （EC `TCL OO MONKEY_BUSINESS`）。
# ③ private/self 前缀传播：多词形头携带中间词；单脚本形重置为裸词头；
#    对象目标 self 带参 → `wrong # args: should be "<objcmd> self"`。
# ④ method 定义期形参校验：数组元素 / 非简单名 / 字段过多 / 空名，
#    EC `TCL OPERATION PROC FORMALARGUMENTFORMAT`；构造器定义期放行
#    （校验推迟到实例化）。
# ⑤ 含空格名与空名 lookup 失败的 errorCode 用 Tcl list 元素引号。
# ⑥ 类创建消耗一个隐式 delegate 计数：::oo::ObjN 与 tclsh 对齐（本段
#    打印绝对编号即为此面钉形）。

proc head {label} { puts "== $label" }

# ── ① create 元数 ──────────────────────────────────────────────────

oo::class create B { constructor {y z} { set _ 1 } }

head "c1-create-noargs"
set c [catch {B create} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c1-create-partial"
set c [catch {B create bb} m]; puts "c=$c m=<$m>"

head "c1-create-extra"
set c [catch {B create bb 1 2 3} m]; puts "c=$c m=<$m>"

head "c1-create-qualified"
set c [catch {::B create bb} m]; puts "c=$c m=<$m>"

head "c1-new-noargs"
set c [catch {B new} m]; puts "c=$c m=<$m>"

head "c1-meta-create-noargs"
set c [catch {oo::class create} m]; puts "c=$c m=<$m>"

oo::class create K { superclass oo::class }

head "c1-meta-create-viaK"
set c [catch {K create} m]; puts "c=$c m=<$m>"

# ── ② method 元数/选项谱 ───────────────────────────────────────────

oo::class create C

head "c2-direct-method-noargs"
set c [catch {::oo::define::method} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c2-direct-method-3words"
set c [catch {::oo::define::method a b c} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c2-direct-method-4words"
set c [catch {::oo::define::method a b c d} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c2-direct-constructor-context-first"
set c [catch {::oo::define::constructor} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c2-direct-destructor-context-first"
set c [catch {::oo::define::destructor x} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c2-define-method-noargs"
set c [catch {oo::define C method} m]; puts "c=$c m=<$m>"

head "c2-define-method-1word"
set c [catch {oo::define C method a} m]; puts "c=$c m=<$m>"

head "c2-define-method-export"
set c [catch {oo::define C method m -export {} {}} m]; puts "c=$c"

head "c2-define-method-private"
set c [catch {oo::define C method m -private {} {}} m]; puts "c=$c"

head "c2-define-method-unexport"
set c [catch {oo::define C method m -unexport {} {}} m]; puts "c=$c"

head "c2-define-method-prefix-e"
set c [catch {oo::define C method m -e {} {}} m]; puts "c=$c"

head "c2-define-method-bad-flag"
set c [catch {oo::define C method m -bogus {} {}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c2-define-method-ambiguous-flag"
set c [catch {oo::define C method m - {} {}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

# ── ③ private/self 前缀传播 ────────────────────────────────────────

head "c3-private-multi"
set c [catch {oo::define C private method a} m]; puts "c=$c m=<$m>"

head "c3-private-single"
set c [catch {oo::define C private method} m]; puts "c=$c m=<$m>"

head "c3-self-multi"
set c [catch {oo::define C self method a} m]; puts "c=$c m=<$m>"

head "c3-self-single"
set c [catch {oo::define C self method} m]; puts "c=$c m=<$m>"

head "c3-nested-private"
set c [catch {oo::define C private private method} m]; puts "c=$c m=<$m>"

set o [C new]

head "c3-objdefine-private-multi"
set c [catch {oo::objdefine $o private method a} m]; puts "c=$c m=<$m>"

head "c3-objdefine-private-single"
set c [catch {oo::objdefine $o private method} m]; puts "c=$c m=<$m>"

head "c3-objdefine-self-withargs"
set c [catch {oo::objdefine $o self method a} m]; puts "c=$c m=<$m>"

# ── ④ method 形参定义期校验 / 构造器放行 ───────────────────────────

head "c4-method-array-script"
set c [catch {oo::define C {method m {a(1)} {}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"
puts $::errorInfo

head "c4-method-array-multi"
set c [catch {oo::define C method m {a(1)} {}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c4-class-create-array"
set c [catch {oo::class create D {method m {a(1)} {}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c4-method-not-simple"
set c [catch {oo::define C {method m {a::b} {}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c4-method-too-many-fields"
set c [catch {oo::define C {method m {{a b c}} {}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c4-method-empty-name"
set c [catch {oo::define C {method m {{} x} {}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c4-constructor-def-permissive"
set c [catch {oo::define C constructor {a(1)} {}} m]; puts "c=$c m=<$m>"
set c2 [catch {oo::define C constructor {a b c} {}} m2]; puts "c2=$c2 m2=<$m2>"
set c3 [catch {oo::define C constructor {{} x} {}} m3]; puts "c3=$c3 m3=<$m3>"

# ── ⑤ 空格名/空名 errorCode list 引号 ──────────────────────────────

head "c5-mixin-spaced"
set c [catch {oo::define C {mixin {a b}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c5-superclass-spaced"
set c [catch {oo::define C {superclass {a b}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c5-define-spaced-name"
set c [catch {oo::define {a b} {method m {} {}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c5-empty-name-space"
set c [catch {oo::define { } {method m {} {}}} m]; puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

# ── ⑥ 对象计数（delegate +1）──────────────────────────────────────

head "c6-counter"
oo::class create KC
puts [oo::object new]
puts [oo::object new]
set x [oo::object new]; $x destroy
puts [oo::object new]
oo::class create NC
puts [NC create named]
puts [info object name [NC new]]
# ── ⑦ 构造器形参：空 body 不定义/清除，非空定义期校验 ──────────────
# tclsh：`constructor <args> {}`（body 恰为空串）根本不定义构造器
# （info class constructor 为空、清除既有定义、默认构造器接受任意实参）；
# body 非空（含空格/`;`）则与 method 同规在定义期校验形参。

head "c7-empty-body-not-defined"
oo::class create CE { constructor {x} {} }
puts "ctor=<[info class constructor CE]>"
set c [catch {CE create ce0} m]; puts "c0=$c m=<$m>"
set c [catch {CE create ce2 1 2} m]; puts "c2=$c m=<$m>"

head "c7-empty-body-clears-existing"
oo::class create CF { constructor {x} { set ::cf $x } }
puts "before=<[info class constructor CF]>"
oo::define CF constructor {} {}
puts "after=<[info class constructor CF]>"
set c [catch {CF new 1 2 3} m]; puts "new3=$c"

head "c7-nonempty-body-validates-class-create"
set c [catch {oo::class create CG { constructor {a(1)} { set z 1 } }} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"
puts $::errorInfo

head "c7-nonempty-body-validates-multi"
oo::class create CH
set c [catch {oo::define CH constructor {a(1)} { set z 1 }} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c7-nonempty-body-whitespace-validates"
oo::class create CI
set c [catch {oo::define CI { constructor {a(1)} { } }} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c7-method-empty-body-still-validates"
oo::class create CJ
set c [catch {oo::define CJ { method m {a(1)} {} }} m]
puts "c=$c m=<$m>"
puts "ec=<[set ::errorCode]>"

head "c7-ctor-arity-nonempty"
oo::class create CK { constructor {x y} { set _ 1 } }
set c [catch {CK create ck 1} m]; puts "c=$c m=<$m>"

# ── ⑧ delegate 命名空间存在性/children（Tcl 9.1 每类隐含 delegate）─────
head "c8-delegate-ns"
oo::class create DN1
oo::class create DN2
set d1 [DN1 new]
set cid [info object creationid DN1]
puts "exists_delegate=[namespace exists ::oo::Obj[expr {$cid + 1}]]"
puts "exists_bogus=[namespace exists ::oo::Obj999]"
puts "children_sorted=[lsort [namespace children ::oo]]"

# ── ⑨ renamemethod 元数用法谱（oldName newName）──────────────────
head "c9-renamemethod-arity"
oo::class create RM
set c [catch {oo::define RM renamemethod} m]; puts "c0=$c m=<$m>"
puts "ec=<[set ::errorCode]>"
set c [catch {oo::define RM renamemethod a} m]; puts "c1=$c m=<$m>"
set c [catch {oo::define RM {renamemethod a}} m]; puts "c2=$c m=<$m>"
