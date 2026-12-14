# N2/encoding 钉形：convertfrom/convertto 的 -profile strict/replace/tcl8
# 面 = tclEncoding.c 表/转义/16-32 位/cesu-8 转换 proc 的移植（2026-12-14
# oracle 实跑逐字节；util/icu/msgcat/encoding 收敛批）。含 -failindex 变
# 位律（decode = 已消费字节、encode = 源 UTF-8 字节偏）、ByteArray 串
# 表示的 Tcl_UtfToUniChar 宽容律（cp1252 裸尾字节）、encoding dirs 的
# 列表判废与回显。
proc err {label script} {
    set code [catch {uplevel 1 $script} r opts]
    set ec {}
    if {$code} {set ec [dict get $opts -errorcode]}
    puts "$label -> $code|$r|$ec"
}
proc fi {label script varname} {
    upvar 1 $varname pos
    set pos {}
    set code [catch {uplevel 1 $script} r]
    puts "$label -> $code|$r|pos=$pos"
}
# 表解码三轮廓（jis0208 无效对 / gb12345 截断首字节）
err t1 {encoding convertfrom -profile strict jis0208 \x78\x79}
err t2 {encoding convertfrom -profile replace jis0208 \x78\x79}
err t3 {encoding convertfrom -profile tcl8 jis0208 \x78\x79}
err t4 {encoding convertfrom -profile strict gb12345 x}
err t5 {encoding convertfrom -profile replace gb12345 x}
err t6 {encoding convertfrom -profile tcl8 gb12345 x}
# 表编码 strict（不可编码字符）+ -failindex 变位
err t7 {encoding convertto -profile strict jis0208 \\}
err t8 {encoding convertto -profile tcl8 jis0208 \\}
err t9 {encoding convertto -profile strict iso2022 \U1f600}
err t10 {encoding convertto -profile replace iso2022 \U1f600}
fi t11 {encoding convertto -profile strict -failindex p jis0208 \\} p
fi t12 {encoding convertto -profile strict -failindex p iso2022 \u4e2d€x} p
# -failindex 解码变位（部分输出 + 失败字节位）
fi t13 {encoding convertfrom -failindex p -profile strict ascii A\xC1} p
fi t14 {encoding convertfrom -failindex p -profile strict ascii AÁB} p
fi t15 {encoding convertfrom -failindex p iso2022-jp "\x1b\$B\$*;n\$"} p
# 转义编码三轮廓（无效转义 / 截断尾）
err t16 {encoding convertfrom -profile strict iso2022-jp x\x1B\x7Aaby}
err t17 {encoding convertfrom -profile tcl8 iso2022-jp x\x1B\x7Aaby}
err t18 {encoding convertfrom -profile replace iso2022-jp "\x1b\$B\$*;n\$"}
err t19 {encoding convertfrom -profile strict iso2022-jp "\x1b\$B\$*;n\$"}
err t20 {encoding convertfrom -profile tcl8 iso2022-jp "\x1b\$B\$*;n\$"}
# ucs-2 代理对合成 + 孤立代理
err t21 {encoding convertfrom ucs-2 \xD8\xD8\xDC\xDC}
err t22 {format %x [scan [encoding convertfrom ucs-2 \xD8\xD8\xDC\xDC] %c]}
err t23 {encoding convertfrom -profile strict ucs-2 \xD8\xD8}
err t24 {encoding convertfrom -profile replace ucs-2 \xD8\xD8}
# cesu-8 C0 80 特列 + 改 UTF-8 的 ByteArray 串表示宽容律
err t25 {encoding convertfrom -profile tcl8 cesu-8 \xC0\x80}
err t26 {encoding convertfrom -profile strict cesu-8 \xC0\x80}
err t27 {encoding convertfrom -profile replace cesu-8 \xC0\x80}
err t28 {encoding convertto utf-8 [binary format H* 5AE080]}
err t29 {encoding convertto utf-8 [binary format H* 5AE080xxxxxx]}
err t30 {string length [binary format H* 5AE080]}
err t31 {encoding convertto ascii [binary format H* 5A8099]}
# encoding dirs 判废 / 回显 / getter（默认 dirs 随构建内嵌布局差，不钉
# 默认值——只钉 setter 律）
err t32 {encoding dirs "\{not a list"}
# ascii/utf-16 面（回归钉：既有 strict 判废与桥字符）
err t35 {encoding convertfrom -profile strict ascii \xC1}
err t36 {encoding convertfrom -profile tcl8 ascii \x80\x99}
err t37 {encoding convertfrom -profile replace utf-16be \xD8\xd8}
err t38 {encoding convertto -profile strict utf-8 "ZX\uD800"}
err t39 {encoding convertto -profile tcl8 utf-8 "ZX\uD800"}
