# Probe: ::tcl::<family>::<sub> 平行拆分族——16 族清单数/children 序/
# 独立命令坏名形/usage 嵌调用名/zipfs 拆分层专属（Find/tcl_library_init
# 双面）。
foreach fam {string file info chan namespace array zlib encoding binary process unicode prefix timer zipfs clock dict} {
    puts "$fam=[llength [info commands ::tcl::${fam}::*]]"
}
puts "children=[llength [namespace children ::tcl]]"
puts "call=[::tcl::string::length hello]"
puts "badsub: [catch {::tcl::string::lengt abc} m] <$m>"
puts "badname: [catch {::tcl::array::def x} m2] <$m2>"
# arity usage（objv 重写战役 string/file 中心渲染器收口后对齐）：
puts "arity-str: [catch {::tcl::string::length} m3] <$m3>"
puts "arity-map: [catch {::tcl::string::map} m5] <$m5>"
puts "arity-file: [catch {::tcl::file::tail} m6] <$m6>"
puts "arity-top: [catch {string map} m7] <$m7>"
puts "zipfs-Find-top: [catch {zipfs Find /tmp} m4] [string range $m4 0 30]"
puts "zipfs-Find-split: [catch {::tcl::zipfs::Find /nonexistent-zz} m5] <$m5>"
puts "tli-split: [::tcl::zipfs::tcl_library_init]"
puts "tli-top: [catch {zipfs tcl_library_init} m6] [string range $m6 0 30]"
