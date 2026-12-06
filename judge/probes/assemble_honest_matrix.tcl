# assemble_honest_matrix.tcl — ::tcl::unsupported::assemble 诚实面矩阵
# （ARCH-TODO 2.2 E4 / KNOWN-STUBS K15，2026-12-06）
#
# 立案分歧（不许进逐字节一致段）：bad instruction 的 must-be 清单。
#   rtcl   = 诚实实现集 11 拼写：push pop swap over nop invokeStk
#            jump jump4 beginCatch endCatch label（misc.rs
#            cmd_assemble 的 match 臂）；
#   oracle = 9.1 全量 156 名候选清单（tclAssembly.c 的指令名册，
#            "or yield" 收尾——yield 乱序在尾）。
#   完整汇编器 = 独立项目；在此之前 rtcl 的清单只 advertise 实现。
#
# 段 A（字节一致面）：实现集 happy path、共同错误形（undefined /
#   duplicate label、arity、stack underflow、unbalanced）、bad
#   instruction 报错形状前缀 + errorCode。getbytecode/字节模型面归
#   cmp_assemble（另一回事，不在此钉）。
# 段 B（rtcl 侧自钉——经 ::tcl::build-info 识别引擎后各自断言各自
#   已立案行为，输出归一为同形 ok 行；rtcl 侧回退成逐字抄清单即红）：
#   b1 诚实清单逐字形；b2 反 advertise 哨兵（add/dup/jumpFalse 不得
#   入清单）；b3 ARCH-TODO 记载的分叉实例（add; done 两侧各报各的）；
#   b4 add 可执行性分叉（oracle 执行 → 3 / rtcl 诚实拒绝）；
#   b5 全量 156 名逐一过机：rtcl 接受集恰为 11 拼写、oracle 156 全收。

proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }

# ── 段 A：两侧共同面（逐字节一致）────────────────────────────
t a_push       {tcl::unsupported::assemble {push hello}}
t a_swap_pop   {tcl::unsupported::assemble {push a; push b; swap; pop}}
t a_over       {tcl::unsupported::assemble {push 1; over 0}}
t a_pop        {tcl::unsupported::assemble {push 1; pop}}
t a_nop        {tcl::unsupported::assemble {nop; nop; push z}}
t a_label_jmp  {tcl::unsupported::assemble {jump @end; push skipped; label @end; push done}}
t a_jump4      {tcl::unsupported::assemble {jump4 @end; push skipped; label @end; push done}}
t a_catch      {tcl::unsupported::assemble {beginCatch @c; push 1; pop; endCatch; push ok; label @c; push bad}}
t a_invoke     {tcl::unsupported::assemble {push string; push length; push abc; invokeStk 2; invokeStk 2}}
t a_bad_label  {tcl::unsupported::assemble {jump @nowhere}}
t a_dup_label  {tcl::unsupported::assemble {label @x; label @x}}
t a_empty      {tcl::unsupported::assemble {}}
# a_arity0/a_push_arity 用 :: 限定名调用（unsupported_assemble u1 形）。
# 注：裸名 `tcl::unsupported::assemble` 调用时 rtcl 的 usage 串仍硬编码
# `::tcl::unsupported::assemble`，oracle 回显调用形——D1 族 usage 面
# 既有分歧，与本探针管辖面（K15 诚实清单）无关，不顺手修。
t a_arity0     {::tcl::unsupported::assemble}
t a_push_arity {::tcl::unsupported::assemble {push}}
t a_underflow  {tcl::unsupported::assemble {pop}}
t a_unbalanced {tcl::unsupported::assemble {push a; push b}}
# 报错形状前缀 + errorCode（清单本体 = K15 立案分歧，勿钉）。
set m {}
catch {::tcl::unsupported::assemble {frobnicate}} m
puts "a_bad_shape|[catch {::tcl::unsupported::assemble {frobnicate}} x]|[string match {bad instruction "frobnicate": must be *} $x]|$errorCode"

# ── 段 B：引擎自钉（立案分歧面，输出归一为同形 ok 行）──────────
set is_rtcl [string match {*rust*} [::tcl::build-info]]

# b1: 诚实清单逐字形（rtcl 侧）；oracle 侧钉候选清单尾形（", or yield"）。
set honest_msg {bad instruction "frobnicate": must be push, pop, swap, over, nop, invokeStk, jump, jump4, beginCatch, endCatch, or label}
catch {::tcl::unsupported::assemble {frobnicate}} m
set v1 [expr {$is_rtcl ? ($m eq $honest_msg)
                        : [string match {bad instruction "frobnicate": must be *, or yield} $m]}]
puts "b1_honest_must_be|[expr {$v1 ? {ok} : "MSG<$m>"}]"

