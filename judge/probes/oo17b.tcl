# oo17b — TIP 500 第三可见性位（scope-0 internal）+ unknown 核心方法矩阵
# 逐字节钉 oracle 2026-12-10（tclsh9.1）。机制映射 tclOOInfo.c
# InfoObjectMethodsCmd/InfoClassMethodsCmd + tclOOBasic.c TclOO_Object_Unknown。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}

oo::object create o
oo::class create sub
oo::class create C {method m {} {return 1}}
C create c

# -all -private = 全链实现名（含 scope-0 internal；真私有除外）
p o-all-priv     {lsort [info object methods o -all -private]}
p c-all-priv     {lsort [info object methods c -all -private]}
p cls-all-priv   {lsort [info class methods C -all -private]}
p ooobj-all-priv {lsort [info class methods oo::object -all -private]}
p oocls-all-priv {lsort [info class methods oo::class -all -private]}

# -scope 桶：scope-0 internal 只入 -scope unexported（自有表）
p ooobj-sc-unex  {lsort [info class methods oo::object -scope unexported]}
p ooobj-sc-pub   {lsort [info class methods oo::object -scope public]}
p ooobj-sc-priv  {lsort [info class methods oo::object -scope private]}
p oocls-sc-unex  {lsort [info class methods oo::class -scope unexported]}
p oocls-sc-pub   {lsort [info class methods oo::class -scope public]}
p o-sc-unex      {lsort [info object methods o -scope unexported]}
p o-sc-pub       {lsort [info object methods o -scope public]}

# -private 旧义（自有表非真私有）+ -all（公用全链）
p ooobj-priv     {info class methods oo::object -private}
p o-priv         {info object methods o -private}
p o-all          {lsort [info object methods o -all]}
p c-all          {lsort [info object methods c -all]}

# methodtype：自有核心方法形（继承面报 unknown method）
p o-mt-unknown   {catch {info object methodtype o unknown} m; set m}
p ooobj-mt-unknown {info class methodtype oo::object unknown}
p ooobj-mt-eval  {info class methodtype oo::object eval}
p oocls-mt-cwn   {info class methodtype oo::class createWithNamespace}

# unknown 核心方法调用面（oracle objv[skip] 命名律）
p o-unknown-x    {catch {o unknown x y} m; list $m $opts(-code)}
p o-unknown-noarg {catch {o unknown} m; list $m}
p my-unknown     {C method mk {} {return [catch {my unknown zap} m2]; list $m2}; catch {c mk} m3; set m3}
p my-unknown-ctx {C method mk2 {} {return [catch {my unknown zap} m2]; string map {\n |} $m2}; catch {c mk2} m4; set m4}

# oo-24.1 形：用户 unknown + next 落核心 unknown（原方法名报告）
oo::class create U {
    method dummy {} {}
    method unknown args {next {*}$args}
}
p u24 {catch {[U new] foo bar} m5; set m5}

# 用户 unknown 无 next：返回值即结果；$o 无方法名时 unknown 无参被调
oo::object create o2
oo::objdefine o2 method unknown args {return "U:>>$args<<"}
p u-noret {o2 foobar}
p u-noargs {o2}

# eval/variable 公用调用不可达（scope-0 外部不可见）
p pub-eval {catch {c eval {set q 1}} m6; set m6}
p pub-varname {catch {c varname v} m7; set m7}
p my-eval-ok {C method g {} {my eval {set zz 5}; my varname zz}; catch {c g} m8; set m8}
