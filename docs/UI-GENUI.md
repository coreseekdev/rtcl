# 生成式 UI 生态调研：OpenUI / json-render / A2UI × rtcl ui::*

状态：调研纪要（2026-10-17）。结论用于校准契约（UI-DSL.md）与
LLM 工作流设计（ROADMAP.md L4）。

## 1. OpenUI（Thesys，[thesysdev/openui](https://github.com/thesysdev/openui)）

定位：**生成式 UI 的开放标准**——LLM 输出不再是纯文本，而是流式
生成结构化 UI。流水线：

```
Component Library (Zod schemas) → System Prompt 生成 → LLM
    → OpenUI Lang 流 → Renderer → Live UI
```

要点：

- **OpenUI Lang**：紧凑行式语言（每行一个组件，
  `root = Stack([header, chart])`），streaming-first——tokens 到达即
  渐进渲染。**不是 JSON**。[benchmark](https://github.com/thesysdev/openui)
  （46 界面，GPT-5 tokenizer）：比 Vercel json-render 省 52.8%，
  比 Thesys C1 JSON 省 51.7%，最高单场景 -67%。
- **组件契约 = Zod schema**，system prompt 由库自动生成
  （`openuiLibrary.prompt()`）。
- **多渲染目标**：React/Vue/Svelte/Angular/React Native/email。
- **Gateway**：生产侧 repair——流式输出在到达用户前修复无效片段；
  多 provider failover。
- **生态集成**：LangChain/LangGraph/Vercel AI SDK/AG-UI；
  `@openuidev/a2ui` 桥接 Google A2UI v1.0 协议；
  `setup-agent` 把用法写入 AGENTS.md 供 coding agent 使用；
  devtools 包含 Inspect widget（检视器先例）。
- 背后公司 Thesys（类 Vercel/Next.js 关系）；开源。

## 2. 与 rtcl ui::* 的同构对照

| OpenUI | rtcl ui::* | 评估 |
|---|---|---|
| Component Library + Zod schema | catalog spec（ui::define，kind/meta/default） | 同构 ✅ |
| prompt 由库生成 | `ui::catalog` 内省即词表 | 同构 ✅（我们少一层模板代码） |
| OpenUI Lang（行式、流式） | **Tcl 命令流** | 同构且更强：Tcl 图灵完备，条件/循环/数据加工无需出离语言；解释器逐条执行即发 op，**天然流式渲染，无需专用流式解析器** |
| token 效率（vs JSON -52%） | Tcl 命令同等紧凑（`ui::button .s.b -text Hi` ≈ 一行） | 同级 ✅ |
| Gateway repair（修复无效输出） | catalog 严格校验 + Tcl 错误回执 | 哲学分歧：repair 优化 C 端体验；严格校验优化 **agent 学习回路**（错误反馈驱动修正），且我们的 op 原子性保证 UI 不落破碎态。建议保持校验路线，repair 作为 LLM 侧的提示词策略补充 |
| 多渲染目标 | 渲染器注册表（DOM 现行；Taffy/desktop 预留） | 同构 ✅ |
| Inspect devtools widget | 检视器（ROADMAP §6，catalog 驱动） | 先例验证 ✅ |
| A2UI 协议桥 | — | A2UI 是 Google 主导的协议层标准；我们的 op 协议是私有线格式。**若生态聚合，A2UI 兼容层可作为渲染器侧的适配器**（op → A2UI surface model），非当下优先级 |

## 3. 对契约的校准结论

1. **"Tcl 词表 vs JSON 线格式"的决策被第三方商业验证**——行式
   紧凑语言是生成式 UI 的正确形态（token、流式、可读性三赢）。
2. **流式渲染我们免费拥有**：LLM 生成场景 = 逐行把 Tcl 命令喂进
   解释器（`eval` 每行即渲染），无需 OpenUI 那样的增量解析器。
   需在 ROADMAP L4 明确此用法并做 demo。
3. **校验 vs repair**：保持 catalog 严格校验 + 结构化错误回执
   （agent 回路），不修复杂片；UI 原子性已由 op 批次保证。
4. **修改语义**是 OpenUI 未回答而我们必须回答的问题（LLM 反复
   调整 UI 时如何避免全量重生成、丢失视图状态）——见 UI-DSL.md
   §2.6 的 append-only + snapshot 纪律（本次契约补充）。

## 4. 更新（2026-11-16）：React 系生态复调 + Lumino + 组件包

一个月内的生态变化与复调结论（调研方法：WebSearch + 官方文档/
仓库复核，2026-11-16）：

1. **A2UI 1.0 已发布（2026-11）**，§2 表中"若生态聚合"的条件
   **触发**：官方渲染器 React/Angular/Lit + Flutter/SwiftUI/
   Compose/Lynx；catalog.json + 三消息（createSurface /
   updateComponents / updateDataModel）+ `@path` 绑定 + action
   上行——与 ui::* op 协议几乎逐条同构。适配器升级为正式候选
   （backlog）。传输层生态：AG-UI 1.0（CopilotKit，2026-09 稳定，
   STATE_DELTA=JSON-Patch）、MCP Apps（Anthropic×OpenAI 2025-11，
   iframe+postMessage JSON-RPC——反向机会：surface 导出进
   Claude/ChatGPT）。
2. **第五层补齐：壳层/窗口系统层 = Lumino**（JupyterLab 底座，
   v2.5.9，BSD-3，vanilla TS DOM 零依赖）——**React 系生态中唯一
   代码级可直接引入的**；科研事实标准三件套 Lumino/rendermime/
   ipywidgets 与 web shell/渲染器注册表+vegalite mime/ui::model
   分别同构。集成面见 UI-GENUI-PACKS.md §3。
3. **AI Elements**（Vercel）2026-11 底弃用、整体迁移进 shadcn/ui：
   清单已冻结——抄词表不抄代码；ai pack v0 词表锁定自该冻结版
   （UI-GENUI-PACKS.md §7）。
4. 其余要点：Vercel json-render 的 zod catalog/export-to-standalone
   机制可借鉴；Streamdown 三件套（未闭合容错/块级 memo/加固）=
   markdown `-text` 缺口的现成算法；OUI-1（Apache-2.0 扩散模型
   原生输出 OpenUI Lang）="专用模型吐 UI DSL"先例。
5. **落点**：组件包机制（Tk 扩展包类比 + 三级扩展梯子 T1
   spec-embed/T2 megawidget/T3 策展渲染器）成文为
   `docs/UI-GENUI-PACKS.md`（含默认决策 D1-D3 与 M12-M17）。

