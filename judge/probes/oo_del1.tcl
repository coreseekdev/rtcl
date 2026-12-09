# oo_del1 — D4 类定义委托对象子系统钉形（oracle tclsh9.1 逐字节）
#
# TclOO_Class_Constructor（tclOOBasic.c 250 / classConstructor）机制族：
# ① oo-1.18.4 形：子类构造器 next {superclass A} / next {superclass -append A}
#    ——首发落到**语境对象**（元类实例 = 类）的定义脚本（TCL_EVAL_NOERR，
#    无外层 oo::define 帧），B 自身超类不动；二发 -append 撞 DUP
#    （class should only be a direct superclass once）。
# ② oo-1.18.5 形：next [list superclass -append B C]——C 自身入表撞环
#    （attempt to form circular dependency graph）。
# ③ 构造器不 next：create 的定义脚本实参被构造器吞掉（形参吸收），
#    委托实体不创建、超类不动（oracle M-CTOR 面）。
# ④ 构造器 next 转发：脚本到达 oo::class 内建构造器 → 定义 + 委托补丁。
# ⑤ 内建构造器元数面：create 直发 >1 脚本参 → `M create X ?definitionScript?`；
#    next 形 >1 参 → `next ?definitionScript?`；next {} 二发 = 委托重建
#    失败被吞（无错、委托唯一）。
# ⑥ 委托补丁时点：创建脚本后的 MixinClassDelegates（SetDelegateSuperclasses
#    merge + InstallDelegateAsMixin 尾插）——脚本内 self {mixin A} 不再
#    挤掉委托；事后 oo::define {superclass B} 不重补丁（委托超类保留 A 委托）。
# ⑦ 语境定义脚本面：method 词定义在语境类上、info frame 行号 = 脚本相对 1、
#    出口帧 (in definition script for class "::K" line N)。

proc head {label} { puts "== $label" }

# ── ① oo-1.18.4 机制形 ────────────────────────────────────────────

oo::class create A
oo::class create B {
    superclass oo::class
    constructor {} {
        next {superclass A}
        next {superclass -append A}
    }
}
head "d1-dup"
set code [catch {[B create C] create d} msg opts]
puts "code=$code msg=$msg"
puts "ei=[string map [list \n |] [dict get $opts -errorinfo]]"
puts "B.supers=[info class superclass B]"
puts "A.supers=[info class superclass A]"

# ── ② oo-1.18.5 机制形（环形）─────────────────────────────────────

oo::class create B2 {
    superclass oo::class
    constructor {c} {
        next {superclass A}
        next [list superclass -append {*}$c]
    }
}
head "d2-circular"
set code [catch {B2 create C2 {B2 C2}} msg2 opts2]
puts "code=$code msg2=$msg2"
puts "ei2=[string map [list \n |] [dict get $opts2 -errorinfo]]"

# ── ③ 构造器不 next：脚本被吞、无委托 ─────────────────────────────

oo::class create M {
    superclass oo::class
    constructor {args} {puts "M-CTOR:[llength $args]"}
}
head "d3-swallow"
set code [catch {M create K {superclass A}} m3]; puts "c=$code m=$m3"
puts "K.supers=[catch {info class superclass K} s1];$s1"
puts "K.isclass=[info object isa class K]"
puts "K.mixins=[info object mixins K]"

# ── ④ 构造器 next 转发：定义 + 委托补丁 ───────────────────────────

oo::class create M2 {
    superclass oo::class
    constructor {args} {puts "M2-CTOR"; next {*}$args}
}
head "d4-forward"
set code [catch {M2 create K2 {superclass A}} m4]; puts "c=$code m=$m4"
puts "K2.supers=[catch {info class superclass K2} s2];$s2"
puts "K2.mixins=[info object mixins K2]"
set k2d "[info object namespace K2]:: oo ::delegate"
set ad "[info object namespace A]:: oo ::delegate"
puts "K2del.sup=[catch {info class superclass $k2d} s3];$s3"
puts "Adel.subs=[info class subclasses $ad]"

# ── ⑤ 元数面 + next {} 幂等 ──────────────────────────────────────

oo::class create M3 {superclass oo::class}
head "d5-arity-create"
set code [catch {M3 create X a b c} m5]; puts "c=$code m=$m5"
set code [catch {M3 create X {superclass oo::object} extra} m6]; puts "c=$code m=$m6"
head "d5-arity-next"
oo::class create M4 {superclass oo::class; constructor {} {next a b}}
set code [catch {M4 create Y} m7]; puts "c=$code m=$m7"
puts "ei=[string map [list \n |] $::errorInfo]"
head "d5-next-empty-twice"
oo::class create M5 {superclass oo::class; constructor {} {next {}; next {}}}
set code [catch {M5 create Z} m8]; puts "c=$code m=$m8"
puts "Z.mixins=[info object mixins Z]"
puts "Z.supers=[catch {info class superclass Z} s4];$s4"

# ── ⑥ 委托补丁时点 ───────────────────────────────────────────────

oo::class create A3
head "d6-self-mixin"
oo::class create K3 {self {mixin A3}}
puts "K3.objmixins=[info object mixins K3]"
puts "K3.clsmixins=[info class mixins K3]"
head "d6-redefine-norepatch"
oo::class create A4
oo::class create B4
oo::class create K4 {superclass A4}
set k4d "[info object namespace K4]:: oo ::delegate"
set a4d "[info object namespace A4]:: oo ::delegate"
set b4d "[info object namespace B4]:: oo ::delegate"
puts "1.K4del.sup=[info class superclass $k4d]"
puts "1.A4del.subs=[info class subclasses $a4d]"
oo::define K4 {superclass B4}
puts "2.K4del.sup=[info class superclass $k4d]"
puts "2.A4del.subs=[info class subclasses $a4d]"
puts "2.B4del.subs=[info class subclasses $b4d]"
puts "2.K4.mixins=[info object mixins K4]"

# ── ⑦ 语境定义脚本面 ─────────────────────────────────────────────

head "d7-define-in-ctor"
oo::class create B5 {
    superclass oo::class
    constructor {} {
        next {method qq {y} {info frame 0}}
    }
}
B5 create E5
set sub [E5 create sub]
puts "fq=[$sub qq zz]"
puts "E5.methods=[lsort [info class methods E5]]"
head "d7-frame-in-ctor-script"
oo::class create B6 {
    superclass oo::class
    constructor {} {
        next {puts [list FRAME=[info frame 0]]}
    }
}
B6 create G6
head "d7-badword"
oo::class create B7 {
    superclass oo::class
    constructor {} {
        next {superclass nosuchclass
method foo {x} {return $x}
badword here}
    }
}
set code [catch {B7 create C7} msg7 opts7]
puts "code=$code msg=$msg7"
puts "ec=[dict get $opts7 -errorcode]"
puts "ei=[string map [list \n |] [dict get $opts7 -errorinfo]]"
