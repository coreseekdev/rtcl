# 设计器工程化：React + shadcn + CQRS（R 线契约草案 v0）

状态：草案（2026-11-17）。分支 `ui/designer-react`（自 `ui/designer` @7fb0f6e）。
前置：docs/UI-DESIGNER.md（IR/四视图契约）、docs/UI-DSL.md（op 协议）、
docs/UI-GENUI-PACKS.md（catalog/pack 词表）。目标：把 vanilla JS 设计器
工程化为可维护、可扩展、可导出的应用，UI 观感**保持不变**（studio 风格）。

## 1. 选型裁决

| 决策 | 选择 | 理由 |
|---|---|---|
| UI 技术 | **React 18 + TypeScript + Vite + Tailwind + shadcn 风格组件（vendored 源码）** | 目标"导出为普通 react shadcn 项目"要求组件 1:1 映射；shadcn 是 copy-paste 源码，可完全主题化到 studio 观感 |
| 否决 | Jupyter Lumino | vanilla TS 壳层/停靠工具包，无组件化收益，且把导出目标推远；Lumino 的 DataGrid/停靠留给远期"科研壳层" |
| 命令核 | **纯 TS core（写侧）**：命令注册表 + Model + 校验 + undo，零 DOM/React 依赖，vitest 单测 | 行表/UTF-8/splice 是已验证的 JS 资产，不重写进 Tcl |
| AI 面 | **同一命令词表的 rtcl Tcl 扩展包** `designer::*`（wasm 内执行，经宿主桥调 JS core） | 满足"自定义 cmd 作为 rtcl 扩展包"；Agent 仍以 Tcl 为工作语言（既有 Gen UI 叙事） |
| 画布 | 复用现有 `ui-runtime.js`（op 渲染器）+ 选中覆盖层 | 零重写，op 协议不变 |
| 样式 | studio token → shadcn CSS 变量映射（见 §5） | 观感不变；组件化后统一从 `theme.css` 取值 |

## 2. CQRS 架构

```
┌────────────────────────────────────────────────────────────┐
│ UI（React + shadcn）——只做两件事：render(state) + dispatch(cmd)│
│  Shell: Topbar / LeftPanel(树|代码|组件|脚本) / Canvas /      │
│         RightPanel(检视器) / BottomPanel(布局|连线)          │
├────────────────────────────────────────────────────────────┤
│ Command Core（写侧，纯 TS，src/core/）                       │
│  命令注册表（分组 + 参数 schema + 描述 + 事件）              │
│  dispatch(cmd, args) → 校验 → Model 变更 → change 事件      │
│  命令组：surface.* widget.* layout.* wire.* project.*       │
│         selection.* history.*                              │
├────────────────────────────────────────────────────────────┤
│ Model（唯一事实源，src/core/model.ts）                       │
│  行表 lines[] + 记录（span/argv/分类）+ widget 树 +          │
│  selection + undo/redo 栈 + catalog 快照                    │
│  每次变更 → RuntimeBridge 投影（op 批次 → ui-runtime 活画布）│
├────────────────────────────────────────────────────────────┤
│ 桥接层（src/core/bridge.ts）                                 │
│  wasm rtcl：design_load（tcl→IR）/ exec / catalog_json      │
│  Tcl 扩展包 designer::* → __designer_cmd(JSON) → JS dispatch│
│  Agent 面：window.designer.invoke + 命令目录（JSON Schema + │
│  prompt 片段）                                              │
└────────────────────────────────────────────────────────────┘
```

纪律（沿用 UI-DESIGNER 契约）：

- **UI 不可变 Model 直写**：一切变更走 dispatch；React 仅订阅。
- **命令原子性**：一条命令 = 校验 + Model 变更 + op 投影 + 事件，
  失败不落地（保持 I1/I2 行表不变量）。
- **命令目录 = IR 词表**：catalog 元数据（分组/schema/描述）即
  Agent 词表与导出器的输入（"扩展包被视为 IR"的落点）。

## 3. 命令词表 v0（分组）

```
surface.create  {title}                    新窗体（.sN 自动编号）
surface.rename  {path, title}
widget.create   {parent, kind, props?}     调色板插入
widget.setProp  {path, opt, value}         检视器/布局编辑
widget.delete   {path}
widget.move     {path, dir}                兄弟序上移/下移（子树块）
widget.reparent {path, parent, before?}    树 DnD（路径整树重命名）
wire.add        {path, event, handler}     事件边（ui::on 行 + Tcl 注册）
selection.set   {path|null}
history.undo / history.redo
project.load    {script}                   capture→IR 重投影
project.serialize → string                 导出 .tcl（行表 join）
project.export  {target: "react-shadcn"}   R5：生成独立 React 项目
```

每个命令：`{name, group, description, args(JSON Schema), apply(model,args),
events: ["model.changed"]}`；`designer.catalog` 导出全量目录。

## 4. 目录结构（apps/designer-react/）

```
package.json vite.config.ts tsconfig.json index.html
scripts/sync-wasm.sh          # crates/rtcl-wasm/pkg → public/pkg
src/main.tsx  src/app/App.tsx
src/app/shell/{Topbar,LeftPanel,CenterStage,RightPanel,BottomPanel}.tsx
src/ui/                       # shadcn 风格原语（vendored：button/input/
                              # textarea/select/checkbox/slider/tabs/card/
                              # table/separator/dropdown-menu/tooltip）
src/theme/theme.css           # studio token → shadcn 变量
src/core/{model,commands,catalog,bridge,undo,types}.ts
src/core/__tests__/           # vitest：命令/不变量/undo/DnD
src/views/{tree,canvas,code,inspector,palette,layout,wire}/*.tsx
src/store/designer-store.ts   # useSyncExternalStore
public/pkg/                   # wasm（脚本生成，gitignore）
```

## 5. 视觉基线映射（studio → shadcn 变量）

