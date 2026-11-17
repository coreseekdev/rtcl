# Jupyter-like：脚本即 notebook——富输出锚点 + 交互 widget（ROADMAP L3 配方）
ui::surface .s -title "Notebook — analysis"
ui::text .s.h1 -text "单元 1 · 概览" -variant h3
ui::kv .s.info -path /summary -keys {rows errors window}
ui::divider .s.d1
ui::text .s.h2 -text "单元 2 · 错误率（24h）" -variant h3
ui::chart .s.chart -vegalite {{"data":{"name":"/rate"},"mark":"line","encoding":{"x":{"field":"t"},"y":{"field":"v","type":"quantitative"}}}}
ui::divider .s.d2
ui::text .s.h3 -text "单元 3 · 参数与执行" -variant h3
ui::form .s.form -path /params -schema {{"type":"object","properties":{"window":{"type":"string","title":"Window"},"threshold":{"type":"number","title":"Threshold"}},"required":["window"]}} -command {puts run}
ui::model set /summary/rows 128400
ui::model set /summary/errors 386
ui::model set /summary/window "24h"
ui::model set /rate/0 {{"t":"00","v":0.21}}
ui::model set /rate/1 {{"t":"06","v":0.33}}
ui::model set /rate/2 {{"t":"12","v":0.29}}
ui::model set /rate/3 {{"t":"18","v":0.41}}
