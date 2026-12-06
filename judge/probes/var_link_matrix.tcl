# 变量链接语义矩阵（ARCH-TODO C1 守卫，2026-12-05；2026-12-06 阶段 0 扩钉
# ——oracle 语义全量钉形：链接链/首匹配序、已存在规则、可见性面、删除与
# 存活窗口、global/upvar/variable × eval/proc 矩阵）。语义判据 = tclVar.c
# 的 Var.linkPtr 模型：别名 Var 活在别名名字所在的表（eval 级 = 当前 ns
# 变量表、proc 级 = 帧表），读写随链解析、重链替换、已存在（有值非链）
# 报错、未定义（variable 声明）静默转链。
# 语义 1 在 rtcl 红线（C1 结构项 = 链接 Var 化）：eval 级 `variable v` 后
# `upvar X v`，绝对名 ::ns::v 须跟随链接。扩钉案形中 rtcl 现状红者随 C1
# 落地转绿（条目名见 var_link_matrix 各段注释）。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }

# ── 原三组语义（止血批入库）──────────────────────────────────────
# 语义 1：eval 级 variable 后 upvar——绝对名跟随（C1 验收主钉形）
t s1 {namespace eval tt { variable v; upvar 0 other v }; set ::tt::v 5; set ::tt::other}
t s1b {namespace eval tt2 { variable v; upvar 0 other v }; info exists ::tt2::other}
# 语义 2：proc 内 variable 后 upvar——绝对名不跟随（oracle 与 rtcl 一致）
namespace eval tt3 { proc init {} { variable T; upvar 0 U T } }
tt3::init
t s2 {set ::tt3::U uv; set ::tt3::T}
# 语义 3：tcltest Option 形（8c09c18b 的动机用例）
t s3 {namespace eval tt4 { variable temporaryDirectory
    namespace eval [namespace current] {upvar 0 Opt(-tmpdir) temporaryDirectory}
    set Opt(-tmpdir) /tmp/x; set ::tt4::temporaryDirectory}
}
# 链接随目标命名空间删除（trv_p11 ⑤域：外删后变量亡）
t s4 {namespace eval dn { proc mk {} { variable fv; set fv 9 } }; dn::mk; set ::dn::fv}
t s5 {namespace eval tt3 { proc peek {} { variable T; return [info exists T] } }; tt3::peek}

# ── 链接链与首匹配序（oracle：安装时目标随链解析至末链 Var）──────
# L1 链式别名同体：c→(b 随链)→a，写 c 落 a
t L1 {namespace eval L1 { upvar 0 a b; upvar 0 b c; set c 7; list [set ::L1::a] [set ::L1::b] }}
# L2 链式跨体：后装链接的目标随链落末链
t L2 {namespace eval L2 { upvar 0 a b }; namespace eval L2 { upvar 0 b c }; set ::L2::c 8; set ::L2::a}
# L3 链式跨 ns：m1→mid→end 传递可见
t L3 {namespace eval L3a {}; namespace eval L3b {}; namespace eval L3c {}
    namespace eval L3a { upvar 0 ::L3b::mid m1 }
    namespace eval L3b { upvar 0 ::L3c::end mid }
    set ::L3c::end 9; set ::L3a::m1}
# L4 装链后目标转链（读时随链循环解析）：b→t 后 t→t2，b 读穿 t2
t L4 {namespace eval L4 { upvar 0 t b }; namespace eval L4 { variable t2 5; variable t; upvar 0 t2 t }
    set ::L4::t 6; set ::L4::b}
# L5 重链替换（同别名再 upvar 换目标，旧链接断）
t L5 {namespace eval L5 { variable v; upvar 0 t1 v; set t1 1; upvar 0 t2 v; set t2 2
    list [set v] [set ::L5::t1] [set ::L5::t2]}}
