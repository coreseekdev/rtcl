# UI 组件包（ui-pack）契约草案 v0

状态：草案（2026-11-16）。前置：UI-DSL.md（op 协议/catalog 契约）、
UI-GENUI.md（生态调研 + §4 更新）。关联：UI-TK-COMPAT.md（Tk 方言
落位为 pack）、ROADMAP.md（L4 LLM 回路）。

本文定义：壳层底座（Lumino）集成面、catalog 条目契约 v2、三级扩展
梯子（Tk 扩展包类比）、pack manifest 与加载、内置包清单、里程碑
（接 UI-DSL.md §7 的 M11 之后）。三个默认决策见 §2——按推荐执行，
翻案走 §2 修订。

## 1. 定位与四层结构

```
┌─────────────────────────────────────────────────────┐
│ 组件包层（本契约的扩展机制）                           │
│   core │ ai │ viz │ tk(方言,UI-TK-COMPAT B) │ 科研…  │
│   pack = manifest（catalog 段 + Tcl procs +          │
│          引擎/渲染器绑定 + prompt 片段）               │
├─────────────────────────────────────────────────────┤
│ op 内核（不变）：op 协议（UI-DSL §3）+ catalog +       │
│   model store + 渲染器注册表 + 事件回灌（§2.4）        │
│   对外出口（正交）：A2UI / AG-UI / MCP Apps 适配器     │
├─────────────────────────────────────────────────────┤
│ Lumino backbone（物理层）：DockPanel/SplitPanel/TabBar│
│   （surface 排布）+ DataGrid（table 候选实现）         │
├─────────────────────────────────────────────────────┤
│ DOM                                                   │
└─────────────────────────────────────────────────────┘
```

不变式：

1. **op 内核不动**：catalog 校验、model store、渲染器注册表、
   事件回灌全部留在内核；pack 只能"注册"，不能改内核语义。
2. **Lumino 只是物理层**：UI-DSL §3 已定"渲染器可以 DOM 耦合、
   协议不改"——排布是渲染器内部实现，op 协议零改动。
3. **语义主权在 Tcl 侧**（UI-DSL 纪律 3）：pack 的 catalog 段与
   megawidget 都在 Tcl；JS 侧只有防御性 sanity check。

## 2. 默认决策（2026-11-16，按推荐执行；翻案修订本节）

| # | 决策 | 默认 | 理由 |
|---|---|---|---|
| D1 | AI Elements 词表 | 锁定其 2026-11 冻结版清单为 ai pack v0 候选（§7）；**只抄词表不抄代码** | 项目 2026-11 底弃用、整体迁移进 shadcn/ui——清单冻结正是锁定时机；代码是 React 且在迁移 |
| D2 | T3 渲染器信任边界 | 第一方策展制，不做第三方 JS 签名机制 | 签名是过度工程；第三方贡献引导到 T1（引擎绑定）/T2（Tcl 组合） |
| D3 | ui::table 路线 | 先做 DataGrid-over-model-store spike（10 万行实测），出数据再定 DOM 保留 vs canvas 重写 | 两条路线的取舍要真实数据面定谳（judge/probes 不证明性能行为）；spike 报告 = 决策输入 |

## 3. Lumino backbone 集成面

