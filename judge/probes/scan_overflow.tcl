unset -nocomplain v n
set r [scan {NaN} {%f%n} v n]
puts "NaN-only: r=$r v=[info exists v] n=[info exists n]"
unset -nocomplain v n
set r [scan {nan} {%f%n} v n]
puts "nan-only: r=$r v=[info exists v] n=[info exists n]"
unset -nocomplain w
set r [scan {fffffffffffffffff} %x w]; puts "x17f: r=$r w=$w"
set r [scan {-ffffffffffffffff} %x w]; puts "x-16f: r=$r w=$w"
set r [scan {9999999999999999999} %d w]; puts "d19: r=$r w=$w"
set r [scan {0xffffffffffffffff} %i w]; puts "i16f: r=$r w=$w"
set r [scan {377777777777777777777} %o w]; puts "o21: r=$r w=$w"
set r [scan {0x10000000000000000} %x w]; puts "x2p64: r=$r w=$w"
# ── 32 位窗口边界钉形（2026-12-04 oracle 实测补）──
set r [scan {18446744073709551614} %d w]; puts "d-2p64m2: r=$r w=$w"
set r [scan {18446744073709551615} %d w]; puts "d-2p64m1: r=$r w=$w"
set r [scan {18446744073709551615} %u w]; puts "u-2p64m1: r=$r w=$w"
set r [scan {9223372036854775808} %d w]; puts "d-2p63: r=$r w=$w"
set r [scan {4294967295} %d w]; puts "d-u32max: r=$r w=$w"
set r [scan {-2147483649} %d w]; puts "d-i32min1: r=$r w=$w"