# L6 重链到同一目标 = 静默无操作（oracle linkPtr==otherPtr 提前返回）
t L6 {namespace eval L6 { upvar 0 t a; set t 1 }; set c [catch {namespace eval L6 { upvar 0 t a }} m]
    list $c $m [set ::L6::a]}
# L7 链回环拒绝（别名→其链接目标自身 = self）
t L7 {namespace eval L7 { upvar 0 t a; set t 1 }; namespace eval L7 { upvar 0 a a }; set ::L7::a}
# L8 二元环拒绝（目标随链解析撞回别名）
t L8 {namespace eval L8 { upvar 0 t b; set t 1 }; namespace eval L8 { upvar 0 b t }}
# L9 别名名重指向（alias 键先链 t1，整体换到 t2——绝对名跟随换向）
t L9 {namespace eval L9 { upvar #0 x uv; set ::x 44 }; set ::L9::x 44
    namespace eval L9 { upvar 0 y uv }; set ::L9::y 55
    list [set ::L9::uv] [set ::L9::y] [set ::L9::x]}

# ── 已存在规则（oracle TclPtrObjMakeUpvarIdx）───────────────────
# E1 有值变量拒链
t E1 {namespace eval E1 { set x 5 }; list [catch {namespace eval E1 { upvar 0 y x }} m] $m [set ::E1::x]}
# E2 variable 带值后拒链
t E2 {namespace eval E2 { variable v 5 }; catch {namespace eval E2 { upvar 0 other v }}; set ::E2::v}
# E3 variable 无值声明后静默转链（= 语义 1 的内核）
t E3 {namespace eval E3 { variable v; upvar 0 w v; set w 3; set ::E3::v}}
# E4 出错不装链（E1 失败后别名/目标互不影响）
t E4 {namespace eval E4 { variable v 5 }; catch {namespace eval E4 { upvar 0 other v }}
    set ::E4::other 9; list [set ::E4::v] [info exists ::E4::other]}
# E5 variable 后于 upvar：写穿已有链接（variable 对链接 Var 赋值）
t E5 {namespace eval E5 { upvar 0 w v; variable v 3 }; list [set ::E5::v] [set ::E5::w]}
# E6 proc 内同形：upvar 后 variable 写穿帧链接
namespace eval E6 { proc p {} { upvar 0 w v; variable v 3; set r1 $v; set r2 $w } }
t E6 {E6::p; set ::E6::w 3; list [set ::E6::w]}

# ── 可见性面（which -variable / info vars 列链接 Var）───────────
# V1 which -variable 见别名本体（eval 级绝对名）
t V1 {namespace eval V1 { upvar 0 tgt al }; namespace which -variable ::V1::al}
# V2 which -variable 见别名（体内裸名 → ns 限定形回显）
t V2 {namespace eval V2 { upvar 0 tt al; namespace which -variable al }}
# V3 info vars 列别名（后体枚举 = ns 表条目）
t V3 {namespace eval V3 { variable vv; upvar 0 t al; set t 1 }; namespace eval V3 { lsort [info vars] }}
# V4 variable 声明的未定义 Var：体后 which 见、info exists 0
t V4 {namespace eval V4 { variable ph }; list [namespace which -variable ::V4::ph] [info exists ::V4::ph]}
# V5 proc 内 variable 声明：proc 退出后 which 见、exists 0
namespace eval V5 { proc p {} { variable pv } }
t V5 {V5::p; list [namespace which -variable ::V5::pv] [info exists ::V5::pv]}
# V6 帧内链接可见性（proc 内 which -variable 落 ns 限定）
namespace eval V6 { variable dv 1; proc p {} { variable dv; namespace which -variable dv } }
t V6 {V6::p}

# ── global/upvar/variable × eval/proc 矩阵 ──────────────────────
# M1 eval 级 global = 无操作（oracle: !HasLocalVars 早退）
t M1 {namespace eval M1 { global gx; set gx 9 }; list [info exists ::gx] [set ::M1::gx]}
# M2 proc 级 global 链接全局
proc M2p {} { global mg; set mg 5 }
t M2 {M2p; set ::mg}
# M3 proc 级 upvar 绝对目标（gen_upvar-6.3 绝对形）
set ::m3y abcde
proc M3p {} { upvar ::m3y x; set x fghij }
t M3 {M3p; set ::m3y}
# M4 eval 级元素 upvar（写穿数组元素）
t M4 {namespace eval M4 { array set a {1 one} }; namespace eval M4 { upvar 0 a(1) e; set e ONE }
    array get ::M4::a}
# M5 限定别名名（别名落限定路径的 ns 变量）
t M5 {namespace eval M5 {}; namespace eval M5::deep {}; namespace eval M5 { upvar 0 t deep::al }
    set ::M5::t 5; set ::M5::deep::al}
# M6 variable 限定外名（声明落目标 ns）
t M6 {namespace eval M6d {}; namespace eval M6 { variable ::M6d::q 5 }; set ::M6d::q}
# M7 proc 级 variable+upvar 重链（oracle：帧级替换，绝对名不跟随）
t M7 {namespace eval M7 { proc p {} { variable w; upvar 0 gg w; set gg 7
    list [set w] [catch {set ::M7::w} m] $m } }; M7::p}
# M8 variable 名含 ::：尾段为局部链接名
namespace eval M8 { proc p {} { variable deep::vv 8; set r [list [set vv] [info exists ::M8::deep::vv]] } }
t M8 {M8::p; set ::M8::deep::vv}
# M9 upvar 自指拒绝（别名 == 目标）
t M9 {namespace eval M9 { upvar 0 self self }}
# M10 数组形别名名拒绝（Bug 600812）
t M10 {namespace eval M10 { upvar 0 t a(b) }}
# M11 variable 数组元素名拒绝
t M11 {namespace eval M11 { variable a(b) }}
# M12 eval 级 variable 后裸名读写共享（同 ns 嵌套体同一 Var）
t M12 {namespace eval M12 { variable v; set v 5; namespace eval [namespace current] { set v 6 }; set v }}
# M13 跨 ns 裸名不可见（ns-only 解析）
t M13 {namespace eval M13a { variable shared 1 }; namespace eval M13b { info exists shared }}
# M14 跨 ns 别名跟随（别名 ns 变量指向他 ns 目标）
t M14 {namespace eval M14o {}; namespace eval M14 { upvar 0 ::M14o::other v }; set ::M14o::other 77; set ::M14::v}
# M15 proc 内 absolute 读不随 variable 链接泄漏（6100403e 泄漏面钉形）
namespace eval M15 { variable w; proc p {} { variable w; upvar 0 ::M15::g w; set w 7
    set ::M15::r [catch {set ::M15::w} m] } }
t M15 {M15::p; list $::M15::r [set ::M15::g]}

# ── unset/删除/存活窗口 ─────────────────────────────────────────
# U1 unset 别名写穿目标（别名 unset = 目标 unset）
t U1 {namespace eval U1 { upvar 0 tt al; set tt 1 }; unset ::U1::al
    list [info exists ::U1::al] [info exists ::U1::tt]}
# U2 unset 目标：别名余链（读 miss、exists 0）
t U2 {namespace eval U2 { upvar 0 tt al; set tt 1 }; unset ::U2::tt
    list [catch {set ::U2::al} m] [info exists ::U2::al]}
# U3 目标 ns 外删：读 miss、写报 deleted namespace
t U3 {namespace eval U3t { variable tv 3 }; namespace eval U3s { upvar 0 ::U3t::tv link }
    namespace delete U3t; list [catch {set ::U3s::link} m1] [catch {set ::U3s::link 4} m2] $m2}
# U4 var-1.16 全形（外删子 ns → 写死链；自删体 → 声明变量剩余段可读）
t U4 {namespace eval U4ns { variable result; namespace eval subns { variable foo 2 }
    upvar 0 subns::foo foo; lappend result [catch {set foo} msg] $msg
    namespace delete subns; lappend result [catch {set foo 3} msg] $msg
    lappend result [catch {set foo(3) 3} msg] $msg
    namespace delete [namespace current]; set result }}
# U5 namespace-46.8 形（proc variable 自删后可读）
namespace eval U5ns { variable keep; proc p {} { variable keep; set keep alive
    set r [catch {namespace delete [namespace current]} m]
    lappend r [catch {set keep} m2] $m2; return $r } }
t U5 {U5ns::p}
# U6 未定义声明 unset 报 no such variable（值缺席）
t U6 {namespace eval U6ns { variable u }; list [catch {unset ::U6ns::u} m] $m}
# U7 自删体窗口：非声明变量同样存活至体退出（oracle 全表随体）
t U7 {namespace eval U7ns { set plain 5; namespace delete [namespace current]; set plain }}
# U8 自删体窗口：info vars 全表视图
t U8 {namespace eval U8ns { variable dv8; set dv8 1; set plain 9; namespace delete [namespace current]; lsort [info vars] }}
# U9 自删体窗口：which -variable 全表视图
t U9 {namespace eval U9ns { set plain 9; namespace delete [namespace current]; namespace which -variable plain }}
# U10 外删遇活体：变量存活至体退出（ns_stack 持活）
proc U10del {} { namespace delete ::U10ns }
t U10 {namespace eval U10ns { set v 1; U10del; set v }}
# U11 体退出后清场（U10 的 ns 不再在）
t U11 {namespace exists ::U10ns}
# U12 别名目标在删除树内：外删后链接死（读 miss）
t U12 {namespace eval U12t { variable tv 5 }; namespace eval U12s { upvar 0 ::U12t::tv al }
    namespace delete U12t; catch {set ::U12s::al}}
# U13 别名目标在外删树内、别名所在 ns 存活：别名 Var 仍在（which 见）
t U13 {namespace eval U13t { variable tv 5 }; namespace eval U13s { upvar 0 ::U13t::tv al }
    namespace delete U13t; namespace which -variable ::U13s::al}
# U14 追踪经别名触发（写别名 = 写目标 = 目标 trace 火）
t U14 {namespace eval U14ns { variable tv; proc r {args} { append ::::u14log F }
    trace add variable tv write r; upvar 0 tv al; set al 5; set ::u14log }; set ::u14log}

# U15 unset 链接别名（目标未定义）：写穿 unset 成功
t U15 {namespace eval U15ns { upvar 0 tgt al }; unset al; list [info exists ::U15ns::al] [info exists ::U15ns::tgt]}
# U16 unset 未定义目标本体：报 no such variable
t U16 {namespace eval U16ns { upvar 0 tgt al }; unset ::U16ns::tgt}
# U17 unset 目标后经别名写回（trv_p11 recreate 面，eval 级）
t U17 {namespace eval U17ns { set g1 1; upvar 0 g1 gg; unset g1; set gg 3 }; set ::U17ns::g1}
# U18 proc 级 variable 声明 + 相对限定名缺父 ns：报 can't access
namespace eval U18ns { proc p {} { variable deep::vv 8 } }
t U18 {U18ns::p}
# U19 eval 级同形：报 can't define
t U19 {namespace eval U19ns { variable deep::vv 8 }}
# U20 链接别名的数组面：array exists 随链接容器建立
t U20 {namespace eval U20ns { upvar 0 a(e) x }; list [array exists ::U20ns::a] [info exists ::U20ns::x]}
# U21 variable 同名重复声明幂等
t U21 {namespace eval U21ns { variable r 1; variable r; set r }}
# U22 variable 带值重复声明覆写
t U22 {namespace eval U22ns { variable r 1; variable r 2; set r }}