| studio token | shadcn 变量 | 值 |
|---|---|---|
| --bg | --background | #f3f5f2 |
| --panel | --card / --popover | #fbfdfa |
| --border / --border-d | --border / --input | #e4e6e3 / #d8dad7 |
| --text | --foreground | #292b28 |
| --muted | --muted-foreground | #8b8e89 |
| --dark（主按钮/选中行） | --primary | #292b28 |
| --radius 10px | --radius | 10px |
| 12px 基字号 / 双字体族 | 同 theme.css | 不变 |

硬约束：四栏骨架尺寸（46px 顶栏 / 308px+1fr+204px / 190px 底栏）、
seg-tabs/树行/代码行/检视器表单的观感与旧版一致（截图对照验收）。

## 6. 批次（R 线）

| # | 内容 | 验收 |
|---|---|---|
| R1 | 脚手架：Vite+React+TS+Tailwind+shadcn 原语 + studio 主题 + 四栏壳 + wasm 加载 + 静态演示 | `npm run build` 通过；截图与旧版观感一致；wasm 载入 demo 出 IR |
| R2 | Command Core + Model（ir.js 行表模型移植）+ 命令注册表 + undo + vitest | 单测覆盖：插入/改属性/删除/重排/reparent/undo/I1 恒等（移植旧验收） |
| R3 | 七视图接线（树 DnD/画布覆盖层/检视器表单/代码/调色板/布局/连线） | 与旧版功能对等（旧八条验收在 React 版重跑） |
| R4 | 命令目录 + AI 暴露（window.designer + designer.tcl 扩展包 + prompt 片段）+ Agent demo | Agent 经 Tcl 建出一个卡片面板；目录 JSON Schema 合法 |
| R5 | 导出 react-shadcn 项目（组件映射表 + codegen + 脚手架） | 生成项目 `npm i && vite build` 通过；页面与设计稿一致 |
| R6 | 自举（进阶）：壳层布局 config 化，用项目自身渲染壳层骨架 | demo：壳层来自 IR 配置文件 |

## 7. 风险与对策

- **npm 依赖体积/耗时**：仅必要依赖（react/react-dom/vite/ts/tailwind/
  clsx/tailwind-merge/lucide-react/vitest），后台安装 + 超时轮询（≤10min 硬规矩）。
- **wasm 与 Vite 集成**：pkg 经 sync 脚本进 public，`import('/pkg/...')`
  动态加载；避免 vite 处理 wasm-bindgen 的 URL 语义。
- **shadcn 观感漂移**：主题变量强制对齐 studio；截图逐区对照（R1 验收）。
- **旧版回退**：`www/designer.html` 原样保留，React 版在 apps/ 独立构建，
  对等后切流；旧验收脚本可复用。
- **导出保真**：v1 映射 UI 结构 + 静态数据；交互（-command 等）以
  TODO 注释标出，后续按 catalog events 生成 handler 骨架。

## 8. R6 自举设计（第一级已落地 2026-11-17 @2cd959d）

目标：项目本身可以用本项目设计。分三级递进：

1. **壳层 config 化**（第一步，成本低）：四栏骨架从硬编码 JSX 改为
   `shell.config.ts` 声明——`{ topbar, panels: [{id:'left', width:308,
   tabs:[tree|code|palette|script]}, {id:'center'}, {id:'right',
   width:204}], bottom: {height:190, tabs:[layout|wire]} }`。App 渲染
   器读 config；改 config 即改壳层。
2. **壳层即 IR**：config 用与 ui::surface/row/column 同构的 Tcl 子集
   表达（`ui::row .shell ... -width 308`），经现有 project.load 通道
   载入——设计器"打开"自己的壳层项目即可编辑面板布局/宽度/标签。
3. **完全自举**：designer 的每个视图（树/画布/检视器…）本身是
   ui::* 组件组合的 surface，用自身渲染；项目文件 = 壳层 IR + 业务
   IR 两段。

验收（第一级 ✅）：shell.config.ts 驱动壳层尺寸/tab 集（CSS 变量注入，
改值即时生效）；自举 demo 模板 designer-shell.tcl 用项目自身词汇描述
设计器壳层（组件函数 + surface/row/column/kv/log 组合，19 个 ƒ 实例
渲染）。第二级（config 换成 Tcl 子集经 project.load 载入）待启动。

## 9. 组件函数模型（surface/widget 即函数，2026-11-17 落地）

用户定调："surface 是某种 widget（类似 windows/按钮的 hwnd），因此构造
自定义 widget 时：每个 surface 应建模为一个函数；组件侧允许复用
widget。" 落地形态：

- **surface 即函数**：`proc dashboard {} { ui::surface .s ... }` +
  `dashboard` 调用；同一窗体模板可多实例化（不同 path 参数）。
- **widget 复用**：`proc metricCard {path title value} { ui::card $path ... }`
  组件函数，多个 surface/位置复用。
- **设计器理解函数展开**：capture 扩展为双源——根脚本命令
  （root=1，进行表，可编辑）与函数体展开的 `ui::*` 命令（root=0，
  进树为**实例** `origin=function`，只读；编辑走函数定义）。
  树中实例带 ƒ 徽标；检视器标注"函数生成（定义体行 N）"。
- **提取为组件**（`component.extract {path, name}`）：选中子树 →
  自动生成 `proc NAME {path} {...}`（argv[1] 前缀参数化为 `$path`）
  插到调用行之前 + 原位替换为调用行；surface 同样适用。Agent 词表
  含此命令（window.designer.catalog）。
- **捕获契约新增**：非根 `ui::*` 记录（函数展开）；热路径直调臂
  （vm_exec dispatch_call/call_proc）补记录点（第二次调用不丢展开）；
  span 切片对滞后上下文做越界 + UTF-8 字符边界双重防御（wasm
  unreachable 实锤）。
- 边界：函数体内 `ui::model set` 不进 IR（导出 data 暂不含）；
  实例不支持重排/reparent（随定义）；混合提取（子树含实例）拒绝。
