# oo-6.x forward 机制族钉形：解析 scope（对象定义/创建语境 ns）+
# wrongargs 重写（ensemble rewrite 累计）。对照 oracle tclsh9.1。
catch {oo::class destroy fooClass}
catch {rename foo {}}
catch {rename fooClass {}}
catch {namespace delete foo}

# oo-6.1：forward 到内建（lappend）。
oo::object create foo
oo::objdefine foo {
    forward a lappend
    forward b lappend result
}
set result {}
foo a result 1
foo b 2
foo destroy
puts "6.1=$result"

# oo-6.2：forward 目标在**对象命名空间**解析（constructor 的 proc 同 ns）。
proc foo {} {return bad}
oo::class create fooClass
oo::define fooClass {
    constructor {} {
	proc foo {} {return good}
    }
    forward bar foo
}
puts "6.2=[[fooClass new] bar]"

# oo-6.4：绝对名不受对象 ns 内同名遮蔽（全局 foo 重定义为 good）。
proc foo {} {return good}
oo::define fooClass {
    constructor {} {
	proc foo {} {return bad}
    }
    forward bar2 ::foo
}
puts "6.4=[[fooClass new] bar2]"

# oo-6.5/6.6：相对限定名 foo::foo 在对象 ns 先试、再回全局。
namespace eval foo {}
proc foo::foo {} {return good}
oo::define fooClass {
    constructor {} {
	proc foo {} {return bad}
    }
    forward bar3 foo::foo
}
puts "6.5=[[fooClass new] bar3]"
proc foo::foo {} {return bad}
oo::define fooClass {
    constructor {} {
	namespace eval foo {
	    proc foo {} {return good}
	}
    }
    forward bar4 foo::foo
}
puts "6.6=[[fooClass new] bar4]"

# oo-6.7：解析 scope 逐对象（各实例 ns 各自的 curns）。
oo::define fooClass {
    constructor {} {
	proc curns {} {namespace current}
    }
    forward ns curns
}
puts "6.7=[expr {[[fooClass new] ns] ne [[fooClass new] ns]}]"

# oo-6.8-6.10：wrongargs 重写（单步 forward，头 = 方法调用词）。
oo::define fooClass {
    forward test my handler
    method handler {a b c} {}
}
fooClass create ::fooc
set code [catch {fooc test} r o]
puts "6.8=$code|$r"
set code [catch {fooc test 1 2 3} r o]
puts "6.9=$code|$r"
set code [catch {fooc test 1 2} r o]
puts "6.10=$code|$r"

# oo-6.14/6.15：多步 forward（inserted 累计）。
oo::define fooClass {
    forward test my handler1 p
    forward handler1 my handler q
    method handler {a b c} {}
}
set code [catch {fooc test} r o]
puts "6.14=$code|$r"
set code [catch {fooc test 1} r o]
puts "6.15=$code|$r"

# oo-6.18：内建目标（string length）的 wrongargs 重写。
oo::define fooClass {
    forward len string length
}
set code [catch {fooc len a b} r o]
puts "6.18=$code|$r"

fooc destroy
fooClass destroy
rename foo {}
namespace delete foo
