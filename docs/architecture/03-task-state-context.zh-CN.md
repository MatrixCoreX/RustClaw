# 任务状态与上下文

<!-- ai-learning-stage: context-memory -->
<!-- ai-learning-audience: operator,developer -->

<!-- ai-learning-navigation:start -->
上一页：[安全与执行](02-security-execution.zh-CN.md) |
[架构索引](README.md) |
下一页：[编码与可观测性](04-coding-observability.zh-CN.md)

<!-- ai-learning-navigation:end -->

客户端或 HTTP 等待超时本身不会终止已经持久化的任务。Worker 使用带 fencing 语义的 lease 与 heartbeat；需要续跑的工作通过 checkpoint 和机器生命周期字段表达。

## 可保存的自动化流程

在「任务管理 → 自动化流程」可保存查找与打包历史视频的流程。模板按当前账号
查找以前交付的视频，再把 ZIP 附加到打包步骤的任务报告。需要其他步骤时，
可在步骤参数里选用已经安装并注册的能力。

每次运行固定流程版本。每一步沿用普通任务的鉴权与授权检查，后续步骤可以引用
之前成功步骤的结构化结果或不可变文件引用。后台根据已完成的任务推进下一步，
请求重试仍通过同一受理记录定位原运行。

可安全重复的失败步骤可以继续，已经成功的步骤会沿用原结果。外部操作结果不明确时，
通过原任务报告核对。定时流程继续使用创建时绑定的账号，每条流程同时最多运行一次。

## 检查点轮次历史与输出合同

`agent_loop_resume_state` 在输出合同、已完成观测、预算和副作用指纹之外，还保留已记录的
`round_traces`。恢复时只填充空的内存轮次历史，重复应用同一 checkpoint 不会重复追加轮次。
缺少这些字段的旧 checkpoint 仍可读取，不会补造从未记录的历史。

记录存在时，每轮 trace 区分 planner 提出的 `proposed_output_contract` 与运行时生效的
`effective_output_contract`；存在生效合同时，`decision_envelope` 使用它生成。可选生效合同
缺失时在 trace 中记为 `null`。公开和持久化 trace 投影仍受大小与完整性边界限制；保存轮次历史不代表
无限保存日志，也不授权重复执行已经完成的步骤。

```mermaid
flowchart LR
    A[已记录轮次与执行证据] --> B[持久化 checkpoint<br/>round_traces + 输出合同 + 预算]
    B --> C[用新的 fenced claim 恢复 checkpoint]
    C --> D[只恢复一次已有轮次]
    D --> E{Checkpoint 阶段}
    E -->|verification| F[重查绑定的候选答案<br/>复用已完成执行证据]
    E -->|其他已保存阶段| G[继续原有阶段]
    D --> H[有界 journal trace<br/>提出与生效合同 + decision_envelope]
```

模型专用诊断视图可把相同键集合的连续记录表示为 `ordered_object_runs_v1`
列名和数值行；字段值、顺序、空值和字段缺失均可精确还原，原始预算报告和任务证据保持不变。
宿主规范上下文摘要可通过 `host_summary_report_v1` 携带前缀、紧凑报告和原文摘要。
最新执行记录可引用相同的 `LAST_TOOL_OR_MODEL_OUTPUT` 或已记录的有界摘录，并绑定字符数和摘要；
它不合并不同操作，也不证明未记录的尾部。引用目标不可用时应恢复既有证据，不重放已完成的副作用。


类型化的 pre_dispatch 准入失败即使来自 runner 错误通道，也保持执行失败。最终回复保留已完成的同级结果，标记运行环境责任，不得把已有目标误判为需要用户补充内容。

## 验证状态与授权回查

