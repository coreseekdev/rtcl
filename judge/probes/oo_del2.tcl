# oo_del2 — oo.test oo-1.18.4/5 原体钉形（child interp 边界；oracle 逐字节）
#
# 上游 tests/oo.test 1.18.4/1.18.5 的 -setup/-body/-cleanup 原体：
# 子解释器内建类 B（superclass oo::class + 用户构造器），构造器 next
# 两次（首发成功落语境对象 C 的定义脚本，二发撞 DUP/环）——错误穿
# interp 边界（完成码面，D3 interp 边界 Return 修复的同机制）。

proc head {label} { puts "== $label" }

head "t1-oo-1.18.4"
interp create child
set code [catch {
    child eval {
	oo::class create A
	oo::class create B {
	    superclass oo::class
	    constructor {} {
		next {superclass A}
		next {superclass -append A}
	    }
	}
	[B create C] create d
    }
} msg opts]
puts "code=$code msg=$msg"
puts "ec=[dict get $opts -errorcode]"
interp delete child

head "t2-oo-1.18.5"
interp create child
set code [catch {
    child eval {
	oo::class create A
	oo::class create B {
	    superclass oo::class
	    constructor {c} {
		next {superclass A}
		next [list superclass -append {*}$c]
	    }
	}
	[B create C {B C}] create d
    }
} msg opts]
puts "code=$code msg=$msg"
puts "ec=[dict get $opts -errorcode]"
interp delete child

head "t3-survivors"
interp create child
child eval {
    oo::class create A
    oo::class create B {
	superclass oo::class
	constructor {} {
	    catch {next {superclass A}}
	    catch {next {superclass -append A}}
	}
    }
    B create C
}
puts "B.supers=[child eval {info class superclass B}]"
puts "C.isclass=[child eval {info object isa class C}]"
puts "C.supers=[child eval {info class superclass C}]"
# 子解释器间 ::oo::ObjN 计数=进程全局面（rtcl 与 tclsh 的 interp 基础
# 设施记账不同源）——委托面以结构判据钉（mixin 恰一条且为类）。
puts "C.has-del=[child eval {llength [info object mixins C]}]"
puts "C.del-isa-class=[child eval {info object isa class [lindex [info object mixins C] 0]}]"
interp delete child
