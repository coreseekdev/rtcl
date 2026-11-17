# Splunk-like：搜索 → 统计表 + Top 图（ROADMAP L3 配方）
ui::surface .s -title "Search — stats"
ui::row .s.bar
ui::field .s.bar.q -label 搜索 -path /q -weight 1
ui::button .s.bar.go -text 搜索 -variant primary
ui::table .s.stats -path /stats -columns {service count p95_ms} -weight 1
ui::chart .s.top -vegalite {{"data":{"name":"/top"},"mark":"bar","encoding":{"x":{"field":"service"},"y":{"field":"count","type":"quantitative"}}}}
ui::model set /stats/0 {{"service":"checkout","count":4821,"p95_ms":820}}
ui::model set /stats/1 {{"service":"catalog","count":12033,"p95_ms":120}}
ui::model set /stats/2 {{"service":"auth","count":9910,"p95_ms":45}}
ui::model set /top/0 {{"service":"catalog","count":12033}}
ui::model set /top/1 {{"service":"auth","count":9910}}
ui::model set /top/2 {{"service":"checkout","count":4821}}
