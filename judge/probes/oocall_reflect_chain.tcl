# oocall_reflect_chain — ooNext2 oo-call-1.x/2.x 反射面钉形（oracle 逐字节）
#
# tclOOCall.c AddSimpleChainToCallContext 机制映射（β 轮 oo-call 修复面）：
# `info object call` / `info class call` 描述符 = **全实现链**（沿走序
# 每个实现各一条目），非仅首实现。四段结构：
#   ① filter 段（无限制视图——每个 filter 声明名一次，其全实现入链，
#      条目名 = filter 名）；
#   ② 方法段（PUBLIC_METHOD 公用视图——未见实现前遇 unexported 终止
#      本路径，KNOWN_STATE 反转后续添）；
#   ③ 空段回退 unknown（无限制视图全链，kind = unknown）。
# 渲染（TclOORenderCallChain）：{kind name owner type-detail}。

proc show {label script} {
    set code [catch [list eval $script] r opt]
    puts "$label|code=$code|[string map [list \n ^] $r]"
}

# oo-call-1.2：双实现 method 链（B/A 各一）
show "multi-impl" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}}
    oo::class create ::B {superclass A; method x {} {}}
    set r [info object call [B create y] x]
    root destroy
    set r
}
# oo-call-1.3：对象自有 + 类实现
show "obj-own-plus-class" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}}
    set o [A create y]
    oo::objdefine $o method x {} {}
    set r [info object call $o x]
    root destroy
    set r
}
# oo-call-1.8：双 filter 各全实现 + method 双实现
show "filters-all-impls" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}; method y {} {}; filter y}
    oo::class create ::B {superclass A; method x {} {}; method y {} {}; method z {} {}; filter z}
    set r [info object call [B create y] x]
    root destroy
    set r
}
# oo-call-1.10：filter + 类 unknown 实现 + 核心 unknown
show "unknown-impls" {
    oo::class create root
    oo::class create ::A {superclass root; method y {} {}; filter y}
    oo::class create ::B {superclass A; method y {} {}; method unknown {} {}}
    set r [info object call [B create y] x]
    root destroy
    set r
}
# oo-call-1.11：对象自有 unknown 实现
show "obj-unknown-impl" {
    oo::class create root
    oo::class create ::A {superclass root; method y {} {}; filter y}
    set o [A create y]
    oo::objdefine $o method unknown {} {}
    set r [info object call $o x]
    root destroy
    set r
}
# oo-call-1.20：多 filter 声明（B.bar、A.foo）+ 对象/类混排全实现
show "multi-filter-decl" {
    oo::class create root
    oo::class create ::A {
        superclass root
        method foo {} {}
        filter foo
    }
    oo::class create ::B {
        superclass A
        method bar {} {}
        filter bar
    }
    oo::class create ::C {
        superclass A
        method bar {} {;}
    }
    oo::class create ::D {
        superclass B C
        method foo {} {;}
        method baz {} {;}
    }
    set o [D create d]
    oo::objdefine $o method foo {} {;}
    set r [list [info object call $o foo] [info object call $o bar]]
    root destroy
    set r
}
# oo-call-1.21：对象 mixin（objdefine mixin）两遍 pass 合成序
show "obj-mixin-order" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}}
    oo::class create ::B {superclass A; method x {} {}; method y {} {}; filter y}
    set o [B create b]
    oo::objdefine $o {method z {} {}; filter z; mixin ::A}
    set r [info object call $o x]
    root destroy
    set r
}
# oo-call-2.3：类侧菱形（D super C B）全实现
show "class-diamond" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}}
    oo::class create ::B {superclass A; method x {} {}}
    oo::class create ::C {superclass A; method x {} {}}
    oo::class create ::D {superclass C B; method x {} {}}
    set r [info class call D x]
    root destroy
    set r
}
# oo-call-2.5：类侧 mixin + filter 全实现
show "class-mixin-filter" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}}
    oo::class create ::B {superclass A; method x {} {}; method y {} {}; filter y}
    oo::class create ::C {superclass A; method x {} {}; method y {} {}}
    oo::class create ::D {superclass C; mixin B; method x {} {}}
    set r [info class call D x]
    root destroy
    set r
}
# oo-call-2.6：类侧 filter + 双 unknown 实现 + 核心 unknown
show "class-unknown-impls" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}; method unknown {} {}}
    oo::class create ::B {superclass A; method x {} {}; method y {} {}; filter y}
    oo::class create ::C {superclass A; method x {} {}; method y {} {}}
    oo::class create ::D {superclass C; mixin B; method x {} {}; method unknown {} {}}
    set r [info class call D z]
    root destroy
    set r
}
# 公用视图 stop 律（unexp5 形）：类级 unexport 的名 → 全名空 → unknown 链
show "unexported-blocks" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}; method y {} {}; export y}
    oo::class create ::B {superclass A; method z {} {}}
    oo::define A unexport y
    B create b
    set r [list [catch {b y} m] [info object call b y]]
    root destroy
    set r
}
# 公用视图核心面：非公开核心方法（eval/variable/varname）不入公用链
show "core-unexported" {
    oo::class create root
    oo::class create ::A {superclass root; method x {} {}}
    set a [A create a]
    set r [list [info object call $a eval] [info object call $a destroy]]
    root destroy
    set r
}
