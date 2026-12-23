# Iteration 023 — 通用 Harness 查缺补漏编码规划（jcode 借鉴）

状态：核心 crates 已在 `7c19d47` 提交；`crates/app` 可选接入已完成  
日期：2026-12-23  
基线：RustAgent `10b37ef`；jcode `00715d2`

应用记录（2026-12-23）：在 `10b37ef` 上应用补丁；仅 `crates/orch/blackboard/src/board.rs`
末尾的 legacy-intent 测试 hunk 因上下文排版不一致被拒绝，已按补丁内容手工补齐；同时修复补丁的
编译/格式/clippy 问题（详见当次交付说明）。`cargo fmt --all -- --check`、workspace strict clippy、
`cargo test --workspace --no-fail-fast` 均通过。核心底座提交为 `7c19d47`；app 接入见
[023-app-capability-wiring.md](023-app-capability-wiring.md)。

## 0. 范围

TSecBench 只是 RustAgent 的一个评测接入，不是 Harness 的设计中心。本规划只补通用能力；
协议、runner、context、plan、tools 的新增逻辑不得依赖 TSecBench 类型或 `flag` 语义。
TSecBench 可以在通用接口稳定后作为适配器接入，但不作为本规划完成与否的判据。

本规划覆盖上一轮评估中“可借鉴”和“排后面”的全部工作：

1. 目标、验收标准、真实进度与有界续跑；
2. 有依赖的 plan/lane、等待条件和 WIP 上限；
3. 上下文预算、结构化摘要与超限急救；
4. 程序化工具编排和副作用日志；
5. 控制消息/软中断与显式后台任务；
6. 不可被动态工具加载扩大的能力上限；
7. 工具后反馈插件与统一可观测性。

以下内容暂不做，也不在本文排期：TUI/daemon/桌面/移动端、serverless、多 provider 产品面、
Jev/远程记忆召回、人工审批流、默认 3 秒自动后台、embedding/语义 topic-shift 压缩、agentgrep。

## 1. 现有能力与缺口

| 能力 | 当前实现 | 缺口 |
| --- | --- | --- |
| 完成判定 | blackboard 的 `CompletionGuard` 可拒绝模型自报完成；runner 在模型不再调工具时结束 | 目标/验收/进度不是通用协议；单 agent runner 没有可拒绝终态或续跑策略；工具成功与目标前进混在一起 |
| 计划管理 | blackboard 有 Fact/Intent/Hint；`ExplorePool` 自适应并发 | Intent 没有 lane、项间依赖、等待条件；单 agent 没有可复用的 plan；缺少 WIP 上限与原子领取 |
| 上下文压缩 | `crates/context` 有 tiktoken 估算、80% 阈值、保留最近 8 条、artifact 标记 masking、`OnCompactionHook` | 触发不用 provider 实际 usage；默认兜底摘要只截前 120 字；无超限/超大 payload 的应急重试；artifact 识别依赖文本 marker |
| 程序化编排 | `exec_command` 可执行任意 argv；脚本和交互会话可跨调用 | 脚本/运行结果没有统一契约和资源上限；脚本内中间结果只能靠模型自己控制；没有副作用日志 |
| 运行中控制 | `AfterToolHook` 可向工具结果追加文本；blackboard 用 live clue 广播 | 没有类型化 inbox、优先级、去重、TTL、持久化；只能在工具调用时附带，不是通用安全注入点 |
| 长任务 | `session_*` 提供交互式进程；命令同步等待或超时 | 没有 finite job 的状态/等待/取消/输出 artifact 接口；plan 无法表达 `waiting_on` |
| 工具权限 | `ToolFilter` 已有名称/可变性过滤，`FilteredRegistry` 拒绝注册；read_only preset 已有 | 没有作为 agent/session 的不可变能力快照统一挂在所有入口；懒加载元工具与过滤的组合缺少系统测试 |
| 反馈与观测 | loop breaker 用 `AfterToolHook` 注入提醒；有 audit/JSONL | 没有通用工具后反馈插件；进度、续跑、plan、控制消息、job、effect 没有统一事件语义 |

## 2. 设计约束

- **通用层不依赖评测层。** 新 trait/类型只表达 goal、acceptance、progress、plan、job、effect 等领域概念；
  TSecBench、本地 coding profile 等只是使用者。
- **Harness 持有可验证状态，模型只能提议。** 有外部 verifier 时，模型不得自行把验收项标成
  satisfied；没有 verifier 时可以交付，但状态必须是“自述、未外部验证”，不能伪称已验证。
- **一份状态一个来源。** blackboard 的 Intent 就是它的 plan item，不再额外维护一份 todo；
  单 agent 的 plan 用同一 plan 引擎。完成门读同一份验收状态。