- **代码侧 surface↔proc 关联**（本轮补）：IR 解析为每个展开实例推导
  `defProc / defLine / callLine`——定义行 = proc 记录 lineStart + 体内
  匹配行偏移；调用行优先取根记录，proc 体内调用（如 `metricCard
  .s.cpu …`）不产生根记录，按源行「proc 名 + 实例根路径」定位。
  代码视图：proc 头 `ƒ×N` 徽标（N=实例根数）、调用行 `→定义行` 徽标
  （tooltip 含完整信息）、proc 体左描边分组；选中 ƒ 实例高亮其定义行
  区间，点定义行反向选中实例（同行多实例点击轮换）；检视器显示
  「proc · 定义行 · 调用行」。

## 10. 会话存档与多窗体画布（2026-11-17 补）

默认刷新"看不到 proc / 新窗体像没建出来"的两个根因与修复：

- **默认演示改为组件函数式**：`DEMO_SCRIPT` = `proc statCard`（×2
  实例）+ `proc dashboard` + `dashboard` 调用，boot 后代码视图直接
  可见 `ƒ×N` / `→定义行` 徽标，不再需要手工载入函数脚本。
- **本地存档**：每次成功命令变更后把 `model.serialize()` 写入
  `localStorage['rtcl.designer.script.v1']`；boot 优先恢复存档，损坏
  时回退演示脚本。统一菜单新增「重置为演示（清空本地存档并整页重载，
  获得全新 wasm 解释器）」与「重新加载页面（恢复解释器）」——后者用于
  wasm 已 panic/重入（recursive use of an object）后的恢复。
  刷新不再丢设计。
- **多窗体画布布局**：单窗体占满画板；多窗体各自固定画板宽（显式
  `-width` 优先，否则 480px），换行排列、画板滚动，不再把主窗体
  挤到 320px；选中项（尤其新建 surface）完全在可视区外时自动滚入
  视野。画板滚动监听补到 `.stage-art-board`（原先监听外层 viewport
  导致选中框不随滚动更新）。
- **代码视图移至底栏**（用户裁决"放下方"）：左侧只留 结构/组件/脚本；
  底栏 tab = 代码/布局模式/事件连线，默认代码；底栏高 190→220px。
  代码与画布同时可见（不互斥），且底栏横向空间足够看长行。


## 11. bundle.json + 无限画布 World（2026-11-17 落地）

用户裁决：**bundle.json 单文件项目存档**（脚本 + 画板 + 布局）；World
网格 **8px 默认**、4px 精调；chrome 网格 32px（16px 微调）；面板
**仅平铺**；Topbar **固定 48px**（Agent 状态/入口，不缩放）。World
渲染参考 gpucanvas 架构（世界/屏幕坐标、LOD），当前用 DOM transform
实现（gpucanvas 的 GPU 路径需 Chrome 157+ HTML-in-Canvas，当前环境
Chrome 152 无 `drawElement`，故不引入依赖，保留渲染器替换位）。

**bundle.json 结构**（`core/world.ts`）：

```json
{ "version": 1,
  "meta": { "name": "未命名", "updatedAt": "…" },
  "script": "proc …\n",
  "world": { "grid": 8, "camera": { "x": 40, "y": 40, "zoom": 1 },
             "surfaces": { ".s": { "x": 0, "y": 0, "w": 480, "h": 480, "z": 0 } } },
  "chrome": { "left": { "width": 308, "collapsed": false, "activeTab": "tree" },
              "right": { "width": 204, "collapsed": false },
              "bottom": { "height": 220, "collapsed": false, "activeTab": "code" } } }
```

- 脚本描述"界面长什么样"，bundle 描述"画板怎么摆"；函数实例位置
  按实例 path 存，不写进 Tcl（I1 零风险）。
- localStorage 键 `rtcl.designer.bundle.v1`；旧裸脚本键
  `rtcl.designer.script.v1` 一次性迁移；只在 beforeunload + 命令变更
  后落盘（后台标签页不再用旧状态覆盖）。
- 模板菜单：导出 / 导入 `bundle.json`；`window.designer.bundle()` /
  `loadBundle(raw)` 供 Agent 读写。

**World 交互**（`views/canvas/CanvasView.tsx`）：

- 相机：滚轮平移、Ctrl/⌘+滚轮以指针为锚缩放（0.1–4）、空格/中键/
  空画布拖拽平移（点击清选）、**方向键/WASD 键盘平移**（Shift ×4）、
  缩放/适配/1:1 在 **Topbar 缩放条**（−/%/+/适配/1:1/排列图标）；
  画布左上不再显示「活体渲染」标签；鸟瞰图在右栏 tool 内，画布
  不再有浮动 minimap。
- 画框：标题条拖动移动；选中 surface 八向手柄缩放；x/y/w/h 全部
  `normalizeFrame` 吸附 8px、最小 64；z 序拖动置顶；`-width/-height`
  （px）优先于画框尺寸。
- 网格背景按缩放 LOD：zoom≥0.8 画 8px 点阵，主网格 64px；低缩放
  只画主网格，避免噪点。
- 选中/新建 surface 自动居中（根 surface 任一边出界即居中；子组件
  完全出界才居中）；覆盖层用屏幕 rect 差值绘制，缩放/平移自动跟随。
- 普通组件：选中后八向手柄 → 写 `-width/-height`（行表编辑、可撤销）；
  画布内拖拽 → 容器移入 / 目标前插入（reparent/reorder）；函数实例
  只读（手柄不出现，编辑走函数定义）。组件尺寸吸附 8px、最小 16px。
- Chrome 默认尺寸对齐 32 网格：左 320 / 右 192 / 底 224；旧 bundle
  保留用户已存尺寸。

