# UI 设计器（WYSIWYG ↔ Tcl）契约草案 v0

状态：草案（2026-11-16）。触发：用户立项——交互式 WYSIWYG 设计 UI、
产出对应 Tcl 脚本、agent 经 ui/tcl 消费（服务暴露另线）。前置：
UI-DSL.md（op/catalog/snapshot §2.6）、UI-LAYOUT.md（布局 v1 定稿）、
UI-GENUI-PACKS.md（catalog v2/events 契约）、UI-TK-COMPAT.md §3.1
（grid 轨道推断验证）。**本文件翻 ROADMAP §6"做检视器，不做设计器"
的案**（记录见 §1）。

## 1. 定位与决策记录（D4-D7，接 PACKS §2 的 D1-D3）

| # | 决策 | 内容 |
|---|---|---|
| D4 | 文档模型 = UI Design IR | **tcl → IR → 画布** 与 **画布/检视器 → IR → tcl** 双链路都要通；IR 必须处理 Tcl AST 的注释；解释器开最小接口（**天窗**）支撑——用户拍板原文见 §2/§3 |
| D5 | 事件接线 v1 = 可视化连线画布 | Qt signals/slots 式二部图（§6），非双击跳脚本 |
| D6 | 本轮范围 = 设计 + 存档 + 重放 | 服务暴露（HTTP/WS 端点 + safe interp 远程授权）走 L2 既有线，不与本轮耦合 |
| D7 | 视图分离 = 设计器视图投影分离 | 四视图投影同一份模型；脚本格式不分离（布局声明仍在创建命令上，UI-LAYOUT 设计决策 3） |

翻案记录（对 ROADMAP §6）：原三理由中——①"设计器=二进制工程文件，
与可重放脚本冲突"被 D4 消解（文档就是 .tcl，git 可 diff、source 即
重放）；②"用户面窄"被 agent 消费端拓宽；③开发成本靠 §7 分期消化，
检视器不废弃、降格为设计器组件（D-M2）。

## 2. UI Design IR（文档模型）

三层：**源文本（.tcl，磁盘事实源，git 可 diff）↔ IR（设计器文档
模型）↔ 运行时 surface（活体渲染）**。

节点类型：

- `WidgetNode`：kind（catalog kind）、path、options（求值后的值）、
  布局 attrs、**source span**、**attached comments**、children。
- `EventEdge`：widget + event → target（命名 proc | 内联脚本 span）。
- `ModelBinding`：`-path` 绑定引用（结构/数据分离纪律的 IR 投影）。
- `CodeRegion`：非 UI 命令与 proc 定义——opaque span，**原文保留**。
- `DynamicRegion`：循环/条件内生成的 UI——guard + 模板，v1 画布
  **只读标记**（静态 IR 不展开运行期形态）。

schema = catalog v2（UI-GENUI-PACKS §4）：kind/children/events 校验
即 IR 校验；已加载 packs 决定 IR 认识哪些命令（tk 方言 pack 的
`tk::button` 等同样入 IR）。

保真度不变式：

- **I1 无编辑 load→save 字节恒等**——specs/judge 语料直接当
  round-trip 语料（现有测试文化复用）。
- **I2 编辑只 splice 触碰节点**——注释与 CodeRegion 原文保留。
- **I3 IR ↔ op 流单调同步**——每次 IR 变更 = 追加 op（UI-DSL §2.6
  append-only 纪律；undo = delta 在折叠点回退）。

## 3. 天窗接口（解释器侧最小开口）

现状核查（2026-11-16）：`rtcl-parser` 保留命令级 byte span
（`ScriptUnit` + `span.slice(&source)`，lib.rs:44）；**注释在 parse
时丢弃**（parser 源无 Comment 跟踪）。最小开口三件：