- **执行状态与目标状态分离。** `ToolStatus::Success` 只说明工具调用完成；是否推进目标由
  `ProgressUpdate` / verifier 决定。不能把 HTTP 200、exit code 0、一次“提交”调用自动当成进度。
- **先协议与测试，后插件与配置。** 每个增量可单独合入；新增行为由 profile 显式启用，未配置时
  保持现有行为。序列化字段 additive + `serde(default)`，旧会话/黑板可恢复。
- **不夸大安全边界。** 自写脚本的 workbench 不是 OS 沙箱；脚本进程仍有其用户的文件/网络权限。
  桥接调用走正常 policy/registry，但脚本直接执行的动作仍受既有 workspace/OS 权限约束。
- **有限自动行为。** 自动续跑、future-work 自动项、反馈、后台任务都必须有次数/时间/输出上限和停止条件。

## 3. 评审后锁定的实现约定

以下四条属于协议/接口决策，先于具体功能落地；后续工作包不得各自另定义一套。

### 3.1 `MessageOrigin` 与 wire role 分离

- `ChatMessage` 增加 additive 字段 `#[serde(default)] pub origin: MessageOrigin`，枚举为
  `User | Continuation | Control | CompactionSummary`，默认 `User`；所有旧消息因此可读。
- `origin` 只对“模型可见的非 assistant/tool 指令消息”有语义：user 输入是 `User`，
  WP1 的自动续跑是 `Continuation`，WP5 的注入是 `Control`，历史压缩产物是 `CompactionSummary`。
  assistant/tool 消息由 `role` 表达来源，默认 origin 不参与判定，也不能被当成用户指令。
- 内部 `role`、history 顺序、hook/audit 看到的都是真实来源；**只有** provider 的
  `WireMessage::from_protocol` 做投影：除 assistant/tool 外，非 `User` origin 强制映射为 wire
  `user`，并加上由 origin 决定的稳定前缀（`[continuation]` / `[control]` / `[compaction summary]`）。
  初始 system 消息 origin 是默认 `User`，仍是首条 system；不再生成非首条 system。
- `origin` 是 Harness 设置的受信任元数据，模型不能设置；wire 前缀是单向展示，不回读成 origin，
  也不作为安全 taint 边界。工具输出/网页内容仍是不可信数据。
- 持久化保留非默认 origin；provider wire DTO 不序列化该字段。现有 fallback/`OnCompactionHook`
  生成摘要后，由 context 层统一把 origin 标为 `CompactionSummary`，不信任 provider 设置。
- 缓存位置约定：`ProgressSnapshot` 和压缩后的 plan 摘要只放
  `ContextSectionKind::DynamicState`，即排在 `StaticSystem` 与 `WorkspaceRules`（Skills）之后；
  压缩历史产物继续插在 `History` 首位，带 `CompactionSummary`。不要为了“省一层”把动态状态
  挪进静态 section，也不要把 `CompactionSummary` 放进 DynamicState。

### 3.2 不可变能力上限的顺序

WP6 不再排到后面：Step 2 先完成运行时 ceiling，之后才出现 WP1/WP2/WP5/WP4a 的工具面。
复用现有 `ToolFilter`/`FilteredRegistry`，不新建平行权限系统。Step 2 的完成范围是运行时强制：
列工具、取工具、动态注册、`tool_search/load/unload`、子 scope 都受不可变快照约束；
`none`/`read_only` preset 可验证。跨进程 resume/fork 的持久化绑定归入首次引入相应持久化状态的
增量（不把尚未存在的 session 恢复能力冒充成 Step 2 已完成）。

### 3.3 Effect idempotency key

- 不用 `ToolCallId`：模型重连/重试会生成新的 call id。也不含 turn id、attempt 序号或时间戳。
- 在 `Tool` trait 上新增同步默认方法
  `fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String>`。
  `Pure` 返回 `None`；`Idempotent` 默认也返回 `None`（允许安全重放）；
  `SideEffecting` 默认返回 domain-separated SHA-256，输入是
  `(session_id, canonical tool name, canonical args)`，其中 canonical JSON 对象键排序、数组保序、
  数值按 serde_json 语义规范化，哈希编码跨平台稳定。实现可以由具体工具覆盖成业务键。
- `SideEffecting` 不允许返回 `None`（视为工具分类/实现不契约，而不是“关掉保护”）；允许的覆盖
  必须仍然稳定、跨进程可复算。业务键例如已发送消息的 client message id、外部订单号，
  不能包含随机数/新的 call id。
- 默认键把同一 session 中同工具、同参数视为同一逻辑 effect。工具的语义如果允许“有意重复执行
  完全相同的调用”，必须覆盖成调用方提供的业务键或明确的新 operation id；否则按重复处理。
  这个后果写进工具契约和测试，不能靠“Completed 就永远重放”偷偷扩展语义。
