# evloop-owner: 事件回调期 recursionlimit 按 owner interp 裁决
#（oracle interp.test 29.3.10b/11b 律）。
#
# master 的 after 事件在 child 的 update 期触发（线程级队列），在
# master 语境求值并改 child 的 limit；child 回到自身嵌套后按**自己**的
# 新 limit 裁决。29.3.10b：update 在嵌套 4，回来 eval 到 5 ≥ 4 = 溢出；
# 29.3.11b：update 在 5，同域内 `$set x ok` 是普通命令派发（不推
# eval 层）→ ok，随后 eval 到 6 ≥ 5 = 溢出。
# oracle 2026-12-13 实跑：
#   10b → 1 {too many nested evaluations (infinite loop?)}
#   11b → 1 {too many nested evaluations (infinite loop?)}
#   12b（limit 6，同形）→ 0 ok
#   10a（update 在 5，set 同 eval 域）→ 0 ok

proc run_case {limit body} {
    interp create lc
    after 0 [list lc recursionlimit $limit]
    set r1 [lc eval [list catch $body msg]]
    set r2 [lc eval {set msg}]
    interp delete lc
    return "$r1|$r2"
}

# 10b：update 在嵌套 4，回来 eval 到 5。
puts "10b|[run_case 4 {
    eval {
        eval {
            eval {
                update
                eval {
                    set x ok
                }
            }
        }
    }
}]"

# 11b：update 在嵌套 5（eval 5 层内 update 后 `$set x ok`）。
puts "11b|[run_case 5 {
    eval {
        eval {
            eval {
                eval {
                    update
                    set set set
                    $set x ok
                }
            }
        }
    }
}]"

# 12b：limit 6 同形 = ok。
puts "12b|[run_case 6 {
    eval {
        eval {
            eval {
                eval {
                    update
                    set set set
                    $set x ok
                }
            }
        }
    }
}]"

# 10a：update 在嵌套 5，set 在同一 eval 域（不推层）= ok。
puts "10a|[run_case 4 {
    eval {
        eval {
            eval {
                eval {
                    update
                    set x ok
                }
            }
        }
    }
}]"