**Chrome 布局**（`app/shell/*`）：World 画布**铺满全屏**（`.center`
inset 0），Topbar 与所有 tool 都是**浮动窗口**（绝对定位，可互相重叠）。
四个 tool：结构/组件/脚本、鸟瞰图、属性监视器（后两者平级）、
代码/布局/连线。每个窗口：标题栏拖动移动、八向手柄 resize（min
160×96，clamp 在视口内）、点击置顶（z 序）、折叠为 **64×64 图标**；
图标可自由拖动（CDE 桌面图标），单击展开到图标位置，窗口尺寸记忆。
几何/折叠态/图标位置/z 全部存 `bundle.chrome`，刷新恢复；统一菜单
（文件/模板/视图/工具）→「重置工具窗口布局」按**当前页面实际视口**
（读取 `.stage-viewport` 尺寸，非缓存值）恢复 CDE 默认排布；左工具与
属性监视器按视口高度**填满底工具上方**，不再固定 600/480 上限；
高度 <640 时自动收缩底栏/鸟瞰图，保证右侧两 tool 不重叠。工具面板透明度
50–100%（统一菜单 → 视图 → 滑杆），画布从面板后透出。Topbar 48px 固定，
Agent 按钮显示 ready/loading/error 状态点，点击复制 Agent 词表。

**测试**：`core/__tests__/world.test.ts`（snap/normalize/对账/包围盒/
相机互逆/zoomAt/bundle 容错与迁移/序列化），共 32 例全绿。

## 12. CDE 工作区与窗口图标化（2026-11-17 补）

按 CDE 正统语义补齐两块交互；**不引入 Folder**——CDE 里文件夹是
dtfile 文件管理器的目录对象，不是窗口容器；窗口分组靠虚拟工作区，
工具分组靠 subpanel。

- **4 个虚拟工作区**（`world.workspaces`，各自独立相机）：Topbar
  左侧 1–4 切换器；新建 surface 自动归入当前工作区；检视器可改
  surface 的工作区；从树/代码选中其他工作区的 surface 会自动切过去。
  切换时当前相机写回原工作区、载入目标工作区相机（CDE 桌面切换）。
- **窗口最小化**（`frame.collapsed`）：surface 标题条 `—` 按钮 →
  DOM 隐藏、世界坐标处显示 96px 屏幕恒定的桌面图标（▣ + 标题）；
  双击图标恢复；图标可拖拽移动；minimap 中最小化画框显示为黄色
  虚线。函数实例 surface 同样适用（纯视图态，不动脚本）。
- **Motif 窗口菜单**：surface 标题条 `▾`（或最小化图标右键）→
  聚焦窗口（相机适配）/ 最小化为图标 / 移动到工作区 1–4 / 关闭窗口。
- **工作区重命名**：Topbar 工作区按钮双击改名（存 bundle）。
- **桌面图标排列**：Topbar 缩放条 `▦` 把当前工作区最小化窗口按 120px 屏幕
  间距网格排到可视区左上（按缩放换算世界步长，图标不重叠）。
- bundle 持久化：`world.workspaces[{id,name,camera}]`、
  `world.activeWorkspace`、`surfaces[path].ws/collapsed`；旧
  `world.camera` 自动迁移为工作区 1 相机。
- 测试：工作区相机迁移/激活、ws/collapsed 保留、reconcile 按工作区
  分配默认位置；共 32 例全绿。

## 13. Topbar 与 Agent 面板（2026-11-18）

- **Undo/Redo 移到最左**：logo 之后、设计工具之前；右侧不再放历史按钮。
- **缩放条**：Topbar 内浅灰按钮（−/%/+/适配/1:1/排列图标），lucide
  图标 + 边框，不再是黑块观感；1:1 类名避开 Tailwind `zoom-*` 工具类
  （`zoom-11` 会被编译成 `zoom:11%`，曾导致按钮缩成 3px）。
- **统一菜单**：仅保留 ☰ 图标按钮（无「菜单」文字），下拉仍分
  文件/模板/视图/工具。
- **Agent 面板**：Topbar「Agent」打开 Chat | Search 合并面板；两者
  共用同一 append-only 记录样式（用户/Agent/结果三类 entry）。Chat
  支持 `/invoke {name,args}` 执行设计器命令、`/search 关键词` 跳转
  搜索；Search 检索组件 path/kind/props 与命令目录，结果点击可选中
  组件或把命令填回 Chat。搜索与聊天记录都可继续追加。
- **画布背景色**：缩放条**最右侧的单色块**（显示当前背景色）→ 标准取色 panel（24 常用色
  网格 + 原生色盘「自定义…」+ 恢复默认）；存 `bundle.world.bg`。
  Canvas 点阵按亮度自动切深/浅；**鸟瞰图同步**读取 world.bg（浅色时
  加 `.light` 类，画框改深色描边），无需额外机制——world.bg 是唯一
  数据源，之前只是鸟瞰图背景写死在 CSS 里。
- `surface.create` 失败时若错误为 wasm `unreachable/recursive use/
  panicked`，提示「菜单 → 重新加载页面」。
- **解释器 unreachable 根因（2026-11-18 实锤）**：`wasm-opt -Oz` 在
  capture span 切片路径（多字节中文 + `design_seq` 变长后缀改变字节
  偏移）存在误编译——panic hook 不触发的裸 unreachable + 间歇性
  （-Oz 下自举模板 7 载入 1 失败；`WASM_NO_OPT=1` 下 7/7 成功，
  体积仅 +9%）。设计器运行时改用 `scripts/build-wasm-safe.sh`
  （release LLVM、跳过 Binaryen）；rtcl 测试/发布仍可用 -Oz 并留档
  上报 Binaryen。`recursive use of an object` 是另一类错误：wasm
  实例被重入/中毒后的次级症状，恢复入口=「重新加载页面」。

## 14. 代码双向编辑、SVG 预览与自举设计稿（2026-11-18）

- **代码视图双向编辑**：代码 tab 顶部「编辑代码」→ textarea 直接改
  Tcl；「应用 (Ctrl+Enter)」或可选的 700ms 防抖自动应用 → `project.load`
  重投影，画布立即更新；设计侧改动在未 dirty 时同步回编辑框。手动
  应用会取消待触发的自动应用，避免连续两次 project.load（wasm 重入）。
  自动应用**默认关闭**（手工应用更可控）；语法错误内联显示，不污染
  wasm；遇 unreachable/recursive use 时提供「重新加载页面」并把草稿
  排队到新解释器（spring pending script）。
