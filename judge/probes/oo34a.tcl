# oo34a — TIP 380/516 slot 框架内省矩阵 + op 语义（逐字节钉 oracle
# 2026-12-10）。机制映射：slotMethods[]/TclOODefineSlots/Slot_* 算法。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
# 内省矩阵（getMethods 面，oo-34.3-9）
proc getMethods obj {list [lsort [info object methods $obj -all]] [lsort [info object methods $obj -private]]}
p mt-filter {getMethods oo::define::filter}
p mt-mixin {getMethods oo::define::mixin}
p mt-super {getMethods oo::define::superclass}
p mt-variable {getMethods oo::define::variable}
p mt-ofilter {getMethods oo::objdefine::filter}
p mt-omixin {getMethods oo::objdefine::mixin}
p mt-ovariable {getMethods oo::objdefine::variable}
# methodtype 形（Getter/Setter/Resolver 声明名）
p mt1 {info object methodtype ::oo::define::mixin Get}
p mt2 {info object methodtype ::oo::define::mixin Set}
p mt3 {info object methodtype ::oo::define::mixin Resolve}
p mt4 {info object methodtype ::oo::define::filter Get}
p mt5 {catch {info object methodtype ::oo::define::filter Resolve} m; set m}
p mt6 {info object methodtype ::oo::objdefine::filter Get}
p mt7 {info class methodtype oo::Slot Get}
p mt8 {info class methodtype oo::Slot unknown}
p mt9 {info class methodtype oo::Slot --default-operation}
p mt10 {info class forward oo::Slot --default-operation}
p mt11 {info object forward ::oo::define::mixin --default-operation}
p mt12 {info object methodtype ::oo::configuresupport::readableproperties Get}
# 类级 scope 矩阵（oo::Slot）
p sc1 {lsort [info class methods oo::Slot -scope unexported]}
p sc2 {lsort [info class methods oo::Slot -scope public]}
p sc3 {lsort [info class methods oo::Slot -all]}
p sc4 {lsort [info class methods oo::Slot -all -private]}
p sc5 {lsort [info object methods oo::define::filter -all -private]}
p sc6 {info object methods oo::define::mixin -scope unexported}
# op 语义（类级 storage + op 形）
oo::class create C {method go {} {return go}}
p op1 {oo::define C {filter -append f1; info class filters C}}
p op2 {oo::define C {filter -clear; concat [info class filters C]}}
p op3 {oo::define C {filter f2 f3; info class filters C}}
p op4 {oo::define C {filter -prepend f0; info class filters C}}
p op5 {oo::define C {filter -remove f2; info class filters C}}
p op6 {oo::define C {variable -append vv; info class variables C}}
p op7 {oo::define C {variable -set v1 v2; info class variables C}}
p op8 {oo::define C {filter -grill zz}}
p op9 {catch {oo::define C {mixin -append C}} m; set m}
p op10 {oo::define C {filter; filter -append ff; info class filters C}}
p op11 {oo::define C {variable v; variable v v2; info class variables C}}
# 语境外
p out1 {::oo::define::filter -append x}
p out2 {::oo::define::filter -grill}
p out3 {::oo::define::mixin}
p out4 {::oo::define::filter}
