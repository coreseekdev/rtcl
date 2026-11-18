# 自举：设计模式分件设计（命令通道构建）

ui::surface .s6 -title "" -width 1584 -height 828 -x 8 -y 56 -z 0
ui::surface .s7 -title "工具" -width 320 -height 600 -x 8 -y 64 -z 5
ui::surface .s8 -title "鸟瞰图" -width 200 -height 220 -x 1370 -y 64 -z 6
ui::surface .s9 -title "属性监视器" -width 200 -height 400 -x 1370 -y 292 -z 7
ui::surface .s10 -title "代码工具" -width 1584 -height 176 -x 8 -y 692 -z 8
ui::column .s7.column1
ui::row .s7.column1.row1 -gap 6
ui::button .s7.column1.row1.button1 -text "结构"
ui::button .s7.column1.row1.button2 -text "组件"
ui::button .s7.column1.row1.button3 -text "脚本"
ui::tree .s7.column1.tree1 -path /tree
ui::text .s7.column1.text1 -text "命令表（行动作 → 命令注册表）" -variant caption
ui::table .s7.column1.table1 -path /commands -columns "name group" -rowactions "run {applyCommand}"
ui::column .s8.column1
ui::kv .s8.column1.kv1 -path /map -keys "frames zoom workspace"
ui::trace .s8.column1.trace1 -path /map/trace
ui::column .s9.column1
ui::kv .s9.column1.kv1 -path /insp -keys "kind text variant weight"
ui::divider .s9.column1.divider1
ui::form .s9.column1.form1 -path /inspEdit -schema "{\"type\":\"object\",\"properties\":{\"kind\":{\"type\":\"string\",\"title\":\"类型\"},\"text\":{\"type\":\"string\",\"title\":\"文本\"},\"variant\":{\"type\":\"string\",\"title\":\"样式\"}},\"required\":\[\"kind\",\"text\"]}" -command "@applyInsp"
ui::confirm .s9.column1.confirm1 -danger true -preview "{\"what\":\"删除 .s.body.pods\",\"rows\":2}" -command "@delete"
ui::column .s10.column1
ui::row .s10.column1.row1 -gap 6
ui::button .s10.column1.row1.button1 -text "代码"
ui::button .s10.column1.row1.button2 -text "布局模式"
ui::button .s10.column1.row1.button3 -text "事件连线"
ui::field .s10.column1.row1.field1 -label "过滤" -path /filter
ui::checkbox .s10.column1.row1.checkbox1 -label "自动应用" -path /auto
ui::button .s10.column1.row1.button4 -text "应用" -command "@applyCode"
ui::log .s10.column1.log1 -path /events
ui::on .s7.column1.table1 rowclick selectCommand

# ── 模型数据（组件订阅同一份路径）──
ui::model set /tree/shell/frames 6
ui::model set /tree/shell/widgets 50
ui::model set /tree/surfaces/topbar ".s11 (z=100)"
ui::model set /tree/surfaces/world ".s6 (z=0)"
ui::model set /tree/surfaces/tools ".s7 (z=5)"
ui::model set /tree/surfaces/map ".s8 (z=6)"
ui::model set /tree/surfaces/insp ".s9 (z=7)"
ui::model set /tree/surfaces/code ".s10 (z=8)"
ui::model set /commands/0 {{"name":"surface.create","group":"surface"}}
ui::model set /commands/1 {{"name":"widget.setProp","group":"widget"}}
ui::model set /commands/2 {{"name":"project.load","group":"project"}}
ui::model set /commands/3 {{"name":"history.undo","group":"history"}}
ui::model set /rate/0 {{"t":"00","v":6}}
ui::model set /rate/1 {{"t":"06","v":11}}
ui::model set /rate/2 {{"t":"12","v":9}}
ui::model set /rate/3 {{"t":"18","v":14}}
ui::model set /map/frames 6
ui::model set /map/zoom "100%"
ui::model set /map/workspace "工作区 1"
ui::model set /map/trace/0 {{"name":"design_load","start_ms":0,"dur_ms":42,"children":[{"name":"parse","start_ms":2,"dur_ms":8},{"name":"capture","start_ms":12,"dur_ms":18}]}}
ui::model set /insp/kind Text
ui::model set /insp/text "自举设计稿"
ui::model set /insp/variant h3
ui::model set /insp/weight 1
ui::model set /inspEdit/kind Text
ui::model set /inspEdit/text "自举设计稿"
ui::model set /inspEdit/variant h3
ui::model set /events/0 {{"level":"info","text":"10:00:01 分件：topbar 五段各自成 surface"}}
ui::model set /events/1 {{"level":"info","text":"10:00:02 工具/鸟瞰/监视器/代码窗口就绪"}}
ui::model set /events/2 {{"level":"info","text":"10:00:03 工作区 1-4 分件设计后组合"}}
ui::model set /events/3 {{"level":"info","text":"10:00:04 全部组件经命令通道创建"}}