- **「脚本」tab 已移除**：此前脚本 tab 是整段 Tcl 的 raw 编辑器，
  与代码 tab 的编辑态职责重复；现在代码 tab 是唯一源码编辑器
  （带行号/函数徽标/点击定位 + 编辑模式），「载入脚本」使用当前
  `project.serialize()`，不再依赖未挂载 ScriptView 同步的 state.script。
- **SVG 组件预览**：`views/preview/WidgetPreview.tsx` 为全部 catalog
  kind 提供内联 SVG 缩略图；组件调色板改为「搜索 + 2 列预览卡片」，
  检视器顶部显示选中组件预览（参考 VB/Delphi/Qt Creator 组件面板）。
- **自举设计稿**：`templates/designer-shell.tcl` 重写为当前壳层结构
  （topbar/左工具/画布/鸟瞰图/监视器/代码），7 个组件函数
  （topbar/leftTool/canvasDraft/inspectorDraft/codeDraft/…）；模板菜单
  载入时 `freshBoard` 丢弃旧画框、按 surface 显式 `-width/-height`
  设画框并 zoom-to-fit。载入后 88 行、7 个 proc、surface `.d` 完整
  适配视口。

## 15. 导出 React 闭环实测（2026-11-18）

闭环路径已跑通：**设计器（rtcl Tcl 活体渲染）→ exportReactFiles →
npm install + vite build → 本地 5179 服务 → 截图比对**。

- 用「自举设计稿」模板（designer-shell.tcl，7 个组件函数描述设计器
  壳层自身）作为源：导出 10 文件 React+Tailwind 项目（App/data/ui/
  tokens 样式解耦），`vite build` 148KB(gzip 48KB)。
- 导出应用在 1800×1000 视口截图：topbar（logo/工作区 1-4/标题/meta/
  Agent）、左工具树 kv、中央集群概览（CPU/MEM 卡 + pods 表）、鸟瞰图
  卡、属性监视器 kv、代码 log——与设计器画布渲染**逐区一致**。
- 运行注意事项：`python3 -m http.server` 必须以 `dist` 为根目录
  （`--directory dist` 或 cd dist），否则 `/` 命中目录列表、root 为空。
- 命令解耦（后续迭代）：交互事件统一转 `commands.run(name,args)`，
  命令实现在生成的 `src/rtcl/commands.ts` 注册表（TS 侧），rtcl 侧
  仅保留 `ui::on` 声明——设计稿中 `@name` 形式的 handler 即命令引用。

## 16. 导出运行时与解释器崩溃根因（2026-11-18 续）

### 16.1 导出包交互运行时

- **`src/commands.ts`（命令注册表）**：设计稿的 `-command` 与 `ui::on`
  脚本统一导出为 TS 键；形如 `-command @ws1` 的脚本直接用 `ws1` 作键
  （Tcl 侧同时定义 `proc @ws1 {} {}`，设计器内仍可点击），其余脚本自动
  编号 `cmdN`。`COMMAND_SCRIPTS` 保留 Tcl 原文对照；组件只生成
  `onClick={() => runAll(["ws1"], { path, event:'click' })}`，业务实现与
  rtcl/ui 完全解耦，同一事件可挂多条命令（Tcl handlers 列表语义）。
- **`src/wm.tsx`（画布窗口运行时）**：`Desktop` + `Window` 纯 React
  实现——标题拖动（8px 网格吸附）、右下角缩放（最小 120×80）、
  双击标题最小化、双击 64px 图标还原、点击置顶、`ws` 工作区过滤
  （仅出现 ws>0 时显示底部切换条）。画布模式 App 由 `<Desktop>` 包裹
  6 个 `<Window>`，初始帧/z/ws/minimized 全部来自设计器 `WorldState`。
- **画布模式 surface 去壳**：Window 已提供画框与标题，surface 只渲内容
  （此前 `.surface` 再包一层造成双标题/双边框）；`--world-bg` 直接输出
  裸色值（此前 `JSON.stringify` 的引号让 CSS 变量非法 → 背景透明）。
- 实测导出后：6 窗口坐标/z 与设计器一致；点工作区按钮命中
  `[command] ws1`；最小化 → 图标 → 双击还原；标题拖动 +80/+40、
  右下缩放生效且 z 提升；`vite build` 通过（tsc strict）。

### 16.2 `unreachable` 的两个真实来源

1. **`SrcSpan::slice` 裸切片**（rtcl 缺陷）：错误处理路径可能带着上一条
   命令/另一源文本的陈旧 span 进入 `catch`，此时 `cur_source` 可能为空，
   裸 `src[start..end]` 触发 `core::slice` panic；panic hook 记录到
   `range start index 4294967257 out of range for slice of length 0`
   （u32 回绕 -39）。修复：`SrcSpan::slice` 统一钳制长度 + UTF-8 边界，
   非法 span 退化为空串；`capture_record` 的 `text_span` 与 `text` 同步
   使用钳制后的区间。新增单测（跨源/空源/反向 span）。
2. **宿主双解释器 + 并发 wasm 初始化**（设计器缺陷）：boot 与
   CanvasView effect 并发调用 `initBridge()`，二者都在 `await init()`
   后创建 `RtclHandle`（单例检查在 await 之前，存在竞态）。更致命的是
   wasm-bindgen 的 `__wbg_init()` 只在同步入口检查 `wasm !== undefined`：
   两个并发调用会**各自实例化一份 wasm**，模块级 `wasm`/导出表被后完成
   者覆盖；先创建 handle 的指针来自另一份线性内存，随后
   `design_load` 用错内存做分配/释放，触发 dlmalloc
   `assertion failed: psize >= size + min_overhead`，同一实例持续
   `unreachable` / `recursive use`。修复：`initBridge` 用
   `initPromise` 单例（并发调用共享同一次 init + 同一个 handle），并给
   exec/design_load/catalog_json/dispatch_event 加 `withWasm` 重入守卫
   （宿主回调内同步再进解释器 → 明确错误，而不是 RefCell 中毒）。
   页面暴露 `__rtclHandlesCreated` 调试计数（恒 1 才算健康）。

