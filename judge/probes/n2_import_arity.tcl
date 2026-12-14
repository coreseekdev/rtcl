# N2/msgcat 钉形：proc wrong-args 头词 = **调用词**（oracle 9.1
# Tcl_WrongNumArgs 用 objv[0]——import 短名/包装 uplevel 均渲染调用拼写；
# msgcat.test 10.1/12.1/13.1/17.1/18.1 同机制，2026-12-14）。
# 方法帧（synthetic_method_param）保持 canonical（oracle ::oo::Obj23 m a b）。
namespace eval ::m2 {
    namespace export *
    proc mcloaded {sub} {return x}
    proc mcpackagelocale {sub args} {return x}
    proc mcn {ns src args} {return x}
}
namespace eval ::usetest {
    namespace import ::m2::*
    set code [catch {mcloaded} r opts]
    puts "import-short:$code|$r|[dict get $opts -errorcode]"
    set code [catch {mcn} r opts]
    puts "mcn-short:$code|$r"
    set code [catch {::m2::mcloaded} r]
    puts "full-name:$code|$r"
    proc wrapper {} {uplevel 1 mcloaded}
    set code [catch {wrapper} r]
    puts "wrapper:$code|$r"
}
# rename 后调用新名
rename ::m2::mcloaded ::m2::renamed
set code [catch {::m2::renamed} r]
puts "renamed:$code|$r"
# interp alias 调用词（oracle 渲染 alias 名）
interp alias {} mybar {} ::m2::mcloaded
set code [catch {mybar} r]
puts "alias:$code|$r"
# 方法帧仍 canonical（回归钉）
oo::class create C {method m {a b} {return x}}
set o [C new]
set code [catch {$o m} r]
puts "method:$code|$r"
# ensemble 头词（回归钉：namespace ensemble 路径不变）
namespace eval ens {proc sub {a b} {return x}; namespace export sub; namespace ensemble create}
set code [catch {ens sub} r]
puts "ensemble:$code|$r"
# 带默认值参数的 usage 渲染（import 短名 + 可选参形态）
namespace eval ::m3 {namespace export *; proc p {a {b 1} args} {return x}}
namespace eval ::u3 {namespace import ::m3::*}
set code [catch {::u3::p} r]
puts "defaults:$code|$r"
