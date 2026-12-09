# oo-1.x 基础面 + oo-18.x 定义语境钉形（oo-1/oo-18 机制族）。对照
# oracle tclsh9.1：package present（TclOOInit initScript 的 ifneeded
# 登记）、空名/misuse/无可见方法消息、定义词缩写（::oo::UnknownDefinition
# 唯一前缀匹配）、self 词单参脚本/多词单命令两形、定义出口帧改名跟随
# 与 30 字节截断。
puts "0.9=[lsearch -nocase -all -inline [package names] tcl::oo] [package present tcl::oo] [expr {$::oo::patchlevel in [package versions tcl::oo]}]"

# oo-1.4 空名。
puts "1.4=[catch {oo::object create {}} m]$m"
puts "1.4b=[catch {oo::class create {}} m]$m"

# oo-1.6 无可见方法（对象级 unexport destroy）。
oo::object create aninstance
oo::objdefine aninstance unexport destroy
puts "1.6=[catch {aninstance doesnotexist} m]$m"
puts "1.6b=[catch {aninstance destroy} m]$m"

# oo-1.7 类侧词在对象语境 = misuse。
puts "1.7=[catch {oo::objdefine aninstance {::oo::define::method ha ha ha}} m]$m"

# oo-1.11-1.16 缩写（super/forw/self 词，script 与多词两形）。
oo::class create c
oo::define c super oo::class
puts "1.11=[info class super c]"
oo::define c {super ::oo::object}
puts "1.12=[info class super c]"
oo::define c self {forw a b}
puts "1.13=[info object forw c a]"
oo::define c self forw a2 b2
puts "1.14=[info object forw c a2]"
c destroy
oo::object create o
oo::objdefine o {forw a b}
puts "1.15=[info object forw o a]"
oo::objdefine o forw a2 b2
puts "1.16=[info object forw o a2]"

# oo-1.13/1.14 的 self 词行为面（forward 生效：调用得结果）。
catch {oo::class destroy cc}
oo::class create cc
oo::define cc self {forward fm string length}
puts "self-fwd=[catch {cc fm hello} m]$m"
cc destroy

# oo-18.7 定义出口帧改名跟随。
oo::object create inst
set code [catch {oo::objdefine inst {rename ::inst ::INST;error foo}} msg opt]
puts "18.7=$code|[dict get $opt -errorinfo]"
rename ::INST {}

# oo-18.9 长名截断。
oo::class create now_this_is_a_very_very_long_class_name_indeed
set code [catch {oo::define ::now_this_is_a_very_very_long_class_name_indeed {error err}} msg opt]
puts "18.9=$code|[dict get $opt -errorinfo]"
rename ::now_this_is_a_very_very_long_class_name_indeed {}

# 缩写的失配面：多命中/无命中。
oo::class create c2
catch {oo::define c2 {s oo::object}} m1
puts "ambig=[catch {oo::define c2 {s oo::object}} m2]$m2"
catch {oo::define c2 {zzz foo}} m3
puts "nomatch=$m3"
c2 destroy

o destroy
rename aninstance {}