# b2: 反 advertise 哨兵——未实现指令名不得出现在清单里。
#   rtcl：add/dup/jumpFalse 三哨兵必须缺席；oracle：全量候选在席（reference 形）。
set v2 [expr {$is_rtcl ? ([string first {, add,} ",$m,"] < 0
                           && [string first {, dup,} ",$m,"] < 0
                           && [string first {, jumpFalse,} ",$m,"] < 0)
                        : ([string first {, add,} $m] >= 0
                           && [string first {, dup,} $m] >= 0
                           && [string first {, jumpFalse,} $m] >= 0)}]
puts "b2_no_overadvertise|[expr {$v2 ? {ok} : "MSG<$m>"}]"

# b3: ARCH-TODO E4 记载的分叉实例——`push 1; push 2; add; done`：
#   oracle 接受 add → 报 done；rtcl 诚实拒绝 → 报 add（逐字钉报错模板
#   换名形：指令名进消息槽，清单 = 诚实集）。各钉各的。
set honest_add {bad instruction "add": must be push, pop, swap, over, nop, invokeStk, jump, jump4, beginCatch, endCatch, or label}
catch {::tcl::unsupported::assemble {push 1; push 2; add; done}} m3
set v3 [expr {$is_rtcl ? ($m3 eq $honest_add)
                        : [string match {bad instruction "done": must be *, or yield} $m3]}]
puts "b3_add_done_fork|[expr {$v3 ? {ok} : "MSG<$m3>"}]"

# b4: add 可执行性分叉——oracle {push 1; push 2; add} → 3；rtcl 诚实拒绝（逐字）。
catch {::tcl::unsupported::assemble {push 1; push 2; add}} m4
set v4 [expr {$is_rtcl ? ($m4 eq $honest_add) : ($m4 eq 3)}]
puts "b4_add_exec_fork|[expr {$v4 ? {ok} : "MSG<$m4>"}]"

# b5: 全量矩阵——oracle 候选 156 名逐一过机。
#   分类：报错以 bad instruction 开头 = 拒绝；其余（wrong # args /
#   stack underflow / ...）= 拼写被接受。
#   rtcl：拒绝集恰为 156 − 11；oracle：拒绝集为空（156 全收，reference 形）。
set allops {push add append appendArray appendArrayStk appendStk arrayExistsImm arrayExistsStk arrayMakeImm arrayMakeStk beginCatch bitand bitnot bitor bitxor clockRead concat concatStk coroName currentNamespace dictAppend dictExists dictExpand dictGet dictGetDef dictIncrImm dictLappend dictPut dictRecombineStk dictRecombineImm dictRemove dictSet dictUnset div dup endCatch eq eval evalStk exist existArray existArrayStk existStk expon expr exprStk ge gt incr incrArray incrArrayImm incrArrayStk incrArrayStkImm incrImm incrStk incrStkImm infoLevelArgs infoLevelNumber invokeStk isEmpty jump jump4 jumpFalse jumpFalse4 jumpTable jumpTableNum jumpTrue jumpTrue4 label lappend lappendArray lappendArrayStk lappendList lappendListArray lappendListArrayStk lappendListStk lappendStk le lindexMulti list listConcat listIn listIndex listIndexImm listLength listNotIn load loadArray loadArrayStk loadStk lsetFlat lsetList lshift lt mod mult neq nop not nsupvar numericType originCmd over pop pushReturnCode pushReturnOpts pushResult regexp resolveCmd reverse rshift store storeArray storeArrayStk storeStk strcaseLower strcaseTitle strcaseUpper strcmp strcat streq strfind strge strgt strindex strle strlen strlt strmap strmatch strneq strrange strreplace strrfind strtrim strtrimLeft strtrimRight sub swap tclooClass tclooId tclooIsObject tclooNamespace tclooSelf tryCvtToBoolean tryCvtToNumeric uminus unset unsetArray unsetArrayStk unsetStk uplus upvar variable verifyDict yield}
set hon {push pop swap over nop invokeStk jump jump4 beginCatch endCatch label}
set rejected {}
foreach n $allops {
    catch {::tcl::unsupported::assemble $n} r
    if {[string match {bad instruction *} $r]} { lappend rejected $n }
}
if {$is_rtcl} {
    set expect {}
    foreach n $allops {
        if {[lsearch -exact $hon $n] < 0} { lappend expect $n }
    }
    set v5 [expr {[lsort $rejected] eq [lsort $expect]}]
} else {
    set v5 [expr {[llength $rejected] == 0}]
}
puts "b5_accept_matrix|[expr {$v5 ? {ok} : "REJ<[llength $rejected] of [llength $allops]: [lrange $rejected 0 7]>"}]"
