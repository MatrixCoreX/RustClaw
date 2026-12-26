# Agent Loop 与规划

<!-- ai-learning-stage: agent-runtime -->
<!-- ai-learning-audience: operator,developer -->

<!-- ai-learning-navigation:start -->
[架构索引](README.md) | 下一页：[安全与执行](02-security-execution.zh-CN.md)

<!-- ai-learning-navigation:end -->

所有普通自然语言任务都进入由 planner 掌握语义决策权的同一循环。第一次模型调用之前，前门只物化输入并构造由运行时持有的 `TurnBoundaryEnvelope`，不会提前判断请求应该直答、澄清还是执行。

```mermaid
flowchart TD
    A[渠道 / UI / API] --> IN{入口类型}
    IN -->|普通消息| B[持久化会话输入与收据]
    B --> C{会话是否有活跃任务}
    C -->|是| CI[绑定同一任务<br/>instruction revision + execution epoch]
    CI -->|下一个安全轮次或 checkpoint 恢复| I
    C -->|否| CT[只认领一次创建权<br/>持久化一个前台 ask 任务]
    IN -->|显式任务 / 自动化 / run_skill| ET[POST /v1/tasks<br/>认证后的任务边界]
    CT --> D[Worker 恢复检查与 queued 任务认领]
    ET --> D
    D --> E{任务类型}
    E -->|ask| F[物化文本、语音与附件]
    F --> G[TurnBoundaryEnvelope<br/>身份 + 显式事实 + 策略预算]
    G --> H[上下文包<br/>记忆 + 目标 + 日志 + 产物]
    H --> I[Planner LLM<br/>第一次语义决策]
    I --> J{机器动作}
    J -->|call_capability| K[CapabilityResolver]
    K --> L[PlanVerifier<br/>Schema + effect + permission]
    L --> M[工具 / 技能适配器]
    M --> N[CapabilityResultEnvelope<br/>证据 + 产物 + continuation]
    N --> NX[有界脱敏 planner observation<br/>通用 envelope + 可选领域投影]
    NX --> O[证据覆盖与 repair 状态]
    O -->|需要修复| I
    O --> P{BudgetDecision}
    P -->|continue| I
    P -->|checkpoint_requeue / waiting / needs_user| U[保存 checkpoint 或等待用户状态<br/>释放 worker claim]
    P -->|finish| Q[模型生成有依据的回复]
    P -->|terminal| V[结构化终止结果]
    J -->|respond| Q
    E -->|run_skill| R[显式技能派发<br/>不做语义选择]
    R --> W[直接权限/变更检查<br/>+ 共享技能协议]
    W --> T
    Q --> S[输出合同守卫]
    S --> AV{答案验证状态}
    AV -->|not_required / passed| TT{revision 与 epoch 是否仍有效}
    AV -->|failed| O
    AV -->|unavailable| U
    TT -->|是| T[保存结果 + 交付 + 写入 journal]
    TT -->|否| U
    V --> T
```

普通交互客户端统一通过 `POST /v1/conversation-inputs/client-task` 提交。接收、
任务绑定和执行是三个独立的持久事实：服务端先保存 owner-scoped 输入收据，再把它
绑定到当前活跃任务，或原子地只创建一个前台任务。模型请求期间到达的新输入会中断
过期请求；工具执行期间到达的输入在下一个安全执行边界被读取。Runtime 不会根据
用户语言中的词语推断停止或修正。

规范技能目录对每个已授权能力只保留一份发现入口：用途、语义标签、必填字段、合同摘要和
展开引用。详细权限、输入输出合同通过目录展开及已选技能手册提供；可调用的原生工具仍
保留精确输入 schema。模型视图按 provider 预算压缩，并保留完整目录的恢复入口。
原生索引保留每个已授权技能组及能力数量；未加载组省略具体能力名并明确标记视图不完整，
通过 `load_capability_groups` 恢复。精简索引不会授予权限，也不会按用户词语选择工具。
输出精确观测 JSON 时，可通过 `observed_fields[].step_id` 按 `provenance.step_id`
选择当前循环内的某一次结果。不填或为 null 时选择最近的合格结果；未知、歧义或不相容
引用会被拒绝，不跨任务查找。

