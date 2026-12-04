# Probe: file tail/dirname 逐字段语义（tclPathPart；`.`/`..` 保真、
# dirname 逐字前缀不归一、裸名 "."、根自返）。
foreach p {/a/b/. /a/b/.. /a/b/ /a/b /a/. . .. /a/b/./c /} {
    puts "p=$p tail=<[file tail $p]> dir=<[file dirname $p]>"
}