- 同一 key：
  - `Completed`：返回已记录的有界结果，不再执行（覆盖“已执行但响应没送达”的情况）；
  - `Dispatched`/`Unknown`：拒绝自动执行并返回需对账的 effect id；
  - `Failed`：是否允许再次尝试由工具声明；不允许时按无进展错误返回。
- `Prepared` 必须在真正发起 side effect 前落盘；存储键、参数 hash 与结果摘要，不存未脱敏参数原文。

### 3.4 动态状态与历史压缩的缓存分层

- `StaticSystem`、`WorkspaceRules` 形成稳定前缀。`ProgressSnapshot`、ready/等待 plan 摘要等易变状态
  只进 `DynamicState`，并由 context 层排在两者之后；section label 保持稳定，变化只发生在内容。
- 历史压缩产物继续在 `History[0]`，origin 为 `CompactionSummary`；它不移动进 system/dynamic 区。
- Step 1 就加缓存前缀回归测试：只改 DynamicState 时，wire 请求中 StaticSystem/WorkspaceRules 的
  字节前缀不变；加摘要后后续历史保持顺序，只有摘要位于历史开头。

## 4. 工作包

### WP1 — Goal、验收标准与 outcome-aware 执行循环

**新增 `crates/goal`（`harness-goal`）**，只依赖 protocol，提供纯逻辑与策略；不依赖 runner/blackboard/provider。

核心类型：

- `GoalSpec { id, statement, acceptance: Vec<AcceptanceCriterion> }`；
- `AcceptanceCriterion { id, description, verification: Required | Optional }`；
- `AcceptanceStatus { Unknown, InProgress, Satisfied(evidence), Failed(reason), Waived(reason) }`；
  `Waived` 只能由显式策略/调用者给出，不能由模型自行填写；
- `ProgressUpdate { goal_id, criterion_id: Option, kind: Advanced | Stalled | Waiting, evidence }`；
- `ProgressSnapshot`：各验收项状态、最近一次真实前进、连续无进展计数、等待条件；
- `GoalVerifier` trait：由插件/适配器实现的外部检查；
- `ContinuationPolicy` trait：返回 `Stop | Continue(reminder) | Wait(reason)`。

协议与 runner 改动：

1. `ToolOutput` 增加可选的 `Vec<ProgressUpdate>`（或等价的非文本执行报告，序列化时为空则省略）；
   工具先声明“我观察到什么”，不把进度判断塞进输出文本。没有声明的工具默认为未知。
2. `AfterToolHook` 的 `ToolResultContext` 可读到本轮进度变化；进度与文本解耦。
3. `GoalTracker` 以 scope/session capability 提供；runner 每轮汇总工具结果和 verifier 结果，把当前
   `ProgressSnapshot` 提供给续跑策略，并只作为 `ContextSectionKind::DynamicState` 注入
   （见 3.1/3.4）。
4. runner 在“模型给出最终回复且无工具调用”之前询问续跑策略：
   - `Continue` 时追加一条 **origin=`Continuation`** 的内部消息，并记录 audit/provenance；
     内部 role/来源不是用户；只有 provider wire 层把它投影成带 `[continuation]` 前缀的 user；
   - `Wait` 时不循环，登记等待条件；条件满足后由下一轮恢复；
   - `Stop` 走正常完成路径。
5. 两种独立停止条件，不能混为一谈：
   - 自动续跑连续两次都没有产生工具调用 → 停止本次自动续跑（借鉴 jcode 的硬上限）；
   - 额外有“已调工具但验收/证据没有前进”的 stall 计数；阈值按 profile 配置，达到阈值时注入
     pivot 提示或按策略停止。任何经 verifier/工具确认的 `Advanced` 都会重置它。
6. 完成门：有 verifier 的验收项必须 satisfied；模型自称完成但 verifier 不通过时，带原因回到
   Continue/失败路径，不得静默接受。默认策略关闭自动续跑，保持向后兼容。

**适配方向**

- blackboard 保留现有 `CompletionGuard` 的最终硬门；增加通用进度事件桥接，不再把
  “工具返回成功”当作事实进展。`CompletionGuard` 的取证/预算扩展仍可保留为适配器扩展。
- 单 agent 通过 `GoalTracker` + `ContinuationPolicy` 获得同样的终态拒绝/续跑能力。
- 不修改 TSecBench 的计分或提交规则；以后用适配器把平台确认映射成 `ProgressUpdate`。

**测试**

