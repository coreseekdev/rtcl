# h2/chan: chan 家族 wrong-args usage 头全形普查 — oracle 逐字节钉形
#
# 机制（tclEnsemble.c 集合派发 + tclIndexObj.c Tcl_WrongNumArgs 的
# 2026-12-14 oracle 钉形）：
#   * usage 头 = rewrite 在席时的 source 调用词（家族调用 = 调用词 +
#     子命令词；拆分直调 = 调用名单词）；
#   * C 面 message=""（非 NULL）→ 闭引号前**尾空格**（chan pipe 族，
#     同 encoding user 形）；
#   * 别名（TclInitRewriteEnsemble(1, prefix)）/用户 ensemble 嵌套累计
#     ——头回根调用词，or 双子句形每子句头同改写；
#   * 改名家族/拆分命令的头 = 改名后调用词。
# 矩阵：4 直调形 × 21 子命令 + 别名/ensemble/改名/缩写/零参/双子句。
proc t {label script} {
    set c [catch {uplevel 1 $script} m]
    puts "$label|$c|$m"
}
set subs {blocked close configure copy create eof event flush gets isbinary
          names pending pipe pop postevent push puts read seek tell truncate}

# ── 直调四形 ──
foreach s $subs { t fam-$s "chan $s zzz yyy xxx www" }
foreach s $subs { t fq-$s "::chan $s zzz yyy xxx www" }
foreach s $subs { t sp-$s "::tcl::chan::$s zzz yyy xxx www" }
foreach s $subs { t ns-$s "namespace eval ::tcl::chan {$s zzz yyy xxx www}" }

# ── 别名（→家族 / →拆分）──
foreach s $subs {
    interp alias {} h2al_$s {} chan $s
    t al-$s "h2al_$s zzz yyy xxx www"
}
foreach s $subs {
    interp alias {} h2as_$s {} ::tcl::chan::$s
    t as-$s "h2as_$s zzz yyy xxx www"
}

# ── 用户 ensemble（二字目标 {chan <sub>} / 单词拆分目标）──
namespace eval ::h2e1 {namespace ensemble create -map {m1 {chan pipe}}}
namespace eval ::h2e2 {namespace ensemble create -map {m2 {chan blocked}}}
namespace eval ::h2e3 {namespace ensemble create -map {m3 {chan read}}}
t ens2-pipe {::h2e1 m1 a}
t ens2-blocked {::h2e2 m2 zzz yyy xxx www}
t ens2-read {::h2e3 m3 zzz yyy xxx www}
namespace eval ::h2e4 {namespace ensemble create -map {mp ::tcl::chan::pipe}}
namespace eval ::h2e5 {namespace ensemble create -map {rd ::tcl::chan::read}}
namespace eval ::h2e6 {namespace ensemble create -map {tp ::tcl::chan::truncate}}
namespace eval ::h2e7 {namespace ensemble create -map {pp ::tcl::chan::puts}}
t ens1-pipe {::h2e4 mp a}
t ens1-read {::h2e5 rd zzz yyy xxx www}
t ens1-trunc {::h2e6 tp zzz yyy xxx www}
t ens1-puts {::h2e7 pp zzz yyy xxx www}
# 单词家族目标（ns 相对解析失败面——两引擎同形钉住）
namespace eval ::h2e8 {namespace ensemble create -map {w chan}}
t ens1-word {::h2e8 w pipe a}

# ── 改名（家族全体 / 拆分 pipe）──
rename ::chan ::h2_mychan
foreach s $subs { t rn-$s "::h2_mychan $s zzz yyy xxx www" }
t rn-bare "::h2_mychan"
t rn-badsub "::h2_mychan gorp"
rename ::h2_mychan ::chan
rename ::tcl::chan::pipe ::h2_mypipe
t rp-pipe "::h2_mypipe zzz yyy"
rename ::h2_mypipe ::tcl::chan::pipe
# 含空白改名（TclConvertElement 引用形）
rename ::tcl::chan::pipe {::h2 my pipe}
t rp-sp-pipe {{::h2 my pipe} a}
rename {::h2 my pipe} ::tcl::chan::pipe
rename ::chan {::h2 my chan}
t rn-sp-pipe {{::h2 my chan} pipe a}
t rn-sp-bare {{::h2 my chan}}
rename {::h2 my chan} ::chan
# 同源尾空格 ensemble 改写（encoding user）
namespace eval ::h2e9 {namespace ensemble create -map {mu ::tcl::encoding::user}}
t ens1-enc-user {::h2e9 mu a}

# ── 零参 / 缩写 / 双 pipe ──
t chan-bare {chan}
t chan-fq {::chan}
t chan-ren {rename ::chan ::h2_mc; set r [catch {::h2_mc} m]; rename ::h2_mc ::chan; error $m}
t chan-alias {interp alias {} h2ac {} chan; h2ac}
t chan-sp {::tcl::chan}
t ab-clos {chan clo a b c}
t ab-ns {namespace eval ::tcl::chan {clo a b c}}
t ab-bad {chan p a}
t ev0 {chan event}
t ev0-fq {::chan event}
t ev0-ren {rename ::chan ::h2_md; set r [catch {::h2_md event} m]; rename ::h2_md ::chan; error $m}
t pdc {chan pipe; chan pipe x}
t cfg-even {chan configure a b}
puts H2_CHAN_USAGE_DONE