**实测**：修复前同一页面 4 次载入后第 5 次 dlmalloc 崩溃；修复后
500 次自举模板载入（分批 + exportReact/catalog/eval + 制造 GC 垃圾）
0 失败，`handlesCreated=1`；native 100 次 destroy+design_load 与 ASAN
100 次均通过。

### 16.3 compiled-inline 错误帧回归（已修）

`cargo test -p rtcl-vm --lib` 曾有 3 个失败：
`test_foreach_inline_error_framing`、
`test_foreach_inside_loop_constructs`、
`sub_inline_tests::test_control_flow_does_not_leak_fresh`。根因不在
VM 执行器，而在 **M3 遮蔽探测**：`shadowed_tier1_folds()` 把
`commands` 表（同时存放内建与宿主/脚本注册）里的每个 Tier1 叶名都
当作遮蔽——`set/if/while/foreach/expr/incr/...` 内建自身全部命中，
于是**每个 proc 体的内联折叠都被禁用**，全部退化到树走查，错误帧
变成 dispatched 形状（多出 `("foreach" body line N)`、expr 帧嵌套）。

修复：`register_entry` 记录内建基线 `builtin_funcs: name → func`；
遮蔽判定只认「同名的函数指针与基线不同」或 procs/aliases/import_aliases/
ensembles 中的同名绑定。内建本身不再误判。

结果：3 个测试全绿；rtcl-vm lib **812/812**，rtcl-ir/parser/core
**351/351** 全绿。新增回归测试：fresh interp 无 Tier1 遮蔽、
`proc if {...}` 覆盖能被探测到；parser 侧钉住 proc 内 `if` 臂里的
foreach `framed=false`（编译单元保持内联）。

## 17. 解释器 Worker 化（2026-11-18 续）

### 17.1 架构

- **`src/workers/rtcl-worker.ts`**：wasm-bindgen init、`RtclHandle`、
  regexp 模块与全部 Tcl 执行都在专用 module worker 内；`_ui` 桥 op
  通过 `postMessage({kind:'ops'})` 流回主线程，由 CanvasView 注入的
  ui-runtime 应用。`puts` 走 `{kind:'output'}`；调用结果按 `id` 配对。
- **`src/core/bridge.ts`**：改为异步 RPC（`exec/designLoad/catalogJson/
  dispatchEvent` 均返回 Promise）。`initBridge` 在 worker 内初始化，
  主线程只等待 `ready`；`restartBridge()` = terminate + 重建 + 重新
  init，是 fresh-interpreter 边界。`bridgeStats()` 暴露 worker 代数与
  在途调用数，页面仍写 `__rtclHandlesCreated`。
- **命令总线异步化**：`Projection.reset/exec`、`CommandCtx.loadIR`、
  `CommandDef.apply`、`CommandBus.dispatch` 全部支持 Promise；
  project.load / undo / widget.* / component.extract 等 15 处
  `exec/loadIR` 改为 await，模型变更严格发生在 Tcl 校验之后。
- **命令串行队列**：store 的 `dispatch` 以 `dispatchChain` 串行化。
  worker RPC 本身 FIFO，但单条命令内部有多次 await（reset→load、
  destroy→recreate）；串行队列防止别的命令插进序列中间。
- **恢复语义**：`recoverFromWasmTrap` / `queueScriptAfterReload` 优先
  `restartBridge()` + 重放当前项目（不再整页 reload）；只有 worker
  重建失败才回退 pending-script + reload。CodeView 的陷阱按钮改为
  「重建解释器」。`window.designer.restart()` 也开放给 Agent/调试。
- **对外 API 异步化**：`designer.invoke/tcl/eval/loadBundle/restart`
  返回 Promise；`catalog/prompt/catalogJson/exportReact/bundle/state`
  仍同步。
- **panic 诊断**：wasm panic hook 从 `window.__wasm_panic` 改为
  `globalThis.__wasm_panic`（worker 无 window）；worker 在
  init/call 失败与 error/unhandledrejection 时把 panic 文本 post 回
  主线程，bridge 写回 `window.__wasm_panic` 并 console.error。

### 17.2 验收（5178 生产构建）

- 启动：`__rtclHandlesCreated=1`，demo 27 组件/27 DOM；
  `eval('expr {20 + 22}') → 42`。
- 自举模板：`project.load` 52 条记录 / 27 组件；连续 **150 次**
  载入 0 失败（含 50 次与并发命令混合），无 wasm panic。
- 并发队列：不 await 连续 8 个 `surface.create` → 原子地得到
  `.s2… .s8`（surfaces 14、DOM 35），再 8 次 undo 精确回到 27/6；
  证明 reset/destroy-recreate 序列未被插队。
- worker 重建：`designer.restart()` → 代数 2、项目 27 组件/27 DOM
  完整重放；随后 20 次载入正常。
- 真实 UI：模板菜单载入 sentry → 10 组件 + flash「已载入模板
  sentry」；CodeView 编辑并应用后 `bundle().script`/IR 行表均含改动，
  无 `.code-err`。
- 构建产物：worker chunk 21.6KB，主 JS 354KB（gzip 117KB），wasm
  2.3MB 由 worker 加载；主线程不再执行解释器。

## 18. 画框收敛与 state.script（2026-11-18 续）

- **stale 画框清理**：`syncWorld` 先用 `pruneFrames(当前根 surface, …)`
  收敛 `world.surfaces`，再 reconcile/显式尺寸/-z。删除的 surface 与
  历史脚本不再留下画框。
- 背景：并发 surface.create 压测留下 `.s2… .s8`，undo 后模型已回滚但
  画框仍在；`fitContent` 按全部画框算包围盒，相机被压到 23%，画布
  看起来是空的。修复后自举稿 6 个画框、fitContent 71%。
- **state.script 跟随行表**：`dispatchNow` 成功后把 `state.script` 更新为
  `model.serialize()`，Agent 读 `designer.state().script` 不再拿到初始
  demo 串。