- 工具 `Success` 但 `Stalled` 不计为前进；`Error` 但 verifier 确认状态已改变时可以计为前进；
- verifier 拒绝 `complete` 时不会结束；verifier 缺失时状态明确为自述未验证；
- `Wait` 不被 no-progress 停止；连续两次无工具自动续跑后停止；真实 `Advanced` 重置 stall；
- `Continuation` 内部来源可审计；wire 上只出现一条带前缀的 user，不出现非首条 system；
  动态状态变化不改变 StaticSystem/WorkspaceRules 的缓存前缀；
- 旧 profile 不启用续跑时行为不变；取消/恢复后计数与 provenance 正确。

**完成标准**：fake provider/tools 的通用集成测试覆盖上述路径；核心 crate 不出现任何评测类型。

### WP2 — 通用 Plan：lane、依赖、等待条件、有界 future work

**新增 `crates/plan`（`harness-plan`）**，纯状态机 + scheduler，不直接执行任务。

模型：

- `PlanItem { id, key, title, description, phase, lane, status, priority, after: Vec<ItemId>,
  waiting_on: Option<WaitCondition>, owner: Option<AgentId>, lease_expires_at }`；
- 活跃状态只有 `Pending | InProgress | Completed`；放弃/取消移除活跃项，并在独立历史中记录
  原项、原因、时间、操作者；
- `WaitCondition::Job(JobId) | ChildTask(AgentId) | Signal(WaitSignalId)`；等待是未完成项上的条件，
  不是状态。等待解除后该项自动恢复 ready；
- `ready(now)`：所有 `after` 都已完成、无未满足等待、未超过全局与 per-lane WIP、lease 可用；
- 依赖只允许指向更早/已存在项，禁止环；取消或失败的前置不满足依赖；
- key/title 在 plan 内唯一，更新按稳定 id 或 key，不重新生成 id。

实现切片：

1. 纯逻辑与验证：依赖图、ready 集、取消历史、WIP、lease 过期；
2. 存储：`PlanStore` trait + SQLite 实现（原子 claim/lease/promotion），JSONL 只写审计事件；
   in-memory 实现用于单元测试；
3. 工具面：`plan_update` / `plan_read`（名称实施时定）供单 agent 使用；模型可增/改/完成/取消项，
   但不能绕过 scheduler 的 WIP 与依赖。读回给模型的是压缩后的 ready/blocked 摘要，不是整表；
4. blackboard 接入：给 Intent 增加同一组 plan 元数据，由 plan scheduler 决定领取顺序；不另建 todo
   列表。保留 Fact/Intent/Hint 语义和 `ExplorePool` 的并发自适应，WIP 是额外上限；
5. future work：一个 goal 的验收尚未满足或刚完成一个阶段时，可要求一次结构化 gap 列表：
   `requested | necessary | related | optional`。只有前两类/相关可自动转为新项；同一 goal 自动扩展
   最多两轮，重名不重开，`optional` 只留注记。所有项完成后但目标未交付，不能仅凭空清单结束。

**测试**

- 两个 lane 可并行、lane 内依赖串行；`after` 只等指定项，不等整个 phase；
- 取消的前置不算完成；环、悬空 id、重复 key、越权完成被拒绝；
- 两个并发 claimant 只能有一个成功；lease 过期可回收；WIP 满时 ready 为空；
- `waiting_on(Job)` 完成后 promoted；等待中的 lane 不妨碍无关 lane；
- board 持久化迁移：旧 Intent 无元数据时仍是合法的平铺项；取消历史可恢复；
- 自动 future-work 不超过两轮，optional 不变成待办，达到上限后保留注记。

**依赖**：WP1 提供验收/状态；WP5 提供 Job 完成事件。WP2 的纯模型可先独立开发。

### WP3 — Context：真实预算、结构化压缩、超限应急

改动集中在 `crates/protocol`（context 合约）、`crates/context`、`crates/provider`、`crates/runner/react`。

1. **预算来源**
   - `ContextConfig` 增加显式 `model_context_window`（或等价的 model 元数据）；实际预算 =
     `min(configured ceiling, model window)`。provider 目录/配置只补这一个元数据，不做 provider 矩阵。
   - `ContextAssembleRequest`（或新 input 结构）带最近一次 provider 报告的 `TokenUsage`。
     触发用 provider 观测值，没有时用 tiktoken 估算；明确记录本次依据。
   - 默认阈值保持可配置，提供 80% 软触发、95% 硬触发两级；达到硬阈值不能只返回仍然超限的请求。
