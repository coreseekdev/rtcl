# oo22c — oo::define 多词形的定义点词锚 + create/define 脚本形
# （oo-22.7/8 机制面，逐字节钉 oracle 2026-12-10）。
# 机制映射（tclOODefineCmds.c MagicDefinitionInvoke 的
# TclInitRewriteEnsemble 词位携带律）：def 词重分派沿用**外层命令**
# 的字面量词序（rtcl = cur_cmd_word_srcs.offset_skip(2)），体的
# TIP280 词锚（proc.rs body_provenance 臂 1）在外层文件行上解析；
# oo::class create 的定义脚本词位 = 全命令词序 rest.len()+1 位
# （此前沿用 oo::define 形的 2 位 → 4 词命令错位落空）。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
oo::class create K {method m1 {} {info frame 0}}
oo::define K {method m2 {} {info frame 0}}
oo::define K method m3 {} {info frame 0}
oo::define K method m4 {
} {info frame 0}
oo::define K method m5 {
} {
	info frame 0
}
set k [K new]
p create-script {[$k m1]}
p define-script {[$k m2]}
p define-multi {[$k m3]}
p define-multi-line2 {[$k m4]}
p define-multi-line3 {[$k m5]}
oo::objdefine k method m6 {} {info frame 0}
p objdefine-multi {[$k m6]}
oo::objdefine k {
	method m7 {} {info frame 0}
}
p objdefine-script {[$k m7]}
