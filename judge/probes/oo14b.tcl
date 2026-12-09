# oo14b — mixin/filter 高级面（oo-14.3/5-8 机制面 + oo-12.4-6/12.7，
# 逐字节钉 oracle 2026-12-10）。
# 机制映射（tclOOCall.c）：
#   - 类访问序 = AddSimpleClassChainToCallContext 递归（mixins 先序
#     全链 → 本类 → superclasses）+ AddMethodToCallChain 的「同实现
#     条目尽可能晚」移尾律（oo-14.6 mixin-of-mixin 方法参与、oo-14.8
#     mix/cls 同名序）；
#   - filter 段 = AddClassFiltersToCallContext 名字级收集（mixins 先序
#     递归 + doneFilters 的 isNew 去重）+ AddSimpleChainToCallContext
#     的逐实现入链（oo-14.3/5 mixin 类 filter 参与、oo-14.7 的
#     self target 语境）；
#   - FILTER_HANDLING 旗 = TclOOInvokeContext 的 oPtr->flags 生命周期
#     （oo-12.4-6：filter 体内 my 调用不进 filter；12.7：next 贯穿
#     过滤段后清位）。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
oo::class create parent {method test {} {}}
oo::class create mix {superclass parent; method test {} {lappend ::r mix; next; return $::r}}
oo::class create cls {superclass parent; mixin mix; method test {} {lappend ::r cls; next; return $::r}}
set ::r {}
cls create o1
p 14-8-mixin-order {[o1 test]}
oo::class create A {superclass parent; method egg {} {return chicken}}
oo::class create B {superclass parent; mixin A; method bar {} {my egg}}
oo::class create C {superclass parent; mixin B; method foo {} {my bar}}
p 14-6-mixin-of-mixin {[[C new] foo]}
oo::class create A2 {superclass parent; method egg {} {return chicken}; filter f; method f args {set m [lindex [self target] 1]; return "($m) [next {*}$args] ($m)"}}
oo::class create B2 {superclass parent; mixin A2; filter f; method bar {} {my egg}}
oo::class create C2 {superclass parent; mixin B2; filter f; method foo {} {my bar}}
p 14-7-filters-of-mixins {[[C2 new] foo]}
oo::class create mixf
oo::class create c3 {superclass parent; mixin mixf}
c3 create i3
oo::define mixf {method foo3 {} {return >>[next]<<}; filter foo3}
oo::objdefine i3 method bar3 {} {return foobar3}
p 14-3-mixin-filter {[i3 bar3]}
# oo-12.4-6：filter 体内的 my 调用不进 filter（死循环面）：
oo::class Aclass
Aclass create Aobject
oo::define Aclass {
	method foo {} { return foo }
	method Bar {} { return [my Bar2] }
	method Bar2 {} { return [my Bar3] }
	method Bar3 {} { return 1 }
	method boo {} { if {[my Bar]} { next } { error forbidden } }
	filter boo
}
p 12-6-filter-body-mycalls {[Aobject foo]}
# oo-12.7：self target 语境 + next 贯穿过滤段后的清位（filter 再拦）：
oo::class create Aclass7
Aclass7 create Ao7
oo::define Aclass7 {
	method outerfoo {} { return [my InnerFoo] }
	method InnerFoo {} { return foo }
	method Bar {} { return [my Bar2] }
	method Bar2 {} { return [my Bar3] }
	method Bar3 {} { return 1 }
	method boo {} {
	    lappend ::log [self target]
	    if {[my Bar]} { next } else { error forbidden }
	}
	filter boo
}
set log {}
p 12-7-self-target {[Ao7 outerfoo] $log}
# my 调用照常进 filter（pmyf 钉形）：
oo::class create K {
    method log {} {return LOG}
    method pub {} {my log}
    method ff {} {return ">>[next]<<}
    filter ff
}
K create k
p my-call-filtered {[k pub]}