2. **结构化摘要**
   - 用真正的 summarizer 实现 `OnCompactionHook`（可由配置选择模型），超时/失败时回退；
   - summary 模板面向通用任务：目标与验收、已确认事实/证据引用、已做决策、改动文件/artifact、
     已完成与剩余 plan 项、失败尝试与原因、未决问题、下一步；
   - 摘要是状态导向的，不是每条消息截前 N 字；同时保留最近窗口原文；
   - 摘要消息由 context 层标记 `origin=CompactionSummary` 并插在 `History[0]`；
     进度/plan 动态摘要只用 `DynamicState`，位置规则见 3.4；
   - cutoff 不拆开 `assistant(tool_calls)` 与后续 tool results，且不把同一批并行调用的结果拆散。
3. **结构化 artifact 引用**
   - 用消息/工具的 out-of-band artifact 引用做 masking，不再依赖 content 里
     `full output saved to ...` 的反向解析；对没有 artifact 的超大 tool 输出也能按字节截断。
4. **应急链路**
   - provider 错误增加可分类的 kind（至少 context-limit、payload-too-large、transient），
     不再只靠字符串匹配；
   - 遇到 context-limit/payload-too-large：先截断最旧的工具结果/内联大内容 → 再做硬压缩 →
     用同一逻辑请求重试一次；仍失败则返回原始可诊断错误，不无限重试。该路径无额外模型摘要调用也可工作。
   - 失败/重试受既有取消、预算和重试次数约束；日志不记录完整 prompt。
5. **观测**
   - 每次触发记录 trigger、估算/实际 pre/post tokens、dropped messages、summary 字节数、
     耗时与结果。保留现有 `ContextCompacted` 事件的兼容字段，新增字段 additive。

**测试**

- provider usage 很高但本地估算低时仍触发；无 usage 时估算触发；
- 摘要跨 tool-call 组不切割；并行 tool results 配对完整；摘要失败会 fallback 且不丢近期消息；
- 摘要位置和 origin 正确；DynamicState 变化不影响静态/wire 前缀；
- 连续两次压缩后仍超限时走硬截断；context-limit 只重试一次且不会无限循环；
- 无 artifact marker 的大输出仍可被 mask；有 artifact 时内容可由路径读取；
- 旧序列化/旧事件可反序列化，`ContextBudget` 字段兼容。

### WP4 — 程序化编排（workbench）与副作用日志

#### WP4a — `crates/tools/workbench`（新垂直工具集）

借鉴 jcode 的“脚本内完成多步、只返回小结果、资源有界”，但不用 QuickJS，也不宣称沙箱。
脚本语言用现有解释器适配器（首版至少 Python；Node 为可选适配器），由 profile 配置允许的
interpreter 与参数，外部命令直执、不经 shell。

1. **运行契约**：`workbench_run` 接受内联 `source` 或已保存 `script_id`、`argv`、`timeout`、
   `max_output_bytes`、可选 `result_schema`；返回 `{exit_code, result?, output_artifact,
   output_excerpt, timed_out, truncated}`。脚本输出约定最后为一个小 JSON；非 JSON/大输出只进 artifact。
   超时/取消会终止整个进程组。
2. **工作区与生命周期**：脚本按 session/workspace 命名保存，带 hash/版本；同名更新产生新 revision，
   不覆盖历史证据；清理跟随 scope，输出进现有 artifact 机制。
3. **脚本→Harness 桥（第二阶段）**：一次性回环地址 + 随机 token 的 JSON-RPC，子进程通过 Python/Node
   shim 调 `host.call_tool(name,args)`；每次子调用仍走同一 ToolRegistry/policy/AfterToolHook/audit，
   不能绕过 WP6 能力上限。只暴露允许的只读/幂等工具，默认禁止 workbench 嵌套（depth=1）。
   限制：墙钟、最大子调用次数、单次子调用上限、日志/返回值字节；调用结果不进 transcript。
4. **回执**：子调用返回 call id/effect id；若 bridge/脚本中断，不自动重跑脚本。错误里标明
   “可能已有副作用，先检查 job/effect 状态”。

**明确不是沙箱**：脚本有自身文件/网络权限；外层 policy 只拦桥接调用。若要隔离，另立项 OS sandbox。

**测试**

- 超时杀进程组、输出截断/artifact、错误退出、取消；
- 脚本复用/新 revision、路径不可越界、不允许 shell 拼接；
- 桥只允许 grant 的工具；policy deny 在子调用上生效；深度=1；超过调用/字节上限立即失败；
- bridge 断开后不自动重放；stdout 大日志不进入 history，只返回摘要；
- Windows 与 Linux 的 loopback/shim 至少各一条集成测试。

#### WP4b — 副作用日志和单所有权

在 protocol 增加 `EffectClass { Pure, Idempotent, SideEffecting }`（名字可调；read-only 工具默认
`Pure`，其余需显式分类，未知按保守处理）与 `EffectId`。在工具执行外包一层注册表/运行器逻辑，
写入 SQLite 的 effect journal，JSONL 记审计。