短回答或明确的有界读取不强制创建计划；模型可直接读取已知文件，不必先列目录或重复搜索
同一路径。定位缺失、歧义或读取失败时仍应发现目标。已有当前任务计划仍须核对，复杂任务
仍保留规划与恢复能力。这些是模型指导规则，不是运行时自然语言分支。
计划写入时的 `plan_revision` 是预期的当前版本，不是希望写入的新版本。首次创建期望为 0；
成功后版本由 runtime 增加，下一次写入原样使用返回的版本。发生冲突时读取新快照，不能
把错误版本自动解释成覆盖许可。
概览/详情的替代工具不自动算作独立证据。仅修正答案表述时，复用已有当前观察；只有证据缺失、
过期或仍有未完成义务时才补查，不为了改写回复重复读取计划或重放工具。

答复校验的 `should_retry` 包含复用现有证据修正文案。可删除的无依据表述应记录为语义
缺口并允许重试，即使业务操作已经完成。现有有界答复修复只改写答案并重新校验，不重放
工具或子任务；修正后的答案仍须取得新的通过结论。
普通收尾与检查点恢复共用机器字段分类。无依据陈述不能仅凭格式正确被接受，也不能
重新开放执行工具；一次答复修正额度随检查点持久保留。混合缺口中仍有真实观察要求时，
继续交回普通规划流程收集证据。

原生回复格式修复可生成精确的重试 schema：只有未使用字段均为空、其余回复通过原有
解析器时，才省略这些空集合字段，并固定已校验的 shape、intent 和会话关系。
模型仍须重新返回并通过原有解析器与 verifier。格式修复耗尽时保留已执行步骤及其
journal，按 planner 协议失败收尾，不把已完成工具改判失败，也不重放其副作用。

每次 planner 决策都会记录覆盖的 input sequence、instruction revision 与 execution
epoch。Tool/skill 在真正派发前必须原子认领该精确版本；终态呈现使用同一版本快照，
因此被替代模型轮次的迟到答案不能覆盖当前答案。当前任务的显式取消是独立的鉴权
控制操作，在模型 provider 不可用时仍可执行。

同一会话任务只有一个 planner owner。Runtime 不会在 mutation 占有当前 loop state 时
并发启动第二个语义“控制 planner”。模型/只读请求可以立即中断并重规划；已经认领的
mutation 则按其取消分类观察，并在下一个安全边界处理。无法在该边界内完成的操作必须
使用受监督的 async-job/checkpoint 合同。这样既保持实时引导，也不会让两个 planner
竞争派发副作用。

取消分为 accepted、stop requested、adapter acknowledged 和 settled 阶段。子任务与
进程组会接收同一机器请求，但已登记 runtime 的 cleanup 真正结算前，终态 cancelled
呈现会被栅栏阻止。迟到或结果未知的 mutation 会写入 reconciliation ledger，不能恢复
已经被替代的旧计划。

优先使用 `call_capability`，让 planner 选择稳定能力，再由 resolver 映射到当前 tool 或 skill。`PlanVerifier` 只校验机器合同与策略，不承担第二层语义路由。每个成功的 `CapabilityResultEnvelope` 都会经过有界压缩与脱敏，作为一条通用机器 observation 返回下一轮 planner。领域专用投影可以压缩常用证据，但只是可选优化，不能成为保留 provider、artifact、异步任务或其他结构化结果字段的唯一通道。可恢复错误通过结构化 `RepairEnvelope` 作为 observation 返回同一循环；`BudgetDecision` 则独立决定健康循环应该继续、建立 checkpoint、等待用户、完成还是终止。

终止 `respond` 合同支持模型生成的自由文本、精确列表，以及由 runtime 在物化前
校验 JSON 值的精确命名字段对象。模型自行生成的对象使用 `object`，每个
`value_json` 都是一份完整序列化 JSON 值，字符串必须带 JSON 引号。当精确值已
存在于成功的 capability result 中时，`observed_object` 只声明来源 capability
和点路径，由 runtime 直接复制 JSON 值；缺失或失败引用会被拒绝，不再要求模型
重新序列化嵌套机器数据。无效的模型生成 JSON 进入有界结构化 repair，不会被
静默强制转换。当前 shape 不使用的 payload 只允许规范化为空值/零；冗余 object
content 只有在解析后的 JSON 与命名字段物化对象完全一致时才接受。这样既保留
严格机器交付，也不需要在 runtime 维护多语言固定回复模板。它只是格式化边界，
不是能力模拟器；runtime 拥有的
provider、领域解析/归一化/校验/预演、dry-run、artifact/job、checkpoint、diff、
verification、repair 和 rewind 字段必须先有对应 capability observation。低层
环境事实只能辅助该调用，不能替代拥有结果的已披露领域能力。