- 测试：`pruneFrames` 新增（stale 删除 + 完全覆盖对象身份保持）；
  vitest 37/37。

## 19. 导出包 L1 数据/交互组件（2026-11-18 续）

catalog 里的 L1 组件不再落占位符：

- **Tree**：`ui::tree -path` → `<TreeView value={...}>`；对象/数组可折叠，
  标量键值行，默认展开根层。
- **Chart**：`-vegalite` JSON 原样进 `spec`；`spec.data.name` 指向
  `ui::model` 路径，`ChartView` 解析行数组并绘制 line/bar/area/point
  子集（SVG，柱形按 band 居中、不越界；轴上标签等分布）。
- **Trace**：`-path` 的 span 树/数组 → 甘特式 `TraceView`（按全局
  start/dur 归一化，children 缩进；兼容数字键行数组）。
- **Confirm**：`-danger/-preview` + `-command`（ok）与 `ui::on cancel`；
  `ConfirmView` 决定后禁用双按钮，命令走 `runAll`。
- **Form**：`-schema` 渲染 string/number/boolean/enum 控件，required
  客户端校验（缺项 `.form-err`，不回灌）；通过后触发 `commit` 命令。
- **Table 行动作**：`-rowactions {open {…} del {…}}` 拆成
  `rowopen/rowdel` 命令；每行渲染按钮，`detail` 传行号；`ui::on
  rowclick` 同样带行号。
- 生成器新增 `splitTclList`（Tcl 顶层词切分）与 `jsonExpr`（JSON prop
  → JS 表达式，非法 JSON 退化为字符串）；`usesCommands` 覆盖
  Button/Form/Confirm/Table；App 导入 `data` 供 Chart 解析模型路径。
- 运行时组件全部在 `src/components/ui.tsx`，样式走导出包 token CSS。

**验收**：L1 设计稿导出 → `tsc + vite build` 通过；5179 实测 Tree 展开、
4 根柱子均在图表框内、Trace 3 行、Confirm 确认触发 `[command]
confirmOk`、表单空提交报「必填：window」/填写后触发 `[command]
submit`、Table 行按钮触发 `rowopen`、行点击触发 `rowclick`。

## 20. 导出包响应式 model（2026-11-18 续）

导出应用不再渲染构建期静态字面量，而是带一个可写、可订阅的数据层：

- `src/data.ts`：`data` 可变初始对象 + `useData()`（`useSyncExternalStore`
  订阅版本）+ `setModel('/a/b', value)` + `resolvePath(data, path)`；
  控制台调试口 `window.__model()`。
- App 顶部 `const data = useData();`；生成器的 `dataExpr` 改为
  `resolvePath(data, "/path")`。Table/Kv/Log/Chart/Tree/Trace 全部随
  `setModel` 自动重渲染。
- Form 的 `onFieldChange` 生成
  `setModel("<base>/" + k, v)`，字段变更即进入 model；命令提交时可用
  `import { setModel } from './data'` 读取/更新同一份数据。
- commands.ts 头部给出 `setModel` 用法；数据路径与设计器
  `ui::model` 完全同形（`/pods/0` 等）。

**验收**：导出 L1 设计稿构建通过；把 `cmd1`（rowopen）实现为
`setModel('/tree/cluster/nodes', 99)` 后，点击表格行按钮 Tree 立即从
`nodes 12` 变为 `nodes 99`；表单输入 `7d` 后
`window.__model().params.window === '7d'`。vitest 41/41。

## 21. 图表/树视觉对齐（2026-11-18 续）

- **ChartView 对齐 ui-runtime 渲染器**：5 档 y 网格 + 刻度标签、x 标签
  最多 7 个等步采样、8% 域留白、柱宽 band×0.76 且 12% 偏移、line/
  area 用 0–100 百分比坐标 + non-scaling-stroke。导出截图与设计器
  5178 的图表结构一致（配色随导出包 shadcn token，仍为浅色）。
- **TreeView 对齐**：根节点渲染为 `(root)`，容器默认折叠（▸ 展开），
  与设计器 / ui-runtime 的树形一致。
- Chart/Tree 的 DOM 结构（`.chart-plot/.chart-grid/.chart-ytick/
  .chart-bar`、`.tree-row`）均可在导出包直接改样式。

## 22. 自举验收：设计模式分件 → 组合（2026-11-18 续）

自举流程改为**全程设计模式操作**（命令通道 = CQRS，不改壳层代码）：

1. **分件**：`surface.create` + `widget.create/setProp` 逐窗构建
   topbar 五段（品牌/撤销重做/工作区选择/项目标题/视图缩放）与
   world/tools/map/insp/code；每段是独立 surface（可拖动/折叠/关窗）。
2. **工作区分件**：品牌→ws1、工作区选择→ws2、视图条→ws3
   （`loadBundle` 改 `surfaces[*].ws`），各自 `适配内容` 预览——
   这正是 CDE 1-4 工作区的用途。
3. **组合**：surface 全部回 ws0，`widget.setProp` 摆到壳层坐标
   （x/y/width/z），`widget.reparent` 把子组件装进 Row（等价树 DnD）。
4. **固化**：`project.serialize` + 交互命令 proc/model 数据并入源码，
   `project.load` 回读 → 设计稿自洽（重载后仍可点击）。
   产物：`/tmp/selfhost-designed.tcl`（~6.2KB，10 surface / 63 组件）。
5. **导出验收**：exportReact → vite build → 5179 实测
   topbar 五段横排无溢出；ws2 按钮 → 鸟瞰 Kv「工作区 2」；
   表格 run / 确认卡 / 表单提交 → 代码工具日志追加；
   表单输入写回 `__model().inspEdit.kind`。

配套导出器修复：布局选项 `gap/pad/width/height/justify/items` 进入
生成样式（此前只认 weight，`-gap 6` 紧凑条导出后溢出）；`.btn`
`white-space: nowrap`；Field/Slider 响应式取值类型收敛。

