# 自举设计稿：rtcl 设计器壳层——工具窗口与 world canvas / topbar 分离
# 结构：topbar（全局条）+ world（桌面背景）+ 浮动工具窗口（各带 -z 堆叠）
# 每个工具/部件都是 proc（组件函数模型），surface 用 -x/-y/-w/-h/-z 定位。

proc topbar {path} {
  ui::row $path.c -items center -gap 8 -height 32
  ui::text $path.c.logo -text "r  rtcl 设计器" -variant h3
  ui::button $path.c.w1 -text 1 -command @ws1
  ui::button $path.c.w2 -text 2 -command @ws2
  ui::button $path.c.w3 -text 3 -command @ws3
  ui::button $path.c.w4 -text 4 -command @ws4
  ui::text $path.c.title -text 未命名 -variant h3 -weight 1
  ui::text $path.c.meta -text "10 条记录 · 16 组件 · 6 窗体" -variant caption
  ui::button $path.c.agent -text "● Agent" -command @agent
  ui::button $path.c.zoom -text "80%" -command @zoom
  ui::button $path.c.color -text "■" -command @color
}

# 交互占位：设计稿在 Tcl 侧可点击；导出包映射为 TS 命令键（去 @）
proc @ws1 {} {}
proc @ws2 {} {}
proc @ws3 {} {}
proc @ws4 {} {}
proc @agent {} {}
proc @zoom {} {}
proc @color {} {}

proc toolsBody {path} {
  ui::column $path.c -gap 4
  ui::row $path.c.tabs -gap 4
  ui::button $path.c.tabs.t1 -text 结构
  ui::button $path.c.tabs.t2 -text 组件
  ui::button $path.c.tabs.t3 -text 脚本
  ui::kv $path.c.tree -path /tree -keys {surface window row text table} -weight 1
}

proc inspBody {path} {
  ui::column $path.c -gap 4
  ui::kv $path.c.props -path /insp -keys {kind text variant weight}
}

proc codeBody {path} {
  ui::column $path.c -gap 4
  ui::log $path.c.log -path /events -weight 1
}

proc designerShell {} {
  # 全局条（fixed bar 窗口，不参与桌面 z）
  ui::surface .topbar -title "" -x 8 -y 8 -width 1584 -height 48 -z 100
  topbar .topbar
  # world canvas：桌面背景层（z 0）
  ui::surface .world -title "" -x 8 -y 64 -width 1584 -height 828 -z 0
  # 浮动工具窗口
  ui::surface .tools -title 工具 -x 8 -y 72 -width 320 -height 600 -z 5
  toolsBody .tools
  ui::surface .map -title 鸟瞰图 -x 1370 -y 72 -width 200 -height 170 -z 6
  ui::surface .insp -title 属性监视器 -x 1370 -y 250 -width 200 -height 520 -z 7
  inspBody .insp
  ui::surface .code -title 代码工具 -x 8 -y 700 -width 1584 -height 176 -z 8
  codeBody .code
}

designerShell

ui::model set /tree/window "  window .tools"
ui::model set /tree/surface "ƒ surface .world"
ui::model set /tree/row "  row .topbar.c"
ui::model set /tree/text "  text .topbar.c.logo"
ui::model set /tree/button "  button .topbar.c.agent"
ui::model set /insp/kind Text
ui::model set /insp/text "集群概览"
ui::model set /insp/variant h3
ui::model set /insp/weight 1
ui::model set /events/0 {{"level":"info","text":"10:00:01 自举设计稿：6 个分离 surface"}}
ui::model set /events/1 {{"level":"info","text":"10:00:02 工具窗口与 world/topbar 分离，z 序就绪"}}
ui::model set /events/2 {{"level":"warn","text":"10:00:03 排列最小化图标 → 工作区切换右侧"}}
