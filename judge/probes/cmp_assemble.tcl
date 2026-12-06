# cmp_assemble.tcl — tcl::unsupported::assemble semantics for the
# gen_assemble-52.1 subset: push / invokeStk / pop / jump+label /
# beginCatch+endCatch, and the "push 1" (should-be pushReturnCode) quirk.
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }

t a_push      {tcl::unsupported::assemble {push 1}}
t a_push_str  {tcl::unsupported::assemble {push hello}}
t a_push2     {tcl::unsupported::assemble {push a; push b}}
t a_over      {tcl::unsupported::assemble {push 1; over 0}}
t a_pop       {tcl::unsupported::assemble {push 1; pop}}
t a_swap      {tcl::unsupported::assemble {push a; push b; swap; pop}}
t a_label_jmp {tcl::unsupported::assemble {jump @end; push skipped; label @end; push done}}
t a_catch_ok  {tcl::unsupported::assemble {beginCatch @c; push 1; pop; endCatch; push ok; label @c; push bad}}
# a_catch_err 旧体用 `error boom` 指令——`error` 不在两侧实现/候选集
# （oracle 9.1 名册 156 名亦无 error），旧形的字节一致纯靠逐字候选
# 清单（K15 立案后必然分叉）。改用语料 assemble-52.1 同形：invokeStk
# 调 error 命令产生执行期异常落 catch（实现集内），钉执行期异常-落
# 点面（原形从未钉到这一面）。
t a_catch_err {tcl::unsupported::assemble {beginCatch @badLabel; push error; push boom; invokeStk 2; pop; push 0; jump @okLabel; label @badLabel; push 1; label @okLabel; endCatch; pop}}
t a_invoke    {tcl::unsupported::assemble {push string; push length; push abc; invokeStk 2; invokeStk 2}}
t a_invoke_rep {tcl::unsupported::assemble {
    beginCatch @badLabel
    push error
    push testing
    invokeStk 2
    pop
    push 0
    jump @okLabel
    label @badLabel
    push 1
    label @okLabel
    endCatch
    pop
}}
# a_bad_instr 旧形钉逐字候选清单——K15 立案（2026-12-06）后 rtcl 清单
# 诚实化，与 oracle 全量候选必然不同；改钉报错形状前缀（清单本体归
# assemble_honest_matrix.tcl 段 B 引擎自钉）。
t a_bad_instr {expr {[catch {tcl::unsupported::assemble {nosuchinstruction}} m]
    && [string match {bad instruction "nosuchinstruction": must be *} $m] ? {shape-ok} : "shape-bad<$m>"}}
t a_bad_label {tcl::unsupported::assemble {jump @nowhere}}
t a_dup_label {tcl::unsupported::assemble {label @x; label @x}}
t a_empty     {tcl::unsupported::assemble {}}
t a_getbc     {tcl::unsupported::getbytecode script {tcl::unsupported::assemble {push 1}}}