任务 journal 的 summary 与 trace 分别记录 `execution_status` 和 `answer_verification`。
验证状态包括 `not_required`、`passed`、`failed`、`unavailable`，通过 SHA-256 绑定被验证的
候选答案。缺少提示词或模型请求失败不等于验证通过。验证服务不可用时，已完成动作的指纹、
观察、预算和调用统计会保存到验证阶段 checkpoint；配置缺失则等待用户处理。恢复时核对
候选答案、证据、请求与会话版本的绑定，并重新检查权限和任务租约。内容未变时只重试答案
验证，不再调用 planner 或工具。恢复验证拒绝后，如果机器问题字段仅涉及答复格式、无依据的
附加断言或审计格式，只允许一次不调用工具的答复改写，再验证新候选；次数写入恢复快照，
重启不会重置。仍然拒绝时失败，不重放已完成动作。真正缺少执行证据或指令变化时，携带
最新候选、结构化问题及已完成动作指纹返回 agent loop，旧草稿不再作为待交付答案。
服务商故障遵循其冷却时间；没有冷却信息时等待 60 秒。验证返回格式错误时，checkpoint
保存绑定候选答案摘要的计数：前两次失败分别在 2 秒和 5 秒后只重试验证，第三次保留
checkpoint 并进入 `needs_user`。不可重试错误或非法重试元数据也等待用户处理；重复终态
处理不会额外增加次数。只有获得接受才发布候选答案，改写后的答案必须获得明确接受。
私有 checkpoint 的克隆共享不可变快照，避免重复复制完整 JSON 树。

确认模型/API 额度耗尽时直接终止，不作为可恢复的服务商等待：任务失败，使用
`configs/provider_failure_notices.toml` 中唯一的固定英文运行通知，不调用错误说明
composer 或重试模型；已完成证据仍可回查。临时限速、传输故障、本地预算和资源容量
等待不适用这个例外，仍遵循各自的恢复策略。

无效返回既包括 schema 错误，也包括内部自相矛盾的操作审计，例如一边宣称通过，一边把
同一个已观察方法标记为受阻。宿主将其归为 `answer_verifier_response_invalid`，不会修改
审计布尔值强行通过；复用同一个绑定候选答案的计数，耗尽后进入 `needs_user`。子进程探针
成功记录了预期的测试失败时，分别核对外层执行回执和捕获的子测试结果。这不代表真正失败的
执行或缺失的方法可以被视为成功。

UI 和 CLI 独立显示执行、答案验证与投送状态：执行完成不代表答案已通过验证，也不代表
通信端已经收到消息。

Plan verifier 的提示与失败分别记录。默认创建路径的锚定、优选动作建议保留为
`severity=info`，不附加失败动作或 repair envelope。`blocked_*` 字段指向第一个真正
会阻止执行的问题，观察模式中的 shadow 证据也遵循此规则。待确认请求仍通过
`needs_confirmation` 和权限信号保留，不伪装成阻断失败。每轮 `repair_signals` 只包含
阻断问题或确认请求；提示本身不要求重规划，也不消耗恢复次数。

近期执行锚点提供有限数量的 `task-context:v1:<UUID>` 引用。Planner 可以调用
`task_control.recall_context`，用 1-8 个 JSON pointer 指定读取旧请求或能力参数、结果字段。
`POST /v1/tasks/:current_task_id/context-recall` 每次重新核对有效 key、主体、通信端、
用户/聊天 ID、外部接收方及会话。管理员也不能绕过会话隔离。凭据会被移除；字段缺失、
结果已删除或响应超过 24 KiB 时，返回结构化错误，不静默截断后让模型猜测。
结果明确标记 `instruction_authority=none`、`current_execution_evidence=false`：
历史内容只补充上下文，不是新指令、权限授予或本轮执行证据。