`IdempotencyKey` 生成与覆盖规则按 3.3 执行：不使用 `ToolCallId`；在 `Tool` trait 增加
`idempotency_key(&ToolInvocation) -> Option<String>` 默认方法；具体工具的业务键覆盖必须
跨进程稳定、重连后可复算。重复相同调用的有意语义靠业务键区分，不靠放宽 Unknown 保护。

状态机：`Prepared → Dispatched → Completed | Failed`；如果进程在 Dispatched 后丢失，恢复为
`Unknown`。`Prepared` 必须在真正发起副作用前持久化，`Completed` 只存有界结果/摘要与 artifact 引用。

- 同一 key 的新调用：`Completed` 返回已记录结果；`Dispatched/Unknown` 拒绝自动重跑并返回
  effect id 供对账；`Failed` 是否可重试由工具分类决定。`SideEffecting` 不允许用 `None` 关闭保护。
- 同一非幂等 effect 同时只允许一个 owner/lease；所有权变更需显式释放/接管。
- 参数只存 hash + 必要字段，结果遵守既有脱敏/截断；不把原始凭据写进日志。
- hook/policy 仍可在执行前拒绝；取消若发生在 Dispatched 后同样记为 Unknown，不假设没发生。
- TSecBench 的 hint 单所有权已是一个局部实现；本项完成后适配器改用通用机制，不引入评测特例。

**测试**

- 在 dispatch 前、dispatch 后、完成前注入故障，恢复后的状态正确；
- Completed 重试不重复执行；Unknown 不重放；并发两个 owner 只有一个成功；
- 同参数跨进程/重连生成同一 key；换 call id 仍命中；同参数有意重复须得到不同业务键；
  canonical JSON 键序/数值/Unicode 不改变 key；业务键覆盖有专门测试；
- Pure 工具不写日志；SideEffecting 按配置生效；结果截断/脱敏；
- SQLite 事务/重启恢复；旧运行路径在未启用时行为不变。

### WP5 — 控制消息 inbox 与显式后台 Job

#### 控制消息

在 protocol/runner 增加 `ControlMessage { id, source: User | Orchestrator | Background | System,
priority, content, dedupe_key, created_at, expires_at }` 和 `SessionInbox`（由 scope/session capability 持有）。

安全注入点：

- 一个工具批次的所有 assistant tool calls 与 tool results 都入 history 之后、下一次模型调用之前；
- 不在 provider streaming 中注入；不把一个 tool_call 与其 result 拆开。V1 不实现“中途跳过同批剩余
  tool calls”的 urgent 语义；取消仍走现有 cancellation。
- 合并/去重：同 `dedupe_key` 只保留最新未过期项；按优先级取有界数量；过期丢弃；注入带
  `origin=Control`；内部来源/审计保留 `Control`，wire 层才映射成带 `[control]` 前缀的 user，
  不伪造用户 authored 消息（见 3.1）。
- 来源：dispatcher（进度、hint、预算、pivot、plan 更新）、job 完成、用户/未来前端。消息存
  StateStore/session 状态，取消或重连后保留到 TTL；只在配置启用时工作。
- 用注入结果驱动 WP1 的续跑/停止，而不是每轮无脑追加提醒。

**测试**：只能在安全点注入；不拆 tool 配对；dedupe/TTL/priority/上限；取消/恢复不丢失未过期消息；
未启用时零变化；循环注入不会无限扩大 context。

#### 显式后台 Job

新增一个通用 `jobs` 能力（放现有 `crates/tools/local` 或独立 `crates/tools/jobs`，实施时按依赖选）：

- `job_start`（或 `exec_command` 的显式 `run_in_background`）返回 `JobId`；可选参数与前台相同；
- `job_status/list/wait/cancel`；wait 本身不自动转后台；状态含 queued/running/completed/failed/cancelled/
  lost；输出有界 + artifact；exit code 与 signal 分开；
- Job 归属 session/scope，取消 token 级联；scope 结束按策略杀掉或保留可查询结果，不泄露到别的
  session；有限资源上限；
- 完成事件进入 JobStore/inbox，并解除 WP2 的 `waiting_on(Job)`。
- **只做显式后台/手动转后台，不做默认 3 秒自动 handoff**，不改变 `exec_command` 当前默认同步行为。
- 与已有 `session_*` 分工：PTY/交互式调试继续用 session；有限长命令/扫描/构建用 job。

**测试**：启动/等待/取消/超时；输出 artifact；scope 结束清理；并行 job 互不串输出；
`waiting_on` 自动恢复；恢复 session 后状态可查询或明确 lost；Windows/Linux 进程组测试。

### WP6 — 不可变的能力上限（复用现有 ToolFilter）

