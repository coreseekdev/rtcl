# 边界扫描器差分矩阵（ARCH-TODO G1 守卫，源自审查附录 A scanners.tcl）：
# info complete 与 subst 的 29 个词界/注释/${} 嵌套用例——五套边界扫描
# 器的规则分歧钉面。止血后目标是全绿；残余红线以 probe-baseline 立案。
set c(lone-open-brace)          "\{"
set c(lone-close-brace)         "\}"
set c(empty-braces)             "\{\}"
set c(escaped-close-in-brace)   "\{\\\}"
set c(escaped-open-in-brace)    "\{\\\{"
set c(open-quote)               "\""
set c(escaped-quote-in-string)  "\"a\\\""
set c(string-closed-cmdsub)     "\"a\[b]c\""
set c(string-open-cmdsub)       "\"a\[b]c"
set c(trailing-one-backslash)   "a\\"
set c(trailing-two-backslashes) "a\\\\"
set c(comment-brace-newline)    "# \{\n"
set c(comment-brace-eof)        "# \{"
set c(comment-continuation)     "# \\\n\}\n"
set c(comment-quote-eof)        "# \""
set c(cmdsub-braced)            "set x \[list \{a\} b]"
set c(cmdsub-brace-open)        "set x \[list \{a\} b"
set c(nested-braces)            "set x \{a \{b \{c\}\}\} y"
set c(nested-brace-missing)     "set x \{a \{b \{c\}\} y"
set c(dollar-brace-nested)      "\$\{a\{b\}c\}"
set c(expand-marker)            "\{*\}\$x"
set c(quote-in-brace)           "set x \{a\"b\}"
set c(brace-in-quote)           "set x \"a\{b\""
set c(brace-in-quote-unclosed)  "set x \"a\{b"
set c(crlf-complete)            "set x \{\r\n\}\r\n"
set c(crlf-open)                "set x \{\r\n"
set c(quote-mid-word-in-cmdsub) "set x \[llength a\"b]"
set c(semicolon-split)          "set a 1; set b 2"
set c(backslash-newline-in-brace) "set x \{a\\\nb\}"
foreach name [lsort [array names c]] {
    set s $c($name)
    set ic [info complete $s]
    set code [catch {subst -nocommands -nobackslashes $s} m]
    puts "$name|complete=$ic|subst=$code|[string map {\n N \r R} [string range $m 0 40]]"
}