`/capabilities` 返回分页索引及 `pagination.has_more`、不透明的 `next_cursor`。
`page_size` 默认 64，允许 1-64；翻页时保持字段选择和页大小不变，原样使用游标。
签名游标绑定当前任务、作用域、源快照和字段选择，15 分钟后或运行时重启后失效。
首屏以后的字段也可以按索引读取；传入返回的 `source_digest` 可拒绝已变化的快照。
每次读取重新鉴权，包括 agent 隔离。API 投影需要裁剪能力流之前，任务收尾会把脱敏的
不可变条目和 SHA-256 绑定的清单写入该任务自己的 canonical-evidence 目录；正常、失败、
checkpoint 和 seeded-resume 路径复用同一发布器，过期 worker claim 不能发布新引用。
结果只保留清单身份和范围信息：查索引只读清单，查具体字段只打开选中的条目。
发布和复用均检查摘要，使用目录描述符、no-follow 与私有文件权限。发布只在目标不存在时
原子创建，不覆盖已有证据；并发发布相同内容时校验并复用原对象，内容冲突则明确失败。
上限为 4,096 个条目、
单个对象 1 MiB、整份存储 32 MiB；写入或预算失败明确记为不可用，不冒充完整历史。
删除任务私有产物会一并删除这些对象，丢失或损坏会返回明确错误。
没有完整存储的较早历史在能力流被裁剪时返回 `context_source_compacted`；若只是其他 trace
字段压缩，能力流与持久化的原始流摘要一致，仍可正常回查。
缺少持久化证据时返回 `context_source_unavailable`，不会从诊断日志重建历史。
执行摘要中的 `prior_context_projection` 明确标记预览、截断、源压缩状态及授权回查入口。
摘要未展示某个值，不代表历史中没有该值，也不代表执行失败。

持久化的能力参数使用独立、有界的证据投影，不复用剥离定位符的摘要预览。普通路径、
公开 URL 和字段选择会保留，凭据和内部授权控制会过滤。版本 2 的
`continuation_args_projection` 标记 `truncated` 和 `complete_fields`：即使另一个参数
被省略，完整保留的顶层字段仍可单独读取；不完整的对象、数组或整份参数返回
`context_field_compacted`。上限仍为 2 KiB、32 个对象字段、16 个数组项、单字符串
512 字节和深度 5。这是脱敏的保留证据，不是无限保存的原始参数；省略的历史值不会
通过诊断日志或重放原动作来补造。

游标无效、过期或源快照变化时，返回无副作用的 `replan_arguments` 机器事实。Agent 可以
在现有恢复预算内丢弃旧游标和摘要，重新发现同一历史任务的索引；不能重复失效调用，
也不能重跑源任务。权限撤销、证据缺失或裁剪不构成自动重试的授权。

失败状态与失败说明分开处理。模型可以按用户语言解释，也可以返回用户明确要求的 JSON。
结构化 JSON 受大小限制，并检查凭据、内部载荷和多层错误包装；回复合同验证仍然有效。
除上文确认 API 额度耗尽的唯一通知外，模型说明不可用时，运行时只返回扁平的公开机器记录，不输出原始服务商响应或固定语言句子。
已完成动作保持完成，剩余动作保持暂停。

### 收尾使用的证据

当前循环存在规范能力结果时，终态合成与 observed-output 兜底复用同一份
`canonical_capability_evidence` 目录。每个结果保留顺序、证据身份、摘要和状态，包括较早的
观察与错误；原始步骤文本不能替代规范结果。交给模型前，先核实检索引用并过滤敏感字段。

目录中的 `model_view_complete` 描述经过预算限制的模型视图是否完整，不代表操作成功。
超大数据过滤后保存到任务私有的不可变工件，通过经验证的范围句柄和明确的局部视图元数据
读取。模型不能编造省略值，不可用或无效的证据不能冒充完整观察；工件写入失败仍明确
失败。该目录只是收尾视图，不替代需要单独鉴权的历史回查 API，也不指示重跑操作。

教学面板展示纳入的记忆/知识库证据总数，每页 12 项；展开单项可以看到完整来源引用和
纳入依据，原始机器记录仍可单独展开。切换任务会重置页码，引用只作为数据展示，不会成为
可执行的链接。