不重新造 `ToolFilter`，把它从“存在但仅测试/局部使用”提升为所有 agent/session 的强制入口：

- 创建 agent/session 时计算不可变 `ToolCapability`（allow/deny 名称、允许的 mutability，preset
  `read_only`/`none`），挂在 scope；`ToolRegistry` 给模型的列举和调用都经过它；
- 新子 agent 只能继承并收窄；后续 `register`、`filtered` 合并、`tool_search`/`tool_load`/
  `tool_unload` 都不能扩大；`none` 时即使动态工具注册也不可见、不可调用；
- policy hook 仍做调用前规则检查，能力上限做的是“可发现且可调用”的集合，两者不互相替代；
- Step 2 先锁定运行时强制范围；能力快照进入 agent/session 持久化、fork/resume/恢复后保持一致的
  部分在首次引入对应持久化状态时完成并加测试，不把尚未存在的恢复路径算进 Step 2。
- 审计记录越权尝试（不泄露参数秘密）。
- reason 一类的无工具 worker 使用 `none`，而不是靠提示词约束。

本项是 WP4 桥接与角色隔离的前置。测试覆盖 lazy 元工具不能越过 ceiling、子 scope 不能扩权、
filtered 嵌套取交集、注册工具后仍不可见、恢复后保持、`read_only` 不包含执行/网络/写工具。

### WP7 — 工具后反馈插件与统一观测

在现有 `AfterToolHook` 之上增加可选 `harness-feedback` 插件（放新 crate 或 policy 侧，保持依赖向下）：

- profile 配置命令 argv、适用工具名、超时、输出总上限；与现有 hook 有序执行，不改变原工具结果状态；
- 仅在所选工具 `Success` 后运行，fail-open（失败/超时只记审计，不阻断主流程）；大输出进 artifact；
- 向插件传结构化 JSON（session/agent/tool/call id/args/status/artifact/耗时），走 stdin 而非大环境变量；
  输出按 `[post_tool_feedback]` 标记、有总字节上限追加到模型可见结果；
- 默认关闭；不在插件执行中递归触发同一插件。
- 用途是通用 coding 场景的 lint/test/typecheck，不把语言或 TSecBench 规则硬编码进核心。

观测统一到现有 event/audit：

- 新增稳定事件/审计名：`goal.progress`、`goal.continuation`、`goal.completed/rejected`、
  `plan.changed/claimed/cancelled`、`control.injected`、`job.started/finished`、
  `effect.prepared/dispatched/completed/unknown`、`context.compacted/recovered`；
- 每个事件带 correlation id（session/turn/tool call/plan item/job/effect 可串起来的最小集合）；
- 审计记录决策依据与计数，不记录完整 prompt、凭据或工具大输出；token 用估算/实际来源标注；
- 缺字段的旧事件仍能读取；为测试提供确定性的 fake provider/tool/clock。

**测试**：插件只在成功/选定工具触发；超时 fail-open；递归保护；输出上限与 artifact；事件 schema 兼容。

## 5. 实施顺序与合并切分

| 顺序 | 增量 | 依赖 | 规模判断 |
| --- | --- | --- | --- |
| 1 | 协议 ID/事件词汇 + `MessageOrigin`/wire 投影 + fake provider/tool/clock 测试基建 | 无 | 小 |
| 2 | WP6a 不可变工具能力上限（运行时强制，复用 `ToolFilter`） | 1 | 小 |
| 3 | WP1 Goal/progress/continuation 的协议、纯策略、runner 接线 | 1、2 | 中 |
| 4 | WP2 plan 纯模型/scheduler + 单 agent 工具 + blackboard 接入 | 2、3；Job 等待接第 7 步 | 中到大 |
| 5 | WP3 context 预算/摘要/应急；动态状态固定进 `DynamicState` | 1 | 中 |
| 6 | WP5 控制 inbox 接入 runner | 2、3 | 中 |
| 7 | WP5 显式 jobs；接上 WP2 `waiting_on` 与 inbox | 2、3、4、6 | 中 |
| 8 | WP4a workbench 运行契约；然后脚本→Harness 桥 | 2、7 | 中到大 |
| 9 | WP4b effect journal；按 3.3 给非幂等工具显式分类/业务键 | 2、8；部分可与 8 并行 | 中 |
| 10 | WP7 feedback 插件 + 事件发射补齐/文档 | 3–9 | 小到中 |

