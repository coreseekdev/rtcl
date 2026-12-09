# oofile — info frame file 键单点绝对化（通用面，逐字节钉 oracle
# 2026-12-10）。机制映射（tclBasic.c TclEvalEx 的
# Tcl_FSGetNormalizedPath 律）：file 键 = 归一化绝对路径（相对路径
# 脚本/source 同律）；errorInfo 的 (file "..." line N) 帧走原始路径
# 不经此点（两面各自钉定）。
# 探针自定位：aux 文件与探针同目录（source 以绝对路径取——probe
# runner 的 cwd = worktree 根，相对 source 落不到 probes/）。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
proc pp {} {info frame 0}
p rel-script-proc {pp}
p rel-script-top {info frame 0}
set aux [file join [file dirname [info script]] oofile_aux.tcl]
set auxerr [file join [file dirname [info script]] oofile_err.tcl]
source $aux
p sourced {aux1}
# 错误帧的 file 键 = 原始路径（errorInfo 面，不经归一化点）：
p error-frame {source $auxerr}
# 缺文件文案（oracle 字节形：no such file or directory，无 os error 后缀）：
p missing-file {source $aux-nope.tcl}