1. **capture 钩子**（D-M1 已落地，rtcl-vm `interp/capture.rs`）：
   `capture_arm_next` 武装**下一次顶层 `eval`**——真实解释路径
   （编译 + VM）；单钩子点 = `dispatch_values` 入口（VM 与树走查
   共享的分派尾，cur_* 上下文由两条路径的分派前奏各自重装），
   根同源（`Rc::ptr_eq(cur_source)`）才记 `{line, line_abs,
   text_span, text, argv 求值值}`。**必须 eval 时抓**：静态 AST
   拿不到 `$var` 替换后的实参值。已知取舍：顶层 slot 快路径
   （`set`/`incr` 槽 op 不走分派尾）不产生记录——splice 恒等性
   不受影响（gap-slice 把未记录命令原文留在 gap）；UI 词表命令与
   proc 定义必录。已知分歧：树走查直呼（`eval_commands` 裸调）
   对多行 braced proc 实参有参数错位（探针定谳，VM 正常）——
   加载走 `eval()` 规避，分歧另账入深水区台账。武装判定 = 分派尾
   一次 Option 判空 + Rc 比较，热路零结构改动。
2. **注释扫描**：词法平凡（命令位 `#` 到行尾），parser 不改，
   外置扫描按 byte span 收集；吸附规则：与命令同缩进的紧邻前注释
   = 前注释（随节点移动），行尾注释 = 尾注释。
3. **capture 通道**：上报走事件通道（`post_event` 同路）；IR
   builder 在 Tcl 库层——catalog 知道哪些命令是 UI 命令（按已加载
   packs 白名单），解释器只交事实（span/cmd/argv），不做 UI 语义。

原则：天窗是解释器第三个受控开口（前例：`_ui` 唯一桥、hidden 命令
探测），不是通用 debug API。

## 4. IR → tcl：splice 打印器（I2 的实现）

**不做全 AST pretty-print**——那必然毁注释与手写格式。改为：

- 只对被编辑节点重新序列化（catalog 已有命令单行形状，词表命令
  天生一行）；未触碰 span 原文切片拼接。
- 注释按 span 附着随节点移动；CodeRegion/DynamicRegion 原文返回。
- 产物是普通 .tcl：`source` 即重放，= 服务单元（D6 范围内）。

## 5. 四视图与布局翻译（D7）

| 视图 | 内容 | 依赖 |
|---|---|---|
| 对象树 | 组件结构（path 树），EventEdge/ModelBinding 标记 | IR |
| 画布 | **活体 DOM** + overlay（选中柄/插入指示/嵌套高亮）；overlay 不进 op 协议（ROADMAP §6 边界） | 运行时 |
| 布局模式 | 只投影容器与轨道：weight/gap 可视化、divider 拖拽改 `-weight`（ROADMAP §6 已预留语义） | UI-LAYOUT v1 |
| 检视器 | catalog → form schema，`ui::form` 自举渲染 | catalog |

布局翻译（web 侧约束）：拖拽=**意图手势**，不落像素——兄弟间 drop
指示=插入序；容器内 drop=嵌套；divider 拖拽=weight 比例；对齐走
`-align` enum。**无 place/绝对像素**（UI-LAYOUT v1 边界）。grid 轨道
推断（visualtkinter 四件套：位置→轨道/跨度→span/保守 sticky/尺寸→
minsize+weight，UI-TK-COMPAT §3.1）待 `ui::grid` 落地进画布。

设计模式纪律：活体编辑（画布即运行时，无需设计态模拟渲染器——
对比 VB/Delphi/Qt Creator 的独立设计时渲染）+ **事件分发冻结**
（设计时不触发 `-command`，只走结构 op）+ 校验错误实时结构化回执。

## 6. 事件连线画布（D5）

- `EventEdge` 是 IR 一等公民：二部图——widget.event 列 × proc 列，
  拖线即建边。**命名 handler 优先**（`proc` 目标）；内联 `-command`
  脚本显示为 inline 节点（检视器代码框编辑，连线图不生成内联逻辑）。
