# f2: OO 四小面（D4 遗留，tclOO*.c 机制面逐字节钉 oracle）
#
# a. oo::singleton new 实例带 ::oo::SingletonInstance mixin
#    （tclOOBasic.c TclOO_Singleton_New + MarkAsSingleton +
#    TclOO_SingletonInstance_Destroy/_Cloned）；
# b. -errorstack 合成帧 + info level 0：oo::class create 与 next 驱动
#    定义脚本的 CALL {::oo::define ::C {...}}（tclOOBasic.c:287-308）；
# c. ::oo::ObjN 跨子解释器计数 = 线程/树共享（tclOO.c:904
#    ++fPtr->tsdPtr->nsCount）；
# d. nextto 实参转发、过滤/不可达/非类/错误码、内建构造器 >1 参 usage
#    （tclOOBasic.c TclOONextToObjCmd + TclOO_Class_Constructor）。

# --- 2c: ::oo::ObjN 跨子解释器计数（须最先测，固定起始编号） ---
puts "2c_p_obj=[info object creationid oo::object]|[info object namespace oo::object]"
puts "2c_p_sing=[info object creationid oo::singleton]|[info object namespace oo::singleton]"
set o1 [oo::object new]
puts "2c_o1=$o1|[info object creationid $o1]"
set ci [interp create]
puts "2c_c_obj=[$ci eval {info object creationid oo::object}]|[$ci eval {info object namespace oo::object}]"
puts "2c_c_sing=[$ci eval {info object creationid oo::singleton}]|[$ci eval {info object namespace oo::singleton}]"
set o2 [$ci eval {oo::object new}]
puts "2c_o2=$o2|[$ci eval [list info object creationid $o2]]"
interp delete $ci
set o3 [oo::object new]
puts "2c_o3=$o3|[info object creationid $o3]"

# --- 2a: oo::singleton + ::oo::SingletonInstance mixin ---
puts "2a_si_methods=[info class methods ::oo::SingletonInstance]"
puts "2a_si_methods_priv=[info class methods ::oo::SingletonInstance -private]"
puts "2a_s_methods=[info class methods ::oo::singleton]"
puts "2a_s_methods_all=[info class methods ::oo::singleton -all]"
oo::singleton create F2S {
    method val {} { return 42 }
}
set sa [F2S new]
set sb [F2S new]
puts "2a_same=[expr {$sa eq $sb}]"
puts "2a_mixins=[info object mixins $sa]"
puts "2a_isa_mixin=[info object isa mixin $sa ::oo::SingletonInstance]"
puts "2a_isa_typeof=[info object isa typeof $sa ::oo::SingletonInstance]"
puts "2a_destroy=[catch {$sa destroy} m o]|$m|[dict get $o -errorcode]"
puts "2a_copy=[catch {oo::copy $sa} m o]|$m|[dict get $o -errorcode]"
puts "2a_create=[catch {F2S create x} m o]|$m|[dict get $o -errorcode]"
rename $sa ""
set sc [F2S new]
puts "2a_after_ren=[expr {$sc ne $sa}]|[info object mixins $sc]"
oo::class create F2M { method m {} { return m } }
oo::singleton create F2S2 {
    constructor {} { oo::objdefine [self] mixin F2M }
}
set s2 [F2S2 new]
puts "2a_prepend=[info object mixins $s2]"

# --- 2b: -errorstack + info level 0 合成 ::oo::define 帧 ---
oo::class create F2C {
    puts "2b_C_lvl0=[info level 0]"
}
oo::class create F2Meta {
    superclass oo::class
    constructor script {
        next $script
    }
}
F2Meta create F2D {
    puts "2b_D_lvl0=[info level 0]"
}
catch {
    oo::class create F2Err1 {
        error boom1
    }
} m o
puts "2b_es1=[dict get $o -errorstack]"
catch {
    F2Meta create F2Err2 {
        error boom2
    }
} m o
puts "2b_es2=[dict get $o -errorstack]"
puts "2b_ei2=[dict get $o -errorinfo]"

# --- 2d: nextto 全形与内建构造器 usage ---
oo::class create F2A { method x {a b} { return "A:$a:$b:[info level 0]" } }
oo::class create F2B {
    superclass F2A
    method x {args} { nextto F2A {*}$args }
}
set binst [F2B new]
puts "2d_ok=[$binst x 1 2]"
puts "2d_arity=[catch {$binst x 1} m o]|$m|[dict get $o -errorcode]"
oo::class create F2C2 {
    superclass F2B
    method x {c args} { nextto $c {*}$args }
}
oo::object create f2_notcls
set c2 [F2C2 new]
puts "2d_noobj=[catch {$c2 x nosuch} m o]|$m|[dict get $o -errorcode]"
puts "2d_notcls=[catch {$c2 x f2_notcls} m o]|$m|[dict get $o -errorcode]"
puts "2d_notthere=[catch {$c2 x oo::object} m o]|$m|[dict get $o -errorcode]"
puts "2d_notreach=[catch {$c2 x F2C2} m o]|$m|[dict get $o -errorcode]"
puts "2d_outside=[catch {::oo::Helpers::nextto} m o]|$m|[dict get $o -errorcode]"
oo::class create F2CtorObj { constructor {} { nextto oo::object a b } }
puts "2d_ctor_obj=[catch {F2CtorObj new} m o]|$m|[dict get $o -errorcode]"
oo::class create F2CtorCls { superclass oo::class; constructor {} { nextto oo::class a b } }
puts "2d_ctor_cls=[catch {F2CtorCls new} m o]|$m|[dict get $o -errorcode]"
