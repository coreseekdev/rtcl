# msgcat idx-tree / catalog 首建定格序（oracle ClockMCGetListIdxTree +
# clock.tcl mcMergedCat 缓存面），2026-12-10：
#   * 隔离序（无 mcmset）→ 默认 numerals（"00".."99"）匹配、roman 词不匹配；
#   * mcmset 后（同 locale）→ roman 生效（catalog 未冻结面）；
#   * configure -clear 后 → 回默认面（mcMergedCat 重建面）；
#   * 套件序 face（mcmset 先于首个扫描）由 clock-gate clock-29 全组承担。
# %O 匹配语义钉形：贪婪最长前缀、大小写不敏感、值 = 1 基序号、无数字
# 回退（表在席时数字不匹配——oracle suite 内 %OH 12 mismatch 面）。
proc t {tag s f args} {
    set ::errorCode NONE
    set cmd [list clock scan $s -format $f]
    foreach {k v} $args { lappend cmd $k $v }
    set code [catch {uplevel 1 $cmd} r]
    if {$code} { set ec $::errorCode } else { set ec NONE }
    puts "$tag: $code|$ec|$r"
}
# 隔离序：默认 numerals（先于任何 mcmset）
t iso {2440588 30} {%J %OM} -base 0 -gmt true
t iso {2440588 ?}  {%J %OM} -base 0 -gmt true
t iso {2440588 xii} {%J %OH} -base 0 -gmt true
t iso {2440588 12}  {%J %OH} -base 0 -gmt true
t iso {2440588 59}  {%J %OS} -base 0 -gmt true
# mcmset 后（同 locale 复用面）
namespace eval ::tcl::clock {
    ::msgcat::mcmset en_US_roman {
        LOCALE_NUMERALS { ? i ii iii iv v vi vii viii ix
            x xi xii xiii xiv xv xvi xvii xviii xix
            xx xxi xxii xxiii xxiv xxv xxvi xxvii xxviii xxix
            xxx xxxi xxxii xxxiii xxxiv xxxv xxxvi xxxvii xxxviii xxxix
            xl xli xlii xliii xliv xlv xlvi xlvii xlviii xlix
            l li lii liii liv lv lvi lvii lviii lix
            lx lxi lxii lxiii lxiv lxv lxvi lxvii lxviii lxix
            lxx lxxi lxxii lxxiii lxxiv lxxv lxxvi lxxvii lxxviii lxxix
            lxxx lxxxi lxxxii lxxxiii lxxxiv lxxxv lxxxvi lxxxvii lxxxviii
            lxxxix xc xci xcii xciii xciv xcv xcvi xcvii xcviii xcix c }
    }
}
t pre {2440588 ?}  {%J %OM} -base 0 -gmt true -locale en_US_roman
t pre {2440588 xii} {%J %OH} -base 0 -gmt true -locale en_US_roman
t pre {2440588 12}  {%J %OH} -base 0 -gmt true -locale en_US_roman
# configure -clear 后
::tcl::unsupported::clock::configure -clear
t clr {2440588 ?}  {%J %OM} -base 0 -gmt true -locale en_US_roman
t clr {2440588 xii} {%J %OH} -base 0 -gmt true -locale en_US_roman
t clr {2440588 12}  {%J %OH} -base 0 -gmt true -locale en_US_roman
t clr {2440588 iiix} {%J %OH} -base 0 -gmt true -locale en_US_roman
t clr {2440588 XII}  {%J %OH} -base 0 -gmt true -locale en_US_roman
