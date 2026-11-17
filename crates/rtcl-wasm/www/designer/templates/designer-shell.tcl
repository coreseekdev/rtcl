# 自举 demo：用本项目描述本项目——rtcl 设计器壳层自身
# （R6 第一级：壳层尺寸已 config 化；本 sketch 演示"项目本身可用本项目设计"）
proc panelHeader {path title} {
  ui::text $path -text $title -variant caption
}

proc designerShell {} {
  ui::surface .shell -title "rtcl 设计器（自举 sketch）" -width 780
  ui::row .shell.top -items center -height 34
  ui::text .shell.top.logo -text "r  rtcl 设计器" -variant h3
  ui::text .shell.top.meta -text "未命名 · 12 条记录 · 1 窗体" -variant caption -weight 1
  ui::button .shell.top.run -text 载入
  ui::row .shell.main -height 360 -items stretch
  ui::column .shell.main.left -width 220
  panelHeader .shell.main.left.h "结构 | 代码 | 组件 | 脚本"
  ui::kv .shell.main.left.tree -path /tree -keys {surface row text button table} -weight 1
  ui::column .shell.main.center -weight 1
  panelHeader .shell.main.center.h "画布（活体渲染）"
  ui::card .shell.main.center.stage -weight 1
  ui::text .shell.main.center.stage.hint -text "surface · 运维看板 · 选中 .s.body" -variant caption
  ui::column .shell.main.right -width 170
  panelHeader .shell.main.right.h "检视器"
  ui::kv .shell.main.right.props -path /insp -keys {kind text variant weight}
  ui::row .shell.bottom -height 130
  panelHeader .shell.bottom.tabs "布局模式 | 事件连线"
  ui::log .shell.bottom.events -path /events -weight 1
}

designerShell

ui::model set /tree/surface "ƒ surface .s"
ui::model set /tree/row "  row .s.body"
ui::model set /tree/text "    text .s.head.title"
ui::model set /tree/button "    button .s.head.refresh"
ui::model set /tree/table "    table .s.body.pods"
ui::model set /insp/kind Text
ui::model set /insp/text "集群概览"
ui::model set /insp/variant h3
ui::model set /insp/weight 1
ui::model set /events/0 {{"level":"info","text":"10:00:01 load 12 条记录 · 7 组件"}}
ui::model set /events/1 {{"level":"info","text":"10:00:02 选中 .s.body · Row"}}
ui::model set /events/2 {{"level":"warn","text":"10:00:03 对齐 justify=between items=center"}}