# ── 交互命令（设计器侧可点击；导出包映射为 TS 命令键 @name → name）──
proc @ws1 {} { ui::model set /map/workspace "工作区 1" }
proc @ws2 {} { ui::model set /map/workspace "工作区 2" }
proc @ws3 {} { ui::model set /map/workspace "工作区 3" }
proc @ws4 {} { ui::model set /map/workspace "工作区 4" }
proc @agent {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 Agent 面板已打开"}} }
proc @color {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 画布背景色已打开"}} }
proc @applyCode {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 代码已应用（重投影）"}} }
proc @applyInsp {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 属性已应用"}} }
proc @delete {} { ui::model set /events/5 {{"level":"warn","text":"10:00:05 已删除 .s.body.pods（2 行）"}} }
proc applyCommand {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 命令已执行"}} }
proc selectCommand {} { ui::model set /events/5 {{"level":"info","text":"10:00:05 已选中命令"}} }
# undo/redo：设计器侧占位（点击不报错）；导出包由 data.ts 内置历史栈实现
proc @undo {} {}
proc @redo {} {}

ui::surface .s11 -title "" -width 1584 -height 32 -x 8 -y 8 -z 100
ui::row .s11.row1 -gap 8 -height 32 -items center
ui::text .s11.row1.text1 -text "r rtcl 设计器" -variant h3
ui::button .s11.row1.button1 -text "↶" -command "@undo"
ui::button .s11.row1.button2 -text "↷" -command "@redo"
ui::button .s11.row1.button3 -text "▣"
ui::button .s11.row1.button4 -text +
ui::button .s11.row1.button5 -text 1 -command "@ws1"
ui::button .s11.row1.button6 -text 2 -command "@ws2"
ui::button .s11.row1.button7 -text 3 -command "@ws3"
ui::button .s11.row1.button8 -text 4 -command "@ws4"
ui::text .s11.row1.text2 -text "自举设计稿" -variant h3 -weight 1
ui::text .s11.row1.text3 -text "97 条记录 · 50 组件 · 6 窗体" -variant caption -path /meta/text
ui::button .s11.row1.button9 -text "● Agent" -command "@agent"
ui::button .s11.row1.button10 -text "−" -command "@zoomout"
ui::text .s11.row1.text4 -text 100% -variant caption -path /zoom
ui::button .s11.row1.button11 -text + -command "@zoomin"
ui::button .s11.row1.button12 -text "适配" -command "@fit"
ui::button .s11.row1.button13 -text "■" -command "@color"
ui::button .s11.row1.button14 -text "☰"

# ── 活绑定数据与缩放命令 ──
ui::model set /meta/text "97 条记录 · 50 组件 · 6 窗体"
ui::model set /zoom "100%"
proc @zoomout {} {}
proc @zoomin {} {}
proc @fit {} {}