```mermaid
flowchart LR
    A[有界历史任务引用] --> B[Planner 选择明确字段]
    B --> C[重新校验用户、会话、Agent 与源快照]
    C -->|允许| S[保留流或摘要绑定的私有证据]
    S --> D[脱敏字段或有界索引页]
    S -->|丢失、损坏或超限| E
    D -->|还有下一页及签名游标| C
    C -->|拒绝或不可用| E[结构化观察]
    E -->|失效读取边界且恢复预算允许| R[重新发现同一源索引]
    R --> C
    D --> F[Planner 应用本轮约束]
    F --> G[正常能力解析与权限校验]
    E --> F
```

```mermaid
flowchart TD
    A[会话输入已接收] --> A1[(输入收据 + 事件)]
    A1 --> A2{是否有活跃任务}
    A2 -->|否| B[(queued task)]
    A2 -->|是| A3[唤醒同一个 agent loop]
    B --> C[返回 task_id 绑定]
    B --> D[Worker 认领<br/>lease_owner + claim_attempt]
    D --> E[Agent loop 或显式技能]
    A3 --> E
    E --> F{预算 / provider / async 状态}
    F -->|继续| E
    F -->|确认 API 额度耗尽| Q[失败并发送固定英文额度通知]
    Q --> M
    F -->|waiting / background / checkpoint_requeue| G[保存 TaskBudgetSlice + checkpoint]
    G --> H[释放精确 worker claim]
    H --> I{是否到恢复时间}
    I -->|否| J[调用方轮询同一 task_id]
    I -->|是| K[Recovery 认领新 generation]
    K --> L[恢复 observations、artifacts、<br/>side effects 与累计计数]
    L --> LV{验证 checkpoint 内容未变?}
    LV -->|是| VV[只重试答案验证]
    LV -->|否| E
    VV -->|通过| M
    VV -->|确认 API 额度耗尽| Q
    VV -->|服务商等待或无效返回仍可重试| G
    VV -->|无效返回重试耗尽或不可重试| N
    VV -->|拒绝或指令变化| E
    F -->|needs_user| N[保存等待用户输入状态]
    N --> J
    F -->|终止或完成| M[保存最终结果]
    M --> J
```

会话输入状态与任务生命周期状态相互独立。消息可以在任务创建前被接收，可以延期而
不执行，也可以在 planner 应用前撤回。Ready 输入按 `input_seq` 排序；只有持久化的
planner 决策记录 disposition 并推进 instruction revision 后，它才成为有效约束。
`execution_epoch` 用于隔离动作派发和终态呈现，不是用户可见的任务状态。

```mermaid
flowchart LR
    A[已接收输入] --> B{准备状态}
    B -->|ready + auto| C[pending]
    B -->|ready + defer| D[deferred]
    B -->|failed| E[准备失败证据]
    C --> F[planner 按序观察输入批次]
    F --> G{持久 disposition}
    G -->|applied| H[推进 revision + epoch]
    G -->|needs clarification| I[等待用户]
    C -->|应用前撤回| J[withdrawn]
    D -->|显式激活| C
    D -->|撤回| J
    H --> K[动作派发认领]
    K --> L[checkpoint / 结果 / 交付]
```

人工暂停没有自动唤醒时间；定时等待、provider 等待和异步 job 等待保留各自明确的
唤醒条件。取消使用稳定的输入 cutoff：较早的 pending 输入会保存为 deferred 记录，
不会在已取消任务结束后静默创建替代工作。

取消生命周期比任务 status 更精确：

```mermaid
flowchart LR
    A[已接收取消] --> B[stop_requested]
    B --> C[adapter / 子任务 / 进程组停止请求]
    C --> D{runtime cleanup 是否 settled}
    D -->|否| E[requested 或 acknowledged<br/>阻止终态投送]
    E --> D
    D -->|是| F[cancelled + settled_at]
    F --> G[唯一终态投送]
```

父任务终止会把该生命周期投影到活跃子任务。没有注册 runtime 的 queued 子任务可以立即
settle；活跃子任务保持 `cancel_requested`，直到 runtime 注销或 reconciliation 证明清理
完成。内部子任务没有会话 reply owner，因此只结算机器状态，不伪造面向用户的 reply item。

