# Sentry-like：问题列表 → 详情钻取（ROADMAP L3 配方）
ui::surface .s -title "Issues — prod"
ui::row .s.filters
ui::field .s.filters.q -label 搜索 -path /filter/q -weight 1
ui::button .s.filters.apply -text 应用 -variant primary
ui::table .s.issues -path /issues -columns {title events users last_seen} -weight 1 -rowactions {open ignore}
ui::row .s.detail
ui::card .s.detail.card -weight 1
ui::text .s.detail.card.h -text 事件详情 -variant h3
ui::kv .s.detail.card.kv -path /issue -keys {title culprit events users first_seen}
ui::trace .s.detail.card.tr -path /span -weight 1
ui::model set /issues/0 {{"title":"TypeError: x is undefined","events":1284,"users":312,"last_seen":"2m"}}
ui::model set /issues/1 {{"title":"ConnectionError: upstream timeout","events":866,"users":201,"last_seen":"14m"}}
ui::model set /issues/2 {{"title":"KeyError: 'user_id'","events":432,"users":77,"last_seen":"1h"}}
ui::model set /issue/title "TypeError: x is undefined"
ui::model set /issue/culprit "app/handlers/report.py in render"
ui::model set /issue/events 1284
ui::model set /issue/users 312
ui::model set /issue/first_seen "3d"
ui::model set /span {{"name":"http.request","start_ms":0,"dur_ms":240,"children":[{"name":"db.query","start_ms":10,"dur_ms":120,"children":[]},{"name":"cache.get","start_ms":140,"dur_ms":30,"children":[]}]}}
