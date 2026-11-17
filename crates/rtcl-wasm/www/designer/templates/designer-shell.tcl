# 自举设计稿：用本项目描述当前 rtcl 设计器的壳层
# 组件函数模型：每个工具窗口/部件都是 proc，可复用、可多实例。
proc toolHeader {path title} {
  ui::text $path -text $title -variant caption -weight 1
}

proc topbar {path} {
  ui::row $path -height 44 -items center -gap 8
  ui::text $path.logo -text "r  rtcl 设计器" -variant h3
  ui::button $path.w1 -text 1
  ui::button $path.w2 -text 2
  ui::button $path.w3 -text 3
  ui::button $path.w4 -text 4
  ui::text $path.title -text 未命名 -variant h3 -weight 1
  ui::text $path.meta -text "10 条记录 · 16 组件 · 3 窗体" -variant caption
  ui::button $path.agent -text "● Agent"
  ui::button $path.zoom -text "80%"
  ui::button $path.color -text "■"
}

proc leftTool {path} {
  ui::column $path -width 300 -gap 6
  toolHeader $path.h "工具"
  ui::row $path.tabs -gap 4
  ui::button $path.tabs.t1 -text 结构
  ui::button $path.tabs.t2 -text 组件
  ui::button $path.tabs.t3 -text 脚本
  ui::kv $path.tree -path /tree -keys {surface row text button table} -weight 1
}

proc canvasDraft {path} {
  ui::column $path -weight 1 -gap 6
  toolHeader $path.h "画布 · 活体渲染"
  ui::card $path.stage -weight 1 -gap 8
  ui::row $path.stage.head -items center -gap 8
  ui::text $path.stage.head.title -text 集群概览 -variant h3 -weight 1
  ui::button $path.stage.head.refresh -text "⟳ 刷新"
  ui::row $path.stage.stats -gap 8
  ui::card $path.stage.stats.cpu
  ui::text $path.stage.stats.cpu.l -text CPU -variant caption
  ui::text $path.stage.stats.cpu.v -text 62% -variant h2
  ui::card $path.stage.stats.mem
  ui::text $path.stage.stats.mem.l -text MEM -variant caption
  ui::text $path.stage.stats.mem.v -text 48% -variant h2
  ui::table $path.stage.pods -path /pods -columns {name status age} -weight 1
}

proc inspectorDraft {path} {
  ui::column $path -width 190 -gap 6
  toolHeader $path.h1 "鸟瞰图"
  ui::card $path.map -height 90 -fill both
  toolHeader $path.h2 "属性监视器"
  ui::kv $path.props -path /insp -keys {kind text variant weight}
}

proc codeDraft {path} {
  ui::column $path -height 150 -gap 4
  toolHeader $path.h "代码 · 双向编辑"
  ui::log $path.log -path /events -weight 1
}

proc designerShell {} {
  ui::surface .d -title "rtcl 设计器（自举设计稿）" -width 1100
  topbar .d.top
  ui::row .d.body -weight 1 -items stretch -gap 8
  leftTool .d.body.left
  canvasDraft .d.body.center
  inspectorDraft .d.body.right
  codeDraft .d.bottom
}

designerShell

ui::model set /tree/surface "ƒ surface .d"
ui::model set /tree/row "  row .d.top"
ui::model set /tree/text "  text .d.top.logo"
ui::model set /tree/button "  button .d.top.agent"
ui::model set /tree/table "  table .d.body.center.stage.pods"
ui::model set /insp/kind Text
ui::model set /insp/text "集群概览"
ui::model set /insp/variant h3
ui::model set /insp/weight 1
ui::model set /pods/0 {{"name":"api-7f9","status":"Running","age":"3h"}}
ui::model set /pods/1 {{"name":"db-1x2","status":"Pending","age":"12m"}}
ui::model set /events/0 {{"level":"info","text":"10:00:01 载入自举设计稿 · 16 组件"}}
ui::model set /events/1 {{"level":"info","text":"10:00:02 代码 ↔ 设计双向同步就绪"}}
ui::model set /events/2 {{"level":"warn","text":"10:00:03 对齐 justify=between items=center"}}