- 语义源 = catalog v2 的 events 声明（PACKS §4）；`ui::on` 动作表
  同样投影为边。
- 连线动作生成：proc 定义骨架（shell 编辑器打开）+ `ui::on` 行。

## 7. 里程碑（D 线，与 packs M 线并行）

| # | 内容 | 验收 |
|---|---|---|
| D-M1 | 天窗三件（capture 钩子/注释扫描/IR builder）→ `::rtcl::design::load` | **I1：specs 语料 load→save 字节恒等全绿**（无编辑） |
| D-M2 | IR→运行时重投影 + 只读画布 + 检视器 | 既有脚本打开可选可改属性→configure op；copy-as-command |
| D-M3 | 编辑闭环：画布增删/重排/改属性 → IR+op+splice 保存；undo 折叠 | 注释保留用例（被编辑节点前后注释原位）；undo/redo |
| D-M4 | 布局模式：weight/gap 投影 + divider 拖拽 | 调整落 `-weight` 比例而非像素 |
| D-M5 | 事件连线画布 | 连线→EventEdge→proc 骨架 + `ui::on` 生成；内联脚本 inline 节点 |
| D-M6 | agent 同流：流式脚本→IR 增量重投影 | agent 改脚本画布跟随；人拖拽脚本跟随（双向同流） |

依赖：D-M2+ 需 M12（Lumino surface 排布）；D-M5 需 M14（catalog v2
events）；`ui::grid` 落地后 D-M4 扩轨道推断。

## 8. 不做清单

- place/绝对像素不进画布（UI-LAYOUT v1 边界）；不做独立 .ui 工程
  文件（文档就是 .tcl，翻案核心）。
- 不做全 AST pretty-print（splice 才保注释）。
- DynamicRegion（循环/条件生成 UI）v1 画布只读；连线画布不为内联
  脚本生成逻辑。
- 服务端点（HTTP/WS、safe interp 远程授权、agent 远程驱动）不在
  本轮——L2 既有线（ROADMAP §7）。

## 9. 风格基准：css-animation-studio（用户指定，2026-11-16）

参考实现：`/home/nzinfo/qwen/css-animation-studio`（复刻 yui540
"Studio/comimi" 可视化 CSS 关键帧编辑器；纯静态 vanilla JS，零框架
零构建，中文 UI）。它与本文契约的架构同构度是采纳理由：**单一数据
树 → 多视图投影**（ELEMENTS 树 → 图层树/画布/检视器/代码生成四投
影，"标记由元素树生成"= 本文 I3 投影原则的先例）。

### 9.1 采纳：视觉 token 与骨架

- **浅色暖灰调**（`--bg #f3f5f2` / `--panel #fbfdfa` / 边框
  `#e4e6e3` / 文本 `#292b28` / muted `#8b8e89` / `--radius 10px`），
  12px 基字号，中文 UI（PingFang/Noto Sans CJK）+ 等宽
  （SF Mono/Cascadia/JetBrains Mono）双字体族；变量全部走 CSS
  custom properties（与 ui::* 主题系统同构，可直接并轨）。
- **骨架**：顶栏 46px（logo | 工具组 | undo/redo | 缩放 | 导出）
  / 主区三栏 `308px 1fr 204px`（左：对象树|代码 双 tab；中：画布
  自适应缩放+滚动+抓手；右：检视器）/ 底部 190px。
- **底部面板改编**：studio 的动画时间轴替换为**布局模式 | 事件
  连线 双 tab**（D5/D-M4/D-M5 落位处）。

### 9.2 采纳：交互模式

- **双向选中联动**：画布点选 ↔ 树高亮滚动 ↔ 代码视图规则高亮
  反向定位（点击代码行反向选中元素）——对象树/代码 tab 直接照搬。
- 选中框带名称标签 + 尺寸徽标 + 8 手柄；双击进入子元素、Esc 返回
  父级（层级导航语义适配为 path 导航）。
