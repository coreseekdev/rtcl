# e2: fCmd copy/rename/link — tclFCmd.c 机制面（oracle 逐字节钉形）
#
# - file copy/rename 的**目录目标**：单源以尾名落入（fCmd-28 前形）；
#   多源目标必须为已存在目录（`error renaming: target "X" is not a
#   directory`）；copy 的目录源 = 递归深拷（CopyDirectory）。
# - file link 的三形（TclFileLinkCmd）：objc=3 首词必为
#   -symbolic|-hard（前缀匹配，bad option 文案）；相对 target 以
#   linkname 的目录解析（fCmd-28.20/21/22）；错误三面 already
#   exists / target doesn't exist / posix 原文（28.5/10/10.1）；双
#   动作文件落 hard（28.9.1 nlink 钉形）；成功返回 target 原词。
# - file mkdir "" = SplitPath 归零（can't create directory "": no
#   such file or directory，fCmd-4.5）。
# - file rename 跨设备 = EXDEV → copy+delete 回退（12.9/12.10）。
proc t {label script} {
    set code [catch {uplevel 1 $script} r]
    puts "$label|$code|$r"
}

file delete -force /tmp/rtcl_fcmd_probe
file mkdir /tmp/rtcl_fcmd_probe
cd /tmp/rtcl_fcmd_probe

# copy into directory
t mk {close [open a w]; close [open b w]; file mkdir d}
t multi-copy {file copy a b d}
t in-d {lsort [glob -directory d *]}
t copy-exist {file copy a d}
# rename multi-source forms
t rename-multi-nodir {file rename d d2x}
t mkdir-d2 {file mkdir d2}
t rename-multi {file rename d/a d/b d2}
t in-d2 {lsort [glob -directory d2 *]}
t rename-exist {close [open e w]; file rename e d2}
# dir recursive copy
t dir-copy {file copy d2 d3}
t in-d3 {lsort [glob -directory d3 *]}
# link faces
t link-badopt {file link abc b c}
t link-badopt2 {file link -abc b c}
t link-usage {file link}
t link-usage2 {file link a b c d}
t link-exist {file link d2 d2}
t link-mkdir {file mkdir d1/d2/d3}
t link-rel-missing {file link d1/l2 d1/d2}
t link-rel-ok {file link d1/l2 d2}
t link-rel-val {file link d1/l2}
t mkdir-empty {file mkdir ""}
t cross-rename {set s [close [open cr.txt w]]; file mkdir xdev; file rename cr.txt xdev; list [file exists cr.txt] [file exists xdev/cr.txt]}
file delete -force /tmp/rtcl_fcmd_probe