## 23. 自举对齐第三轮：活绑定与缩放（2026-11-19）

- **Text 活绑定**：词表 Text 增加 `-path`（bind 类）——模型标量变化时
  文本实时更新，`-text` 作缺省。运行时 Text 渲染器经 `bind.get()/
  subscribe` 订阅；导出包生成 `String(resolvePath(data, path) ?? text)`
  （useData 驱动重渲染）。注意 `ui::define` spec 内不能写注释行。
- **导出包世界缩放/适配**：wm 增加 `world-scale` 变换层；
  命令通道经 CustomEvent 解耦——`rtcl:zoom {factor}`（缩放）与
  `rtcl:reset-layout`（窗口回设计位）；拖拽/缩放差值除以 scale。
  topbar 缩放 % 绑 `/zoom`，−/+ 命令写模型 + 派发事件。
- 自举稿对齐：meta 绑 `/meta/text`、缩放 % 绑 `/zoom`、−/+ 接
  `@zoomout/@zoomin`、适配接 `@fit`；`/meta/text`、`/zoom` 模型数据
  与占位 proc 入源码。
- 验收：设计器侧 `model set /zoom 85%` → topbar 文本实时更新；
  导出包 −/− → 83%/69% + scale(0.833/0.694) 联动；拖拽差值按 scale
  换算（200px/0.694≈288→snap 296）；适配后窗口回设计位。
- 资产：`designer-selfhost.tcl` 更新并经模板菜单可载入；
  vitest 41/41。

## 24. host 桥：组合稿复用 designer 真实 handler（2026-11-19）

自举验收核心架构：设计的界面用 `-command @name` 绑定**宿主命令**，
点击组合稿里的按钮就是点真实 designer 的按钮。

- **解析链**：`-command @name` → Tcl `proc @name`（脚本自定义优先）→
  `unknown` 转发 `_host` 桥命令（worker 转发主线程宿主注册表）→
  `store.installHostHandlers` 注册的真实 TS handler。
- **注册的真实命令**：undo/redo/ws1-4（真实工作区切换）/
  zoomout/zoomin/fit（真实相机）/surface.new（真实新建窗体）/
  design.mode；agent/color/menu 经 `rtcl:ui` CustomEvent 开 Topbar 面板。
- **访问窗口/视口**：worker 注册 Tcl 命令 `windows`/`viewport`，读主线程
  `pushHostState` 推送的宿主状态缓存（dispatch/setViewport 时更新）；
  设计脚本 `[windows]`/`[viewport]` 返回 JSON 串。
- **设计模式门闩例外**：绑定已注册宿主命令（@name 且在注册表）的
  组件不受门闩拦截——它们是壳层 chrome，与真实 topbar 行为一致；
  普通脚本按钮（demo 语义）仍被拦截（点击=选中）。
- **验收（设计模式 ON）**：组合稿 ws2 → 真实工作区切到 2；
  + → 真实新建窗体（7→8）；↶ → 真实撤销（8→7）；适配 → 真实
  fitContent（zoom 0.567）；`[windows]`=6、`[viewport]`=1280×720。

## 25. 设计态同步：组合稿变活面板（2026-11-19）

- **designSync**：dispatch/selectPath 后 120ms 防抖，把 designer 实时
  状态经 `execTcl` 写入模型区——`/tree`（整树嵌套 dict，一次 set），
  `/meta/text`（记录/组件/窗体计数），`/map/frames`，
  `/inspView`（选中组件整体快照：kind/path/props）。
- 坑：逐路径写 `/tree/a/b` 会因父节点先写成标量触发
  "missing value to go with key"——必须整树 JSON 一次写入。
- 组合稿对齐：监视器 Kv 改绑 `/inspView`（keys 含 path/command），
  资产初始 `/inspView`；画布点选任意组件 → 监视器实时显示
  kind/path/props；+ 新建窗体 → 树与 meta 实时增长
  （tree keys 2→9、meta「92 条记录 · 53 组件 · 9 窗体」），
  ↶ 撤销 → 回退。
- 至此组合稿的 tools 树 / 鸟瞰指标 / 监视器 / topbar meta 全部为
  **活面板**，与设计器真实状态一致。

## 26. 真自举：壳层由 designer.tcl 驱动（2026-11-22）

**?shell=design** 启动时，designer 的 chrome 不再由硬编码 React
（Topbar/Tools）渲染，而是由 `src/shell/designer.tcl`（设计数据）+
宿主 handler 渲染——**改设计稿 = 改 designer 本身**。

- **ShellHost.tsx**：固定 overlay + 独立 ui-runtime 实例；载入
  designer.tcl（design_load）→ bridge 分流 `.shell` 前缀 ops →
  chrome 渲染；dock top/bottom/left/right + x/y 兜底定位；
  resize 重排。
- **词表**：layoutopts 增加 `-dock {top bottom left right}`（chrome
  布局原语；导出静态包忽略）。
- **宿主命令**：新增 panel.tree/palette/code/layout/wire → 真实
  setChromeTab；已有 undo/redo/ws1-4/zoomout/zoomin/fit/surface.new/
  design.mode/agent/color/menu。
- **活面板**：design-sync 写 /tree（活组件树）/meta/status|project|
  zoom（setCamera 同步）/map；壳层 Tree/Text(-path)/Kv 全部实时。
- **关键坑**：壳层 surface 路径必须顶层单点（`.shellTopbar`）——
  `.shell.topbar` 的 parentPath 是 `.shell`（非组件）→
  "parent does not exist" 级联失败；bridge 分流与 ShellHost 前缀
  同步为 `.shell`。

**验收（?shell=design）**：真实 Topbar/Tools 卸载；chrome 6 窗
（topbar 全宽/tools 左 320/insp 右 300/code 底部/map 右上）全部由
designer.tcl 渲染；组合稿 ws2 → 真实工作区 1→2；+ → 真实新建窗体
（7→8）；↶ → 真实撤销（8→7）；/meta/zoom 随 setCamera 实时。
