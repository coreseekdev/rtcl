# oocall_self_call — oo-call-3.x `self call`/`self method`/`self next` 钉形
#
# TclOORenderCallChain 机制映射：constructor/destructor 链条目名 =
# `<constructor>`/`<destructor>`（tclOOMethod.c 的 procName——非
# "constructor"）；对象自有条目 owner 词 = `object`；返回 {全链描述符
# 当前序位}。oo-call-3.1/3.3/3.4 原体。

proc show {label script} {
    set code [catch [list eval $script] r opt]
    puts "$label|code=$code|[string map [list \n ^] $r]"
}

# oo-call-3.1：三实现链上逐位 self call（对象自有/子/父）
show "self-call-3.1" {
    oo::class create root
    oo::class create A {superclass root; method x {} {lappend ::result [self call]}}
    oo::class create B {superclass A; method x {} {lappend ::result [self call];next}}
    set o [B create y]
    oo::objdefine $o method x {} {lappend ::result [self call];next}
    set ::result {}
    $o x
    set r $::result
    root destroy
    set r
}
# oo-call-3.3：构造器链 self call（名 = <constructor>）
show "self-call-ctor" {
    oo::class create root
    oo::class create A {superclass root; constructor {} {lappend ::result [self call]}}
    oo::class create B {superclass A; constructor {} {lappend ::result [self call]; next}}
    set ::result {}
    set o [B new]
    $o destroy
    set r $::result
    root destroy
    set r
}
# oo-call-3.4：析构器链 self call（名 = <destructor>）
show "self-call-dtor" {
    oo::class create root
    oo::class create A {superclass root; destructor {lappend ::result [self call]}}
    oo::class create B {superclass A; destructor {lappend ::result [self call]; next}}
    set o [B new]
    set ::result {}
    $o destroy
    set r $::result
    root destroy
    set r
}
# unknown 回退链内 self call（OO_UNKNOWN 链旗标面——全条目 kind=unknown）
show "self-call-unknown" {
    oo::class create root
    oo::class create ::A {
        superclass root
        method unknown {args} {set ::r1 [self call]}
        method x {} {}
    }
    A create a
    catch {a zzz} r
    set b [A create b]
    oo::objdefine $b method unknown {args} {set ::r2 [self call]}
    catch {b qqq} r
    set r [list $::r1 $::r2]
    root destroy
    set r
}
# self method / self next 的构造-析构名（tclOOMethod.c procName）
show "self-method-next-names" {
    oo::class create root
    oo::class create A {
        superclass root
        constructor {} {set ::r [list [self method] [catch {self next} n] $n]}
        destructor {set ::rd [list [self method] [catch {self next} n] $n]}
    }
    oo::class create B {
        superclass A
        constructor {} {set ::rb [self next]; next}
        destructor {set ::rdb [self next]; next}
    }
    set o [B new]
    $o destroy
    set r [list ctor=$::rb|$::r dtor=$::rdb|$::rd done]
    root destroy
    set r
}