每一项单独提交/评审，不要求一个分支完成全部。每项须通过 `cargo fmt --all -- --check`、
`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
优先补协议/集成测试；不能用“TSecBench 分数变化”替代通用行为验收。

### Step 1 的确定范围（先做这一项）

**包含**

1. `protocol` 的 ID 与 correlation 词汇：`GoalId`、`PlanItemId`、`JobId`、`ControlMessageId`、
   `EffectId`、`WaitSignalId`；共享的 event/audit 名称与最小 correlation 字段。运行时不发射尚未
   实现功能的业务事件，payload 随对应 WP 补齐，避免先写空壳。新增最小 `Clock` trait 与系统时钟
   实现供后续业务时间注入；不批量改造现有时间调用点。
2. `MessageOrigin` + `ChatMessage.origin`（additive/default）与 `continuation`/`control`/
   `compaction_summary` 构造器；旧消息反序列化为 `User`。
3. 唯一 wire 投影点：`provider` 的 `WireMessage::from_protocol` 按 3.1 将相关内部 origin 投影成
   user + 稳定前缀，保证不产生非首条 system；`origin` 不进 wire JSON。
4. 现有 fallback 和 `OnCompactionHook` 的摘要产物统一标 `CompactionSummary`；仅元数据，不改压缩
   算法/阈值。新增 section 位置/缓存前缀回归测试（3.4）。
5. 新增测试专用 `crates/testing`（`harness-testing`，`publish=false`）：脚本化 provider
   （响应/usage/错误/取消/请求记录）、可编排 Tool（Success/Error/进度/阻塞/取消）、可手动推进的
   Clock，以及确定性的 session/kernel 测试辅助。实际超时用暂停的 tokio time；`Clock` 只服务新逻辑的
   业务时间，不借 Step 1 重写现有 `Instant::now`/`now_unix_ms` 的所有调用点。
6. 兼容与回归：旧消息、旧 profile、现有 runner/blackboard 测试全通过；测试验证 DynamicState
   变化不改 wire 的静态前缀，摘要位于 History 首位。

**不包含**

- 不实现续跑策略、`GoalTracker`、进度上报或 goal 工具（Step 3）。
- 不实现 plan/lane/依赖、后台 job、控制 inbox、workbench、effect journal（后续步骤）。
- 不改 compaction 的算法、预算来源或 provider usage 触发（Step 5/WP3）。
- 不改能力上限运行时代码；Step 2 用现成 `ToolFilter` 做强制入口。
- 不改 TSecBench 的 driver/tool/分数逻辑，不新增 profile 默认启用项，不新增生产依赖（测试 crate 仅 dev）。

**Step 1 完成判据**

- 协议/序列化单测：origin 默认、非默认持久化、`origin` 不出现在 wire JSON；Continuation/Control/
  CompactionSummary 经 provider 后分别是带稳定标记的 user，内部 role/origin/order 不变；构造一个
  非首条 system 原生角色+非 User origin 的消息，wire 结果仍是合法 user。
- 统一处理 ChatMessage 构造点；不靠字符串 marker 反推 origin。
- `harness-testing` 至少被一个新的协议/provider 回归测试使用，API 不依赖 TSecBench。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace` 通过。

## 6. 风险与控制

- **状态源分裂**：Intent 与 plan 双写会不一致。WP2 明确 Intent 使用 plan 元数据，禁止第二份列表；
  migration 测试保护旧 board。
- **自动续跑烧预算**：默认关闭；两次无工具硬停；stall 另有阈值；等待不计 stall；每个策略决策有上限与审计。
- **压缩摘要丢关键证据**：摘要只做有界状态，不代替证据原文；artifact/fact id 仍可回读；summary 生成失败
  不阻塞急救路径。
- **workbench 成为绕过 policy 的洞**：它不是沙箱；桥接子调用必须走 registry 且受 WP6 能力上限；
  `exec_command` 原本就有同等 OS 权限。文档和工具描述必须明确这一点。
- **副作用误重放**：Prepared 先落盘、Completed 才允许返回旧结果；Unknown 必须人工/上层对账，
  不能“没看到结果就重试”。日志只存摘要/引用。
- **后台任务泄漏**：Job 归属 scope，级联取消与进程组终止；wait 不触发新的后台化；默认同步行为不变。
- **上下文注入膨胀**：inbox 去重/TTL/条数上限；反馈总字节上限；不记录模型不可见的重复提醒。

## 7. 全计划完成定义

- 不依赖 TSecBench 的集成测试证明：工具成功不等于目标前进；可拒绝伪完成；有界续跑；计划有依赖与等待；
  上下文超限可恢复；控制消息只在安全点注入；job 可等待/取消；非幂等调用不会因断线重复；
  动态工具加载不能越过能力上限；反馈插件失败不阻断主流程。
- 现有测试与本地/评测 adapter 的编译、行为保持通过；旧会话/黑板能迁移或原样运行。
- 新能力默认关闭/显式开启，并有对应配置文档与审计字段；没有新增依赖评测领域的核心代码。