[jupyterlab/lumino](https://github.com/jupyterlab/lumino)（前身
PhosphorJS，v2.5.9，BSD-3，vanilla TS DOM 零运行时依赖——与本仓库
JS 壳层同质，是 React 系生态中唯一代码级可直接引入的）。

引入/不引入：

- 引入：`@lumino/widgets`（DockPanel/SplitPanel/TabBar/AccordionPanel）、
  `@lumino/datagrid`（仅 D3 spike 用）。
- 实现纪律参考（不引包）：`@lumino/messaging` 的 MessageLoop
  conflate/compress（resize/mousemove 压缩）= 现行 rAF 合并纪律的
  正式化；`@lumino/commands`（命令注册表+快捷键，shell 命令系统
  候选）。
- 不引入：`@lumino/application`（shell 框架，与自有内核冲突）、
  `@lumino/vdom`（直接 DOM）。

集成面：

- **surface ↔ Widget**：`ui::surface` 创建时包成 Lumino Widget 放入
  DockPanel；排布语义（tab/dock left/right/split）进 surface 选项
  或 ui::layout 词表——op 协议零改动（不变式 2）。
- **DataModel 适配器**：model store 的游标喂数 ↔ DataGrid 的
  rowCount()/data() 回调。注意 UI-DSL §8 条目 8 的纪律照搬：容器
  路径整值读取不反映子路径写入，适配器自行合成。
- **体积落点**：bundle 在 JS 壳层，不碰 wasm 载荷红线。
- Lumino 不含 XSS 加固——不可信内容防线独立成立（§5 T3、M15）。

## 4. catalog 条目契约 v2（扩展 UI-DSL §2.5）

`ui::define` 现状是 option schema（`-text {string {}}`）。v2 增加
四个声明段，全部可选、向后兼容：

```tcl
ui::define Reasoning {
    meta     {title 思考 icon brain pack ai}       # 新：来源/展示
    options  { -text {string {}} -variant {enum {stream final} {}} }
    children {0}                                    # 新：0 | n | {kind…}
    events   {toggle {} copy {range}}               # 新：事件名 {detail 键}
    tier     t2                                     # 新：扩展梯子层级
}
```

- **events 与现有事件面勾稽**：事件经 `::ui::fire 路径 事件 ?detail?`
  上行（UI-DSL §8 条目 1 的形状）；catalog 声明的是**契约**（LLM
  词表与检视器表单的依据），不是新机制。
- **action 上行形状对齐 A2UI**：`{name, surfaceId,
  sourceComponentId, detail, timestamp}`——对外适配器免翻译。
- **校验不变式**：op 流出现未注册 kind = 硬错误 + Tk 长相结构化
  回执（UI-GENUI §3 定调：不 repair，走 agent 学习回路）。
- **prompt 生成**：`ui::catalog` 内省输出合并各已加载 pack 的
  prompt 片段（§6）——LLM 词表与实现不漂移（UI-DSL §2.5 既有
  原则的 pack 化）。
- **safe interp 勾稽**（UI-DSL §5）：LLM 可用词表 = 已加载 packs
  ∩ 授权域；pack 装载本身是 shell 侧可信操作。

## 5. 三级扩展梯子

按成本递增、第三方开放度递减。贡献者永远有低门槛入口，语义主权
不出 Tcl 侧。

### T1 spec-embed（MIME 注册；第三方开放）

组件 = `mime + spec + 数据绑定`，渲染交给 spec 引擎。
`ui::chart -vegalite`（M8）已是首例，泛化为通用机制：

```tcl
ui::embed .s.m -mime application/vnd.vegalite.v5+json -spec $spec -data /model/path
ui::embed .s.d -mime text/mermaid -spec $src
```

- 引擎注册表 mime→impl，**mime 名对齐 Jupyter rendermime 惯例**
  （vegalite/vega/mermaid/latex），富输出形态与 Jupyter 互通。
- 引擎 JS **dynamic import 懒加载**（vega 系数百 KB 不进核心包）——
  顺带落定 UI-DSL §8 条目 11 的 vendoring 决策：vendor 进 viz pack，
  不进 core。
- 不可信引擎走 iframe 沙箱 + postMessage（MCP Apps 形状）。
- `ui::chart -vegalite` 保留为兼容别名。

### T2 megawidget（Tcl 组合；完全开放）

`ui::define` + Tcl proc 组合现有 kinds。**op 流不出已知词表**——
校验、流式渲染、catalog 内省自动继承。这正是 Tk megawidget
（ttk::combobox、BWidget）的性质。

样板（ai pack 首件 Reasoning，全组合零新 JS）：

```tcl
proc ui::reasoning {path args} {
    ui::column $path -variant card
    ui::row $path.head
    ui::text  $path.head.t -text 思考中… -variant muted
    ui::text  $path.body -text [dict get $o -text] -variant markdown
    ui::on $path.head.t click {ui::configure $p/body -hidden {!$h}}
}
```

- 交互成本：低频交互（折叠/展开）每击一次回灌可接受；若要零往返
  交互，该交互下沉 T3（策展）——分级判断标准。
- 约束：T2 组件**不得要求新 JS 渲染器**；做不到就降组合或升 T3。

### T3 renderer 插件（JS；第一方策展，D2）

```js
registerRenderer('Reasoning', {
  create(rootEl, props, ctx) {
    return { update(props), on(event, fn), destroy() };
  }
});
// ctx: { model: {get, subscribe}, emit(name, detail), surface }
```

- 生命周期：create → update\*（流式多次，**幂等可中断**）→ destroy。
- 纪律：默认禁 innerHTML（§8 条目 5 纪律）、事件委托、不可信内容
  白名单加固（Streamdown 路线）。
- 首批官方 T3：DataGrid（若 D3 定谳重写）、streamdown-text
  （markdown -text，M15）。

## 6. pack manifest 与加载

Tcl 侧单一事实源（纪律 3），manifest 是 Tcl：

```tcl
ui::pack ai {
    version 0.1
    catalog { Reasoning {…} Task {…} … }     # ui::define 段集合
    tcl     { proc ui::reasoning {…} … }     # megawidget 实现
    prompt  { Reasoning 用于…；events: toggle }  # LLM 用法片段
    js      { engines {text/mermaid mermaid-esm}
              renderers {Reasoning reasoning-esm} }  # 模块名，懒加载
}
```

- **加载**：core 常驻；ai/viz/tk 按需（`ui::pack require ai`，JS
  侧 dynamic import 对齐）。加载即注册 catalog——`ui::catalog`
  与 LLM prompt 自动并入（OpenUI"prompt 由库生成"的同构物）。
- **对外导出**（backlog，与内核出口适配器同批）：A2UI catalog.json
  + shadcn registry.json 双格式；线格式出口长期对准 A2UI/AG-UI/
  MCP Apps，不自建私有标准。

## 7. 内置包清单

| 包 | 内容 | 级别 |
|---|---|---|
| **core** | 现有 L0 词表（surface/row/column/card/tabs/divider/text/image/icon/button/field/checkbox/slider/choice/datetime…）+ L1 分子件（table/log/kv/tree/trace/chart/confirm/form/diff） | 已有 |
| **ai**（v0 词表锁定自 AI Elements 2026-11 冻结版） | Reasoning、Task、Plan、Tool、Confirmation（扩展现有 ui::confirm 多动作）、Artifact、Sources + InlineCitation、CodeBlock、Terminal（复用 ui::log 形态）、Context、Suggestion | T2 为主 |
| **viz** | vegalite（迁移为 T1 首例）、mermaid、latex（katex） | T1 |
| **tk**（UI-TK-COMPAT.md 路线 B 的宿主） | Tk 词表方言桥：tk::button 八件 + pack/grid 映射 + -variable 双向 + bind 子集 | T2+T3 |
| **科研**（远期） | notebook cell 输出形态、DataFrame 绑定、富输出 | — |

ai pack backlog（等 shadcn 迁移后重看）：Branch（重生成分支）、
Web Preview、Workflow 域（Canvas/Node/Edge）、Voice 域。chat-shell
域（Conversation/Prompt Input/Model Selector/Checkpoint）不取——
rtcl shell 自有形态。

## 8. 里程碑（接 UI-DSL §7 M11）

| # | 内容 | 验收 |
|---|---|---|
| M12 | Lumino 排布：DockPanel/SplitPanel/TabBar 接管 surface | 三形态 demo + 拖拽重排；op 协议 diff 0 |
| M13 | mime-embed 机制：`ui::embed` + 引擎注册表；vegalite 迁移（保留别名）；mermaid 引擎懒加载 | vegalite 走新机制回归通过；新引擎 demo；mime 名对齐 rendermime |
| M14 | catalog v2（meta/children/events/tier）+ pack manifest + Reasoning 样板（ai pack 首件） | Reasoning 全组合零新 JS；`ui::catalog` 输出含 events/prompt；未注册 kind 硬错误回执 |
| M15 | markdown `-text`（Streamdown 三件套：未闭合容错 / 块级 memoization / 不可信内容加固） | ROADMAP §2 的 XSS 用例全拒；流式追加不整段重渲 |
| M16 | DataGrid spike（D3）：DataModel-over-model-store 适配器 | 10 万行滚动指标对照现行 DOM 虚拟滚动，出报告定谳（本表不预设结论） |
| M17 | streaming GenUI demo：LLM 逐行吐 Tcl，渐进渲染 Reasoning + Task + chart 卡片 | 全程只加载 core+ai+viz；逐行渲染无破碎态 |

Backlog（非本契约里程碑）：A2UI/registry.json 双格式导出、AG-UI
STATE_DELTA（JSON-Patch）↔ ui::model 增量对齐、ui:: surface 导出
MCP App HTML、ipywidgets 状态同步语义对齐、科研包。

## 9. 不做清单

- 不引入 React/TSX（仓库禁令不变）；ai pack 只抄词表不抄代码（D1）。
- 不做第三方 T3 签名机制（D2）；第三方 JS 只出现在 T1 沙箱引擎。
- 不自建长期私有对外线格式——出口对准 A2UI/AG-UI/MCP Apps。
- vega 全引擎不进 core（viz pack 懒加载，落定 §8 条目 11）。
- Lumino Application shell / ipywidgets 全量对齐 → 远期 backlog。
