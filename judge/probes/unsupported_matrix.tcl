# Probe: ::tcl::unsupported:: 四虚拟面可见性 + 调用形（可见性重构：
# eval.rs unknown 漏斗 → 注册实体——info commands 可列，oracle 同形；
# disassemble/getbytecode 的成功文本 = rtcl 自有指令集（probes-known
# 定调不兼容），本探针只钉名册/arity/representation 行为）。
foreach c {::tcl::unsupported::getbytecode ::tcl::unsupported::disassemble ::tcl::unsupported::representation ::tcl::unsupported::loadIcu ::tcl::unsupported::corotype ::tcl::unsupported::assemble} {
    puts "$c: [info commands $c] [catch {$c} m] [string range $m 0 45]"
}
# repr 的 object pointer/refcount = 实现内部数值（oracle 打原生指针
# ——probes-known 同调，非逐字面）；只钉形态前缀（list/pure string）。
puts "repr-list: [catch {::tcl::unsupported::representation [list a b]} m2] [string range $m2 0 24]"
puts "repr-str: [catch {::tcl::unsupported::representation hello} m3] [string range $m3 0 24]"
puts "repr-arity: [catch {::tcl::unsupported::representation} m4] <$m4>"
