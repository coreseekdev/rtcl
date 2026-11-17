# ELK-like：查询 → 时间直方图 + 日志流（ROADMAP L3 配方）
ui::surface .s -title "Logs — query"
ui::row .s.bar
ui::field .s.bar.q -label "查询（如 level:error）" -path /q -weight 1
ui::button .s.bar.run -text 运行 -variant primary
ui::chart .s.hist -vegalite {{"data":{"name":"/hist"},"mark":"bar","encoding":{"x":{"field":"t"},"y":{"field":"v","type":"quantitative"}}}}
ui::log .s.stream -path /stream -weight 1
ui::model set /hist/0 {{"t":"10:00","v":12}}
ui::model set /hist/1 {{"t":"10:05","v":34}}
ui::model set /hist/2 {{"t":"10:10","v":21}}
ui::model set /hist/3 {{"t":"10:15","v":48}}
ui::model set /hist/4 {{"t":"10:20","v":17}}
ui::model set /stream/0 {{"level":"info","text":"10:00:01 GET /api/health 200 3ms"}}
ui::model set /stream/1 {{"level":"warn","text":"10:00:02 slow query 812ms (orders)"}}
ui::model set /stream/2 {{"level":"error","text":"10:00:03 upstream 502 /api/checkout"}}
ui::model set /stream/3 {{"level":"info","text":"10:00:04 GET /api/items 200 11ms"}}