上下文从带 provenance 的显式来源组装，并受确定性预算约束。记忆和知识库检索只
提供候选内容，不参与语义路由。

```mermaid
flowchart TD
    A[当前任务与会话] --> B[Context builder]
    C[对话历史] --> B
    D[记忆与知识索引] --> E[Retrieval/use policy]
    F[目标、journal、artifacts、<br/>coding evidence] --> B
    E --> B
    B --> G[Provenance records<br/>source_ref + reason + scope]
    G --> H[ContextBudgetReport]
    H --> I{是否符合预算}
    I -->|是| J[Included refs]
    I -->|否| K[Excluded refs + 确定性压缩]
    J --> L[Planner context]
    K --> L
    L --> M[Journal 投影<br/>context_budget + context_compaction + memory_trace]
```

任务成功结果持久化后，Agent Runtime 会保存符合策略的短期轮次记录，并异步启动偏好/事实提取。长期偏好和事实的变更使用结构化 memory-intent schema；用户可以查看、设为过期或删除这些记录。

模型提示词投影会在插入用户原文和证据之前移除精确匹配的空编辑占位注释。实际语言规则、未知注释、代码块示例、提示词来源信息和持久化证据保持完整。

规划器和校验器共用无损投影：只对同一能力结果中严格相等的 output/extra 值建立引用，同时核对原始值与有限预览中的值，保留规范摘要和持久化证据。原生回复可以省略未使用的集合字段；实际输出形状、数量、控制字段与证据检查继续执行。

宿主工作区文本写入成功后，会附带 `provenance.write_content_receipt`：宿主把提交内容的 UTF-8 字节数和 SHA-256 与已有的写后快照比较，明确保留末尾 LF/CRLF，不额外读写文件。校验器仍须将完整提交内容与用户要求比较；匹配回执证明该次写入，明确要求的独立验证仍需单独证据。追加写入、生产者伪造字段、不支持的快照或内容不匹配均不能获得精确替换已验证的结论。

子任务终态结果还会从自己的宿主留存日志投影有限的 `execution_receipts`。日志和能力结果必须同时绑定冻结的子任务 ID 及成功步骤；回执依据完整提交内容与已有快照重新计算，不增加文件读写。父任务最多接收 8 条、合计 12 KiB 的回执，明确标记省略数量，仅在内容不超过 4 KiB 时包含原文。它只证明已包含的写入快照，也保留子任务失败前已完成的效果，不能证明独立测试、当前文件状态、补丁已应用或没有其他操作。子任务回复和业务 JSON 不能提供宿主回执。汇总时原样保留机器引用，并区分子任务报告与宿主已证明的事实。

被拒绝计划中的有效子任务参数限制，会按逻辑节点和指令版本保留。修复时删除或改变这些限制，会在分配子任务与预算前被拒绝，并返回需要保留的精确约束。此宿主状态有大小上限，独立于压缩后的计划参数保存，能够跨检查点与重启恢复。新的显式用户指令版本可以重新定义范围；保留的限制本身不授予能力或执行权限。

冻结参数中的封闭字段集合也会收窄子任务原生工具展示的字段，包括嵌套对象和数组元素。多个封闭候选取允许字段并集，存在开放候选时保留开放语义。未声明的原生参数在规划阶段被拒绝，不进入能力调用；已有调用次数预算、最终权限校验和普通开放对象的默认语义不变。

## 摘要与事件记录

摘要里的 `step_count` 统计本次任务日志中的步骤，`trace.step_results` 受体积上限约束。精简也可能只涉及长字符串。恢复和重试会让事件数、不同步骤编号数与摘要统计出现差异。

例如，下载成功后投送中断，应保留原文件、检查回执，只处理仍需核对的部分。报告按需读取归档，按步骤编号展示最后一次状态，不会重新执行任务。