- undo/redo：整树快照（50 步）→ 本文 I3 delta 折叠实现，交互键位
  （Ctrl+Z / Ctrl+Shift+Z）照搬。
- 右键菜单（重命名/复制/锁定/层级调整/删除）、`Ctrl+D` 复制、
  Delete 删除、工具快捷键。
- 调试 URL 参数（`?t=` `&sel=` `&tab=`）→ `?sel=.s.b&tab=wire`
  同款设计（headless 测试友好的既有先例）。

### 9.3 不采纳（域差异）

- 时间轴/关键帧/播放时钟（动画域特有）；钢笔/矩形/文字绘制工具
  （canvas 域）；自动关键帧。
- 画布自由拖拽落像素——studio 可直接拖动对象，本文 §5 约束为
  意图手势（插入序/嵌套/weight），布局语义不妥协。
- 导出独立 HTML（studio 的导出=自包含文件；本文导出=splice 回
  .tcl，见 §4——文件格式立场不同）。

### 9.4 工程形态

studio 的分区（`js/{core,stage,tree,inspector}.js` + `data.js`
数据/代码生成器分离 + `studio.css`）映射为设计器
`js/{ir,stage,tree,inspector,wire,layout}.js`：ir.js = IR 模型 +
splice 打印器（§4），其余四件对应视图；保持零框架零构建纯静态。

## 10. 使用指南（D-M1..M5 已落地版，2026-11-17）

启动（crate 根）：

```bash
bash crates/rtcl-wasm/build.sh      # 构建 wasm（-Oz，~2.1MB）
cd crates/rtcl-wasm && python3 -m http.server 8766
# 打开 http://127.0.0.1:8766/www/designer.html
```

界面（studio 骨架）：顶栏（设计模式开关/undo/redo/catalog/模板/导出/载入）·
左栏四 tab（结构|代码|组件|脚本）· 中央活体画布 · 右栏检视器 · 底部
布局模式|事件连线。

编辑操作：

- **打开/载入**：脚本 tab 编辑源码 → 顶栏「载入」重投影；或「模板」
  菜单载入四应用配方（Sentry/ELK/Splunk/Jupyter-like）。
- **新增组件**：组件 tab 点 kind → 画布上点目标容器（Esc 取消）。
  路径自动编号（button1/button2…）。
- **改属性**：画布/结构树选中 → 右栏 catalog schema 表单直接改（画布
  即时生效，导出文本对应行重写、其余行原文保留）。-command/-path/
  -schema/-rowactions 走 delete+create 重放（事件重挂）。
- **删除/重排**：检视器「删除」（或 Delete 键）；「↑/↓ 上移下移」
  （叶子组件；容器重排待子树重建）。
- **布局模式**：选中容器 → 子项 weight 滑杆（剩余空间争抢比例）+
  gap/pad 输入。
- **事件连线**：选中组件 → 选事件名 + 填 handler（proc 名或脚本）→
  「+ 添加边」→ 生成 `ui::on` 行（Tcl 侧同时注册）。-command 内联边
  自动显示。
- **设计模式**（顶栏箭头，默认开）：画布点击只选中，不触发组件事件；
  关掉即真实预览（button 的 -command 会执行）。
- **保存**：顶栏「导出」= splice 回 .tcl（下载 + 剪贴板）。无编辑时
  与源字节恒等（I1）；注释/空白/未触碰行原样保留（I2）。
- **undo/redo**：Ctrl+Z / Ctrl+Shift+Z（快照栈 ≤50，全量重投影）。
- **调试**：`?sel=.s.head.refresh` 初始选中；`window.ir` / `window.stage`
  控制台可探查。

已知边界（诚实清单）：容器重排与拖拽排序待子树重建；DynamicRegion
（循环生成 UI）只读；markdown -text 待 Streamdown 三件套（P0）；
浅色主题化组件待定（画布按运行时暗色主题诚实呈现）；多 surface
停靠（Lumino）在 M12。