`kind=run_skill` 是明确分开的 API 路径。调用方已经给出技能与参数，因此该路径绕过 planner 选择和 agent loop 轮次决策，但继续使用鉴权、权限与变更检查、任务持久化、生命周期控制和共享技能协议。

子任务能力校验使用包含准入与启用状态的运行时有效技能快照，而不是发行默认值。
只读委派不能获得写入或网络权限。入队前的能力策略拒绝会作为结构化证据返回父任务，
由父任务在预算内重新规划；调度故障与必需子任务执行失败不会被盲目重试。
多行文本的精确参数授权可用 `literal_text={schema_version:1,lines:[...],line_ending:lf|crlf|cr,trailing_newline:boolean}`。
宿主在冻结子任务范围前，将它转换为普通的精确 `enum`；所有控制字段必须明确填写，拒绝行内 CR/LF
及冲突的 enum，原有大小、路径、调用次数和权限边界继续生效。缺少已要求的末尾换行仍会逐字节拒绝。

本地持久化后台技能使用独立于核心进程的生命周期；PID 可见性、文件隔离、网络策略和显式取消仍分别受控。
核心重启后接管已保存的检查点，继续轮询原任务，不重复已经完成的步骤。
设备重启或服务管理器终止整个进程组/cgroup 仍可能结束后台进程，此时将进程丢失作为结构化观测交给循环恢复。
未恢复的机器结果失败会以失败任务和符合用户语言的说明收尾，不会仅因输出是 JSON
就被提升为成功。

### 模型服务恢复

文本和原生工具模型入口共用 provider 熔断所有权。连续三次已完成的基础设施失败会打开熔断，
初始冷却 60 秒；恢复试探失败后加倍，最多 300 秒。健康状态仍允许并发请求，恢复阶段则只
允许一个持有所有权的半开试探。取消该 future 会释放试探并回到既有冷却，不额外计一次失败；
旧熔断周期的迟到结果不能重置或延长新周期。这些判断只消费结构化服务健康状态，不解析用户语言。

所有合格 provider 都在冷却或已有恢复试探时，两种模型入口均记录带重试提示的结构化
`TaskProviderBlocker`，供 agent 建立 checkpoint 并等待。暂时未放行模型请求，不等于所需
能力或模型不受支持。

### 恢复候选扫描

可执行恢复队列使用有界候选批次和单轮扫描预算。无效检查点耗尽预算时，下一轮从进程内的
扫描续点继续，不会反复只检查同一段队首记录。到达队尾或取得本轮所需数量后，续点回到队首。
现有交互优先级和后台任务老化规则保持不变。队列增删可能让候选推迟到下一次回绕；进程
重启后从队首重新扫描。续点只是发现提示，不是执行权限或持久检查点；认领时仍从数据库
重新核验任务状态、检查点身份、worker 所有权、claim attempt 和执行器状态。

任务心跳和活跃恢复租约续租会等待阻塞线程池中的同步数据库操作，数据库等待不占用异步
执行线程。每个心跳/续租循环必须等当前操作结束后再启动下一轮。异步等待者被取消时，已经
开始的数据库操作仍可能完成；迟到写入由持久认领校验阻止，而不是依靠强制终止线程。

## 什么时候继续执行

每轮使用 `execution_progress_v1` 中可用的计划版本、未完成项、尝试记录和剩余预算。已验证的动作无需重做。参数被拒绝时先修正约束，补足缺失证据后再回答。预算用尽或需要授权时保留进度。

首轮没有执行记录时省略后续观察的说明。仅在收到子任务结果要求或变更验证交接时附加对应说明。上下文裁剪在填入用户内容之前完成，能力准入和权限检查始终由宿主执行。

## 共享决策轮次与独立读取

服务与[嵌入示例](../../crates/agent-sdk/examples/embedded.rs)复用 `agent_sdk::run_round`。宿主实现 `StateStore`、`Model` 和 `Tools`，承担取消检查、计划记录和授权。服务仍使用原有规划器、权限、回执和恢复机制。嵌入程序自行提供权限策略。在构建机运行 `cargo run --locked -p agent-sdk --example embedded` 可验证内存示例。

并行读取共享不可变历史，各自追加结果后按请求顺序合并。委派默认等待。只读组可指定 `wait_policy.mode = "background"`，使父任务能在同一计划中处理已通过校验的独立读取。父任务会持久化子任务引用，在依赖步骤或最终答复之前汇合。等待窗口到期不会取消子任务。持久化调度另见[保存式工作流](../saved_workflow_graph.zh-CN.md)。
