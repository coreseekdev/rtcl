# oo616 — forward+alias 组合的解析与 wrong-args 改写（oo-6.16 机制面，
# 逐字节钉 oracle 2026-12-10）。
# 机制映射：
#   - forward 目标词在对象 ns 的 lookup-override 解析（cmd_lookup_in）；
#     alias 表查找同名限定源（相对词按 override ns 限定——forward→alias
#     链的相对目标词解析）。
#   - alias hop 加入 ensemble rewrite（tclInterp.c AliasCmd 的
#     TclInitRewriteEnsemble(1, prefc) 同构；removed=1、inserted=1+前缀
#     词数，嵌套累计律与 forward 同源）——forward→alias→forward 链的
#     wrong-args 改写（Bug 3400658 的累计律跨 alias hop）。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
oo::class create fooClass
oo::define fooClass {
	forward test handler1 foo bar
	forward handler2 my handler x
	method handler {a b c d} {list $a,$b,$c,$d}
	export eval
}
fooClass create ::foo
foo eval {
	interp alias {} [namespace current]::handler1 \
	    {} [namespace current]::my handler2
}
p 6-16-forward-alias {[foo test 1 2 3]}
p 6-16-h2 {[foo handler2 p q 1 2 3]}
p 6-16-direct {[foo handler x 1 2 3]}
# 单 forward 的改写形（对照面）：
oo::class create K {method h {a b c d} {list ok}}
K create k
oo::define K forward f1 my h
oo::define K forward f2 my h x y
p fwd-under {[k f1 p q r]}
p fwd-over {[k f2 p q r]}
# 相对/绝对别名调用词的 wrong-args 名（C38 对照面）：
namespace eval nn {proc tgt {a b} {return x}}
interp alias {} nn::al {} nn::tgt
p alias-abs-invoke {nn::al 1}
namespace eval nn {p alias-rel-invoke {al 1}}
