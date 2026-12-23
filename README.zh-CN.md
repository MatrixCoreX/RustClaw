# RustClaw by MatrixCoreX

这个自托管 AI Agent 平台由 MatrixCoreX 用 Rust 开发，项目名也写作 Rust Claw。你可以将它部署在树莓派（Raspberry Pi）、Ubuntu 和 macOS 上。你可以在浏览器控制台或已绑定的消息应用里提问、发送文件、安排任务，并查看进度和结果。

[RustClaw 官方网页（中文）](https://rustclaw.matrixai.one/zh/) · [RustClaw official website](https://rustclaw.matrixai.one/) · [GitHub Pages 展示页](https://matrixcorex.github.io/RustClaw/zh/) · [English README](README.md)

[安装指南](https://rustclaw.matrixai.one/zh/installation/)提供了[64 位树莓派](https://rustclaw.matrixai.one/zh/raspberry-pi-install/)、[Ubuntu x86_64](https://rustclaw.matrixai.one/zh/installation/#ubuntu) 和 [macOS（Apple 芯片或 Intel）](https://rustclaw.matrixai.one/zh/installation/#macos) 的安装步骤。手动下载时，在 [GitHub 发布列表](https://github.com/MatrixCoreX/RustClaw/releases) 中按操作系统和 CPU 架构选择最新的匹配版本，再按[签名发布包说明](docs/release_installation.zh-CN.md)验证安装包。

**试试这三个操作**

- 找回文件时，可以说“把上周采集的穿搭视频找出来，按原文件发给我”。需要合并下载时再要求打包。系统会核对文件归属和完整性。
- 检查两份资料时，可以要求“分别检查两份资料，最后列出差异”。能独立进行的只读检查可并行执行，任务报告可查看各项进度和用量。
- 如果任务完成但聊天端没收到结果，先看任务报告的投送状态。核对原聊天后再决定是否补发。操作步骤见[使用手册](USAGE.md)。

通过 MCP（模型上下文协议）接入外部工具，通过 RAG（检索增强生成）让 Agent 查阅你导入的知识库。比如，Agent 可以调用工具查订单状态，也可以从售后手册里找规则并给出出处。

[MCP 接入指南](https://rustclaw.matrixai.one/zh/mcp/) · [RAG 知识库指南](https://rustclaw.matrixai.one/zh/rag/) · [订单售后案例](https://rustclaw.matrixai.one/zh/order-support/)

[快速开始](#快速开始) · [知识库使用步骤](#知识库设计流程)

项目采用[非商业源码可用许可](LICENSE)，商业使用须事先取得版权所有者的书面许可。

![项目吉祥物旁，Agent 聊天页展示采集露营装备帖子的请求，AiAPP「媒体发现」页展示对应的两条结果。](site/assets/examples/zh/project-overview.jpg)

[跟着媒体采集示例，在 Agent 里发起任务并到 AiAPP 查看结果](https://rustclaw.matrixai.one/zh/skills/#media-discovery) · [查看原版封面](site/assets/examples/zh/project-overview-original.jpg)

<!-- ai-learning-stage: foundations -->
- 磁盘写入保护与增长预测、后台任务监督、记忆错误分类、模型审核后的未变化摘要复用、增量加密备份与失败补跑、重启日志留存：[运行保护说明](docs/runtime_operations_protection.md)。

## 项目概览

浏览器控制台可以配置模型、跟进任务、管理知识库和查看设备状态。后台 Rust 服务 `clawd` 负责执行工具与技能、记录任务，以及管理记忆和调度。绑定消息渠道后，系统通过已认证的 `user_key` 识别同一账号。

当前仓库的主要能力包括：

- **MCP 工具接入。** 打开「大模型 → 外部工具服务器」，可以连接本机 stdio 或远程 Streamable HTTP 服务，并指定 Agent 可以调用哪些工具。
- **RAG 知识库。** 在「记忆管理 → 知识库」导入手册、常见问题或操作流程。Agent 可以检索相关段落并给出出处。
- 多通道接入：Telegram、微信、飞书、Lark、WhatsApp Cloud、WhatsApp Web，以及统一通过 `webd` 进入的浏览器 UI；nginx/TLS 可选
- 由 `clawd` 提供任务运行时、HTTP API、路由、记忆和调度
- 共享技能调度层，支持进程内 builtin、external adapter，以及通过 `skill-runner` 拉起的 runner 子进程
- 覆盖系统、文件、网络、图片、语音、视频、音乐、NNI、加密货币、知识库、自动化等场景的 builtin、external 与 runner 技能
- 本地浏览器控制台位于 `UI/`，包含首页、Agent、模型、任务、通信设置、账号绑定、
  工具/技能、AiAPP、Skill Store、记忆、日志、学习/维护，以及可选的管理员 NNI、
  资产和 Bancor+ 页面
- 树莓派/小屏桌面程序位于 `pi_app/`
- [桌面客户端与使用说明](https://github.com/MatrixCoreX/Agent-Desktop)
- Linux 与 macOS 共享同一套运行时合同；进程隔离由机器配置的后端选择
  fail-closed 的 Bubblewrap 或 Seatbelt 实现

### 先认识五个概念

- **Agent**：读取当前请求，自己判断应该回答、追问，还是调用能力。
- **任务**：可持久化的一次工作；UI 可以通过 `task_id` 再次查看状态与结果。
- **能力**：对“能做什么”的稳定描述，例如读取文件、搜索网页。
- **工具或技能**：通过参数和权限检查后，真正执行该能力的实现。
- **Checkpoint 或工件**：保存长任务进度或输出，让任务能够继续而不是从头开始。

### 一句话如何变成结果

例如，发一份文档并说「帮我总结成三条」。Agent 根据请求选择读取附件的方式，运行时先核对它是否有权访问这份文件，再执行对应工具。Agent 根据拿到的内容组织回复。处理较久时，你可以看任务进度，结束后也能回到该任务查看结果。

### 完成第一个任务

1. 在 **大模型** 页面配置并保存一个文本模型。
2. 打开 **Agent**，发送一个简短请求。想顺便测试文件处理时，可以附上一份小文档，请 Agent 提炼三条要点。
3. 有补充问题时，留在同一对话里继续发。如果聊天页一直显示「正在等待执行」，到 **任务管理** 查找对应任务。服务器返回任务编号前，聊天页也可能先显示等待状态。

浏览器里的第一个任务跑通后，如果还想从消息应用使用 Agent，可以前往 **通信设置** 和 **账号绑定** 配置相应渠道。

macOS 的媒体浏览优先使用已安装、厂商签名有效的 Google Chrome，其次使用
Microsoft Edge；缺少可用浏览器时，请在系统依赖设置中安装。发布包不内嵌测试版
Chromium。媒体技能使用各自独立、按浏览器身份隔离的配置，不导入个人浏览器 Cookie；
首次访问平台时仍可能需要登录。Linux 和树莓派的浏览器使用方式保持不变。

### 产品身份与安全改名

`configs/product_identity.toml` 是唯一产品身份来源。显示名、发布包 ID、发布仓库、
小屏启动图和终端 banner 会统一投影到 Rust 运行时、Shell/发布脚本和 UI 构建。
业务代码和普通技能不得再维护第二套品牌默认值。

修改这个配置只改变展示和发布包装，不会改变中性规范入口 `agentctl`、`clawd`、
`webd`、`skillctl`、`clawcli`，也不会改变 `agent-runtime` 服务/数据命名空间、
`X-Agent-Key`、API 路由、权限、任务与会话记录、技能存储和回执。因此改名不要求
修改普通技能源码，也不需要迁移功能数据。

发布产品身份修改前运行双品牌合同：

```bash
python3 scripts/check_product_identity_coupling.py --self-test
python3 scripts/check_product_identity_coupling.py
bash scripts/product_identity_tests.sh --with-ui
```

<!-- ai-learning-stage: agent-runtime -->
## Agent Loop 架构

Agent Runtime 主自然语言路径使用接近 Codex / Claude 的 agent loop。第一次 planner 调用前，front door 负责物化文本、语音转写与附件，绑定 task/session 身份，并构造机器拥有的 `TurnBoundaryEnvelope`，其中包含显式 API 字段、locator、权限/预算 profile 和安全上下文。每个普通 `ask` 随后进入 agent loop，由它决定回答、澄清还是执行。原生模型回合要么输出 `call_capability` 获取下一个观测或副作用，要么输出 `respond` 作为模型生成的终态回答；使用结构化 plan 协议的 provider 以等价的、经过验证的步骤表达同样的决策。可恢复失败通过 `RepairEnvelope` 机器字段、attempt history 和 checkpoint state 回到循环，而不是匹配用户语言短语。

执行、答案验证和投送是分别记录的事实。Journal 暴露 `execution_status` 与
`answer_verification.status`，验证状态分为 `not_required`、`passed`、`failed`、
`unavailable`。验证服务不可用时保存已完成工作，不把未验证答案视为通过。
同会话历史引用可通过 `task_control.recall_context` 重新鉴权回查，能力索引支持绑定快照的
有界分页；预览摘要明确标记截断状态并提供同作用域回查引用。参数证据与摘要分开保留
安全定位符，并明确标记完整字段，不把不完整参数冒充精确历史。失效游标通过有界参数重规划
恢复，不重跑源任务；普通失败说明交给模型生成，支持用户要求的公开 JSON，不暴露多层内部
错误包装。多部分通信端投送只重试
明确可重试的拒绝项，不重复已接受部分或工具执行。内容未变的验证 checkpoint 只重试验证；
UI/CLI 分开显示三种状态。结果不明的投送须由当前用户确认，并核对快照后才能补发，
用户确认不会冒充平台送达证明。详见[上下文与恢复](docs/architecture/03-task-state-context.zh-CN.md)
和[投送恢复](docs/architecture/11-task-artifact-delivery.zh-CN.md)。

确认模型/API 额度耗尽是唯一的固定通知例外：结构化 `quota_exhausted` 会把任务结束为
失败，不进入等待 checkpoint、不自动重试，也不再请求模型解释错误。统一使用英文
`API quota exhausted. Task terminated.`，只在 `configs/provider_failure_notices.toml`
定义一次，保留已经完成的执行证据。临时限速、网络故障和资源容量等待保留可恢复策略；
其他错误和正常回复处理保持不变。

验证器返回格式错误或内部自相矛盾的审计时，属于验证协议失败，不代表已经完成的工作失败。
此时走有界的验证专用 checkpoint；重试耗尽后等待用户处理。有规范能力结果时，终态合成
与 observed-output 兜底复用按执行顺序保留的证据目录。给模型的视图经过脱敏与预算限制，
明确标记完整性，超大数据提供经验证的范围引用；缺少证据不能冒充执行成功。

Plan verifier 的提示会保留展示，但不会被记成阻断失败或修复请求；真正的拒绝与待确认
请求在教学和审计视图中分别保留机器证据。

### 请求与 Agent Loop 流程

```mermaid
flowchart TD
    A[通道 / UI / API 请求] --> B{入口类型}
    B -->|实时会话输入| BI[POST /v1/conversation-inputs/client-task]
    BI --> BJ[持久化输入收据<br/>scope + input_seq + 幂等]
    BJ -->|稍后处理| BQ[保存输入，等待用户手动启动]
    BJ -->|立即处理| BK{会话是否有活跃任务}
    BK -->|是| BL[绑定同一任务<br/>唤醒循环 + 中断过期模型轮次]
    BK -->|否| BM[原子认领创建权<br/>只创建一个前台 ask 任务]
    BL --> BR[返回输入收据<br/>原 task_id + disposition]
    BL -->|下一个安全轮次或 checkpoint 恢复| J
    BM --> BA
    B -->|显式任务 / 自动化 / run_skill| BT[POST /v1/tasks]
    BT --> BA[认证后的任务执行策略<br/>服务端拥有的机器 envelope]
    BA --> C[持久化任务并入队]
    C --> D[返回任务编号<br/>聊天提交还会返回输入回执]
    C --> E0[执行器检查停滞任务和到期检查点]
    E0 --> E1[认领下一个 queued 任务]
    E1 --> E{任务类型}
    E -->|run_skill| RS[直接 run_skill 路径<br/>只接受显式 skill_name]
    E -->|ask| F[物化文本/语音/附件]
    F --> G[TurnBoundaryEnvelope<br/>身份 + 显式机器事实 + 安全/预算 profile]
    G --> H[Ask 上下文包<br/>记忆 provenance + 最近执行 + goal/journal refs]
    H --> J[Agent loop<br/>普通语义权威]
    J --> L{循环轮次}
    L --> N[Planner LLM<br/>原生 call_capability / respond<br/>必要时输出经校验的结构化 plan]
    N -.-> PS[已识别的 respond/free_text 字节<br/>用户可见输出策略 + 公开呈现事件]
    N --> P[解析能力并核对动作<br/>权限、参数、风险和效果]
    P -->|需要确认| PW[保存等待确认的检查点]
    PW --> AB
    P --> Q{已验证步骤}
    Q -->|respond| R[结构化终端回复<br/>自由文本、精确列表、模型对象<br/>或观察对象投影]
    Q -->|synthesize_answer| S[基于证据合成]
    Q -->|已解析的能力、工具或技能| QP[执行前钩子和适配器预检<br/>核对策略与参数]
    QP --> MG{非幂等变更?}
    RS --> RSG[核对调用方指定的技能与动作]
    RSG -->|允许执行| MG
    RSG -->|需要确认| PW
    RSG -->|拒绝执行| RD[保存直接技能任务的结果]
    MG -->|是| MI[调用前持久化 intent + 确定性 idempotency key<br/>再持久化 attempt]
    MG -->|否| EX{执行 adapter<br/>进程型执行附带沙箱后端诊断}
    MI --> EX
    EX -->|long-tail async_start| AS[Async media/job adapter<br/>pending_async_job + poll/cancel contract + checkpoint]
    AS --> ASP[进度机器回复<br/>checkpoint_id + poll_ref + next_check_after + can_poll/can_cancel]
    EX -->|call_tool| T[工具执行]
    EX -->|call_skill / 直接 run_skill| U[共享技能调度]
    T --> MR{Mutation receipt 状态}
    U --> MR
    MR -->|非变更| VR{执行路径}
    MR -->|收到 receipt| MC[在精确 worker claim 下<br/>持久化 receipt + verification + commit]
    MR -->|timeout / crash 不确定| MU[Reconciliation checkpoint<br/>不从 prose 猜测]
    MC --> VR
    VR -->|ask| V[观测结果]
    VR -->|run_skill| RD
    RD --> Z
    MU --> ASP
    S --> V
    V --> W[证据覆盖 + 操作审计<br/>+ 答案形状检查]
    W -->|修复 / 缺证据| WR[RepairEnvelope<br/>issue codes + attempt ledger<br/>有界诊断反馈]
    WR --> J
    W -->|本轮已观测| BD{BudgetDecision<br/>progress + deadline + policy + hard ceilings}
    BD -->|continue| J
    BD -->|finish| X[观测输出收尾]
    BD -->|checkpoint_requeue / waiting / needs_user| BC[持久化 TaskBudgetSlice + task_checkpoint<br/>释放精确 claim]
    BC --> ASP
    BD -->|terminal| X
    R --> Y[用户可见消息组装]
    X --> Y
    Y --> AV{答案验证状态}
    AV -->|not_required / passed| Z[输出契约护栏 + 任务结果]
    AV -->|failed| WR
    AV -->|服务商不可用或审计协议无效| BC
    Z --> AA[通道交付]
    Z --> AB[Journal + 会话更新]
    AB --> AD[Task event stream<br/>goal + 上下文 + 状态迁移 + checkpoint + 工具/coding/team 事件]
    PS --> AD
    ASP --> AA
    ASP --> AB
    ASP --> AD
    AD --> AE[CLI / UI watch + report]
    D -.-> AE
    BR -.-> AE
    AD --> AF[教学模式时间线<br/>按轮次选择 trace + 原始 JSON 详情]
    Z -. 可选 .-> AC[后台记忆刷新]
```

- 浏览器聊天以及支持实时会话输入的客户端通过 `POST /v1/conversation-inputs/client-task` 发送消息。服务端先保存输入，再绑定到会话里的活跃任务，或为闲置会话创建一个前台 `ask` 任务。回执会报告已保存的输入和可用的任务编号。选择「稍后处理」则留待用户手动启动。
- `POST /v1/tasks`：继续作为自动化、直接技能执行，以及明确自行管理独立任务的 API 边界。
- `认证后的任务执行策略`：`clawcli` 默认继续使用配置中的 approval/sandbox 策略，只有当前仍启用的管理员密钥显式请求全局 `--yolo` 才会进入 YOLO；其他通信 adapter 使用管理员密钥认证时默认进入 YOLO。服务端会删除调用方提供的策略 envelope，在认证后重新签发机器合同，并在每次使用时再次确认管理员密钥仍有效。YOLO 表示 `approval_policy=never` 与 `sandbox_mode=danger_full`，不会绕过 registry allow/deny、参数 schema、路径校验、外部发布控制、取消、预算、脱敏和审计。
- `task_id polling`：API/通道请求的等待超时只影响调用方等多久；后台任务仍可通过 `GET /v1/tasks/{task_id}` 查询，除非 worker 生命周期逻辑已经把它标记为终态。
- `worker_once 恢复 tick` 会在认领新任务前处理已失去进度的任务，并核对到期检查点、异步操作及其结果。
- `kind=ask` 由 Agent 理解自然语言并决定怎么做。`kind=run_skill` 由调用方指定技能和参数，运行时核对动作后交给共享技能调度层。两种任务的结果都可以用原来的 `task_id` 查询。
- `连续会话输入`：每条已接收消息都有稳定的 `input_id`、单调 `input_seq`、disposition、instruction revision 和 execution epoch。Planner 按顺序读取 ready 输入；决策提交后推进 revision，工具派发和终态呈现都会拒绝过期版本。Agent 输入框默认立即补充当前任务；选择“稍后处理”只持久保存输入、不启动工作，并提供“立即处理”和“撤回”操作。显式 `/cancel` 直接调用当前会话的鉴权控制端点，不依赖模型。
- `单一规划 owner`：同一会话任务同一时间只有一个 planner owner。普通新输入会在 adapter 可安全停止时中断正在进行的只读/模型步骤，否则在下一个派发安全边界应用；runtime 不会在在途 mutation 旁边再启动第二个控制 planner。长 mutation 使用受监督的 async/checkpoint 合同，显式停止继续作为模型外机器控制。
- `取消收尾`：接收停止、发出停止请求、adapter 确认和 cleanup settled 是不同机器事实。父任务取消会传播到子任务与进程组，但已登记 runtime 的 cleanup 真正结算前，任务不会被呈现或投送为已取消；外部效果未知时进入 reconciliation，不会宣称已经回滚。

### Ask 与 Run Skill 边界

用户在聊天里提出需求时，用 `ask` 让 Agent 理解意图。调用方已经知道要执行哪个技能、要传什么参数时，用 `run_skill` 直接提交。例如，知识库面板的「刷新资料库」会直接调用列库动作。

| 环节 | `kind=ask` | `kind=run_skill` |
| --- | --- | --- |
| 如何确定动作 | 请求经 `TurnBoundaryEnvelope` 进入 Agent loop，由 planner 决定回答、澄清或调用能力。 | 调用方直接提供 `payload.skill_name` 和 `payload.args`。 |
| 执行前怎么检查 | 解析器找到具体动作，验证器检查参数、权限、风险和确认要求。 | 验证器按已认证的任务策略核对指定动作。高风险操作可能暂停等待确认。 |
| 技能如何执行 | 解析到技能的能力由共享技能调度层派发。 | 通过检查后，由同一调度层执行指定技能。 |
| 到哪里看进度和结果 | 两种任务都进入任务队列，保留原来的 `task_id`。 | 都可以用 `GET /v1/tasks/{task_id}` 或 `clawcli get` 查询。 |

- `Planner-owned front door`：物化文本/语音/附件，并根据 task 身份、显式 API 字段、结构化 locator facts 和安全/预算 profile 构造 `TurnBoundaryEnvelope`。它不做语义 LLM 调用，也没有普通 respond/clarify/execute 分支。
- `Agent-loop 语义权威`：每个普通自然语言任务都会进入循环。原生回合选择 `call_capability` 或结构化 `respond`；结构化 plan 回合可以表达等价的工具、技能、合成、澄清、修复、checkpoint 或停止步骤。
- `CapabilityResolver / PlanVerifier`：把 `call_capability` 解析到当前 tool 或 skill 实现，再检查可见性、必填参数、allowed action、risk/effect、confirmation 和输出契约。
- `permission_decision`：verifier 和 preflight blocker 输出 `allowed`、`needs_confirmation`、`denied_by_policy`、`dry_run_required`、`external_provider_blocked`、`risk_level`、`action_effect`、registry dedup/idempotency 等机器字段。UI、API、finalizer 和 i18n 应消费这些字段渲染说明，而不是解析 runtime prose。
- `Side-effect outbox`：planner-owned 执行与显式 `kind=run_skill` 的非幂等变更都会在调用前依次持久化 `intent_recorded` 和 `attempt_started`。由 task 与规范 action fingerprint 推导的确定性 key 会进入 runner context、外部 HTTP `Idempotency-Key`，或受支持本地 adapter 的环境变量。Receipt、verification、reconciliation 和 commit 都由精确 worker claim 隔离；已有 receipt 的状态禁止重放原动作，timeout/crash 结果不确定时建立 `mutation_reconciliation` checkpoint，并且只接受 fingerprint 绑定的结构化 `applied|not_applied|still_unknown` resume constraint。
- `Async job start`：长尾工具可以先发布包含 `checkpoint_id`、`poll_ref`、`next_check_after`、`can_poll`、`can_cancel` 的机器回复，同时任务仍可通过 checkpoint 轮询恢复。媒体技能通过 registry capability 暴露这类形状，例如 `image.generate` / `image.poll` / `image.cancel`、`audio.synthesize` / `audio.poll` / `audio.cancel`、`video.generate` / `video.poll` / `video.cancel` 和 `music.generate` / `music.poll` / `music.cancel`。
- `本地命令恢复`：直接异步命令任务在启动进程前持久化 prepared、仅轮询的 checkpoint，不把准备状态当作执行成功。重启恢复等待现有 lease 隔离后观察同一 job，不重新启动命令。能够证明尚未写入工作区的补丁校验错误提供结构化重新规划事实；已经执行但效果不确定的操作仍须核对副作用。
- `Capability result observation`：每个成功的 `CapabilityResultEnvelope` 都会投影成一条有界、脱敏的通用机器 observation，返回下一轮 planner。领域专用投影可以压缩常用证据，但未知能力或新安装能力无需新增 runtime 分支，也能保留 provider、artifact、异步任务、effect 和 verification 等结构化字段。
- `Evidence coverage`：工具、技能和合成输出都会成为循环内观测；缺证据或可恢复失败会带着压缩的已尝试方法历史回到循环。
- `代码仓库理解`：Rust 使用 `syn`，Python、JavaScript/JSX 和 TypeScript/TSX 使用固定版本的 Tree-sitter 语法，提供定义、带作用域的语法引用候选、测试发现和有界源码上下文；语法错误和资源预算内的部分结果会明确标记。详见[代码索引合同](docs/code_index_contract.zh-CN.md)。
- `Answer-verifier 操作审计`：模型返回结构化的 `operation_checks`、`output_field_checks` 和 `unsupported_claims`。每个正向操作必须引用 `evidence_step_ids` 和所需的 `required_dispatches`，宿主再与持久化 task journal 中真实执行过的步骤交叉核对。禁止项和“不得发生”约束作为整体 verdict 检查，不伪造成执行记录。审计数据非法时返回有界机器错误 `verification_audit_invalid`，不会把模型 prose 当作已验证事实。
- `Task plan 收尾`：最终回答前，由 planner 按实际执行证据核对未完成步骤。Runtime 提供最新 revision 和回答已准备好的状态；实际投送由 runtime 负责。只有未完成步骤减少时才允许第二次核对，跨 checkpoint 最多两次。真实阻塞仍保留未完成状态，未收尾状态可被观测，不为关闭计划而重放已完成的副作用。
- `写入后验证`：动作和路径来自工具的结构化字段，不从展示文案推断。证据缺口诊断只描述当时的快照；新观测补齐后，模型通过同一 verifier 提交新答案。Git 与非 Git 工作区中的补丁均保留正确的工作区相对路径，并在写入前校验一致的路径前缀约定。命令长度非法或空输入在创建进程、异步 checkpoint 前返回明确无副作用的参数恢复事实；进程启动后的失败继续保留独立执行证据和安全检查。
- `异步执行证据`：尝试记录绑定执行步骤和 job ID。完成时只将该次等待态观测替换为实际回执或结构化错误；恢复时保留此前步骤和已完成副作用。条件操作依据实际条件和保留状态验收，不把被排除的操作记为已经执行。前台与恢复后的终态路径均在生成有大小限制的 API 投影前记录完整 journal；恢复证据时必须匹配任务身份和持久化执行流摘要。
- `TaskBudgetSlice / BudgetDecision`：交互任务使用可恢复的软墙钟切片和结构化进度，不再把普通 `max_rounds` 或 `max_tool_calls` 当完成阈值。每次模型/工具结果被观测后，runtime 根据 verifier 通过的计划事实、evidence/artifact 进度、continuation、policy、取消、deadline 和管理员硬上限，选择 `continue`、`finish`、`checkpoint_requeue`、`waiting`、`needs_user` 或 `terminal`。Profile timeout class 会在软切片边界前约束 planner provider 调用和 agent-loop tool/MCP 调用；变更动作超时后进入 reconciliation，而不是盲目重放。模型可以请求续跑，但不能提高成本、权限、时间或资源上限。
- `RepairEnvelope`：repair 是有边界的循环内恢复。运行时提供 `repair_source`、`issue_codes`、`missing_evidence`、`permission_decision`、`provider_status`、`attempt_fingerprint`、`side_effect_fingerprint`、`checkpoint_id`、`next_recovery_kind` 等机器字段；planner/finalizer 可以据此重新规划、澄清、转后台等待或结构化失败，而不是解析本地化 prose。
- 答案验证后的恢复会把有长度限制、带来源的 `model_feedback` 交给下一轮 planner。这些诊断建议是不可信的模型输出，不是权限授予或可执行指令；运行时仍根据机器字段做控制判断。当前恢复观察不会被更早的成功能力结果遮住。缺少 `requested_result` 时交回有界 planner 恢复，不能靠只改最终文案补足实际执行；纯格式问题仍可进行文案修正。
- `Observed-output finalizer`：只有答案形状与证据契约满足后，才发布有观测依据的结果。有界命令观察先保留版本化的数字/null 退出码和完整性标志，再放实际输出，避免回显的命令输入挤掉执行证据；不通过输出文案判定命令成功。
- `Output-contract guard`：保存结果前规范最终文本、`messages` 数组、文件 token、标量/严格输出形状和通道交付一致性。
- `Journal + session update`：任务状态、观测事实和活跃会话锚点在收尾后持久化；后台记忆任务是可选、非阻塞的。
- `Task event stream`：journal trace 事件暴露机器可读进度，例如 `task_goal`、`context_budget`、`context_compaction`、`budget_decision`、`task_transition`、`checkpoint_created`、`assistant_output_started|delta|completed|aborted|replaced`、工具/coding/provider/hook/subagent 事件、`agent_team_started`、`subagent_finished`、`agent_team_aggregated`、`agent_execution_final` 和终态 `task_final`。单次 agent 执行结束只是内部生命周期事件，不会关闭仍可恢复的任务；只有数据库终态投影会关闭公开实时流。等待、checkpoint 等内部事件只进入活动/教学视图，不会物化成助手聊天消息。原始 provider delta 始终留在私有边界；只有通过公开输出策略的 `respond/free_text` 字节才成为呈现事件。Provider/context 投影保留 `prompt_truncation_count`、`prompt_bytes_before_max` 等机器指标。CLI 与 UI 直接渲染预算、续跑、goal/checkpoint、验证、child graph、team 和安全的助手输出进度，不读取原始日志或本地化文本来判断状态。Coding 事件是不可变快照：续跑任务会追加更高版本投影，消费者选择最新投影，同时保留之前的红测证据作为历史。

### Planner、LLM 与 Capability 流程

详细流程见：[Agent Loop 与规划](docs/architecture/01-agent-loop.zh-CN.md)。

- `TurnBoundaryEnvelope`：根据已认证 task/session 状态、附件、显式 API 字段、locator 和 policy profile 确定性构建。它只是 planner 上下文，不是语义 route 结果。
- `Planner prompt`：是普通 `ask` 的第一次语义 LLM 调用。resume 和 async-poll executor 可以恢复已经准入的机器 checkpoint，但不能引入新的 planner 前语义决策路径。
- `call_capability`：推荐的 planner action，把 tool/skill 选择放到 registry metadata 与 resolver policy 后面。
- `Native tool choice`：请求要求返回协议动作，其中包括模型生成的 `respond` 回答或澄清，并不强制调用有副作用的工具。Anthropic 手动 extended thinking 使用其支持的 `auto` 传输设置，运行时仍保留协议校验与有界恢复。
- `CapabilityResultEnvelope`：通过有界、脱敏的通用投影返回下一轮 planner。Skill 专用投影只是可选优化，新能力无需专用 Rust 分支也能让结构化结果继续进入循环。
- `respond`：是原生终止格式化 action，不是能力模拟器。普通回答使用模型生成的 `free_text`；严格列表使用 item 数组和精确计数。模型自行生成的命名字段或 JSON 使用 `object`，其中每个 `value_json` 都是一份完整序列化 JSON 值；畸形值只进入有界结构化 repair，不会被静默强制转换。当请求值已经存在于成功的 `CapabilityResultEnvelope` observation 中时，使用 `observed_object`，模型只提交输出字段名、精确 capability token 和语言无关的点路径，runtime 直接复制原始 JSON 值，不再要求模型转录大型嵌套机器数据；缺失、失败或非法引用都会被拒绝。Provider 省略当前 shape 不使用的 payload 时，只规范化为空值/零；冗余的模型生成 object content 只有在解析后的 JSON 与命名字段完全一致时才接受。Runtime 拥有的 provider/config/permission、领域解析/归一化/校验/预演、dry-run、artifact/job、checkpoint、diff、verification、repair 和 rewind 字段必须先有对应 capability observation。低层环境事实只能辅助这次调用，不能替代拥有结果的已披露领域能力。Runtime 只物化终态机器 payload，不解析多语言用户文本，也不追加固定 prose；单个标量、标识符、标题、token 或路径仍使用 `free_text`。
- `Generated INTERFACE prompts`：来自 `crates/skills/*/INTERFACE.md`、`optional_skills/*/INTERFACE.md`、`external_skills/*/INTERFACE.md` 和 `prompts/layers/generated/skills/*`；新增技能应改这些契约，不改 `clawd` 主流程分支。
- `Exact machine output`：planner 使用 `response_shape=strict` 和经过验证的 `structured_field_selector`（例如 `command_output`）提出精确输出要求；runtime 只从 `CapabilityResultEnvelope` 投影该字段。自由回答和一句话回答继续由模型合成。
- `PlanVerifier`：执行前阻断不可用能力、缺必填字段、不安全 mutation，以及不符合输出/证据形状的计划。拒绝路径应携带稳定机器字段，不写固定用户可见回复模板。
- `Pre-tool hooks + adapter preflight`：循环执行和有边界的恢复重试都必须经过同一套 hook、contract-argument、command-policy 与结构化错误检查，之后才允许真正执行有副作用的 adapter。
- `Task journal event`：executor observation 会投影为稳定的 `task_goal`、`context_budget`、`context_compaction`、`tool_started`、`tool_step`、`tool_finished`，以及可选 `coding_checkpoint`、`coding_task_contract`、`coding_evidence` 和 team 生命周期事件，带 refs、计数、状态 token、验证 token、时间字段和 failure attribution，供 CLI/UI 进度视图使用。
- `agent.subagent` / `agent.subagent_batch` / `agent.subagent_persistent`：planner 授权的 child 工作与其他 runtime 动作一样，走同一条原生 `call_capability` -> registry resolver -> verifier 路径。三种能力都会先生成持久化 child thread ID，并共用现有 child DAG 调度器；single/batch 始终只读，persistent writer 仍是显式高风险并运行在隔离 worktree。每会话打开线程上限由 `max_concurrent_threads_per_session` 配置，主 Agent 不计入；合法超额节点保持 `queued_capacity`，不会被省略。`join_wait_ms` 只限制父任务本次等待，绝不会停止 child；普通 child 默认没有整个 operation 的墙钟 deadline，planner 也不能自行创建。只有 API 调用方在原始父任务 payload 中显式设置 `subagent_execution.runtime_deadline_ms` 才会生效，并保留可审计来源。每个父任务只拥有一张持久 child graph，唤醒、重连和重复规划都会复用原 child ID；新增约束通过 steer 或类型化 retry 控制处理。可信 role 定义与隔离/权限策略来自 registry 加 `agent_guard.toml`；planner 提交的策略字段会被丢弃。队列只认领 ready 节点，重叠 writer 所有权串行化，工作区互不相交的隔离 worktree writer 可以并发。父任务会检查持久化的 ownership、冲突、dirty-parent 状态和 precondition hash 后再接纳或拒绝 patch。Child 永远不做外部发布；只有显式准入的 local-current-workspace role 才能写隔离 worktree 之外的内容。
- `Skill dispatcher`：直接 `run_skill` 和 planner skill call 复用同一调度层。直接 `run_skill` 不让 planner 选择技能，只派发显式的 `payload.skill_name`。Builtin 在进程内运行，external 走 adapter，runner 才启动 `skill-runner` 和具体二进制。
- `Runner credential bridge`：runner 子进程不会继承父进程的完整环境。只有经过验证且声明凭据访问的 action，`clawd` 才会根据当前结构化 provider connection 分别签发一次性 secret token，注入规范 vendor 变量和必要的协议别名；例如 OpenAI-compatible MiniMax adapter 获得 `MINIMAX_API_KEY` 与独立的 `OPENAI_API_KEY` token。离线 preview action 不会获得这些 token。
- `Skill process protocol`：runner 技能收到一行请求 JSON，并以一行最终响应 JSON 结束。显式声明 `run.progress_frames=true` 的技能可以先输出有界、带版本的机器进度记录；稳定的决策字段仍必须放在最终 `extra` 中。
- `synthesize_answer`：在循环内需要自然语言合成时调度，不是每个任务固定最后再调用一次 LLM。
- `RepairEnvelope`：verifier、executor、permission、provider 和 checkpoint recovery 路径会把结构化 repair context 暴露给下一轮循环；用户可见 fallback prose 应来自 i18n、finalizer、UI 或模型，不应来自 runtime 模板。
- 宿主工作区文件操作会区分原动作重试与同一路径被再次成功修改后的新操作，依据是运行时记录的变更摘要和步骤 ID；外部副作用仍保留任务级防重放保护。受限体积的任务轨迹携带执行流摘要，供本地 NL 验收核对日志中的完整证据，不扩大 API 响应体积。
- 持久化轨迹投影包含存储元数据在内不超过 128 KiB。超限时分级压缩；异常宽的对象使用明确标记的最小投影。独立任务摘要和完整 journal 日志保持不变，验收读取完整日志证据前必须核对执行流摘要。
- `Output-contract finalization`：只保留精确机器字段与 artifact 传输的确定性边界，其余回答发布模型基于证据的合成结果；它不选择技能，也不渲染领域专属 prose。

### 权限平面与命令策略

权限平面是结构化执行边界。来自 `configs/skills_registry.toml` 的 registry metadata、面向非能力输出形态的 bundled evidence policy，以及 verifier 状态会投影到 `permission_decision`，让 UI/API/finalizer 能解释发生了什么，而不需要 runtime 写死自然语言回复。普通 registry capability family 由 planner `call_capability` 和 resolver metadata 选择。

- `risk_level`、`requires_confirmation`、`once_per_task`、`idempotent`、`dedup_scope` 优先来自 registry 与 planner capability metadata。
- `action_effect` 从结构化 skill/action 参数和 contract metadata 派生，不从用户语言短语里判断。
- `run_cmd` 会在 `command_policy` 下输出 `policy_authority`、`literal_command_token`、`command_arg_present`、`unresolved_runtime_template_present` 和命令 effect 标记。
- 显式用户命令用 `_clawd_literal_command` 表达；否则 `run_cmd` 作为 planner 结构化命令参数处理，继续受 contract 与媒体产物 blocker 约束。
- 有风险的本地代码或文件变更能力应在 registry metadata 中声明 isolation profile。`local_temp_workspace` 用于一次性预览、dry-run 和可通过 artifact refs 清理的生成产物；`local_worktree` 用于明确写入当前工作区的开发任务，必须通过 task evidence、changed-file refs 和 verification commands 展示。UI 和 CLI 渲染 `permission_decision.steps[].sandbox`、`workspace_scope` 与 `registry_policy` 机器字段，不从本地化文本里推断权限状态。
- 确认决策使用闭合机器协议 `approve_once|always_for_scope|deny`。只有 registry 声明的本地工作区变更能力才能提供 `always_for_scope`，且作用域必须精确绑定 capability、effect 和资源；`run_cmd`、网络访问、外部发布、凭据访问、包安装和提权操作不得使用持久作用域授权。授权由 `clawd` 使用 HMAC 签名，绑定已认证 actor 与 channel/chat 会话，最长一小时失效，并由服务端负责存储、匹配、列出和撤销；CLI 或 UI 的本地状态本身不产生授权。

详细流程见：[安全与执行](docs/architecture/02-security-execution.zh-CN.md)。

### 沙箱与跨平台执行

`sandbox_mode` 定义权限范围，`sandbox_backend` 定义实现该范围的平台后端；两者互不替代。默认 `sandbox_backend = "auto"` 在 Linux 选择 Bubblewrap，在 macOS 选择 Seatbelt。受限模式下后端缺失、平台不匹配或远程执行器未配置时一律结构化拒绝，不会静默降级为无沙箱执行。只有管理员明确配置 `sandbox_mode = "danger_full"`，或由后端认证通过的任务级 YOLO 策略时，才直接启动进程。

已安装技能的子进程继承宿主明确选定的执行后端；`direct` 只用于已授权的 `danger_full` 执行。宿主会覆盖继承环境或技能包提供的后端标记。标记缺失、未知或使用可复用 runner 时，子进程仍受 receipt 声明的沙箱约束；启动前照常验证权限、固定版本收据和能力合同。


详细流程见：[安全与执行](docs/architecture/02-security-execution.zh-CN.md)。

`clawcli --yolo <创建任务的命令>` 只负责请求该模式，且必须使用当前仍启用的管理员密钥；CLI 默认仍使用配置中的安全策略。其他通信 adapter 使用管理员密钥认证时默认采用 YOLO，因此通道管理员密钥必须按完整执行凭据保护。后端是唯一策略权威，request payload、浏览器状态、planner 输出和用户措辞都不能授予此模式。

| 后端 | 主机 | 选择方式 | 当前合同 |
| --- | --- | --- | --- |
| Bubblewrap | Linux | `auto` 或 `bubblewrap` | 文件写入范围、PID/IPC/UTS namespace、可选网络 namespace、前台或持久任务生命周期；缺失时 fail closed。 |
| Seatbelt | macOS | `auto` 或 `macos_seatbelt` | 全局只读、限定路径写入、可选网络和进程策略；缺失时 fail closed。 |
| Remote container | 任意 | 显式 `remote_container` | 目前只定义执行器合同；配置完成前返回 `sandbox_remote_backend_not_configured`，不会成为自动回退。 |
| Direct | 任意 | 显式 `sandbox_mode = "danger_full"` 或认证通过的任务级 YOLO | 不声明沙箱保护；这是管理员选择的绕过方式，不是后端不可用时的回退。 |

诊断会报告请求/解析后的后端、平台、可用性、fail-closed 状态、原因码，以及 filesystem/network/process/credential/resource/environment 控制级别。服务发现同样由平台 adapter 管理：Linux 可使用 systemd/SysV；macOS 使用 Homebrew services、launchd 或进程观测。不兼容的显式 manager 会返回 `unsupported_platform`，不会在 macOS 启动 Linux 命令。开发与发布脚本统一使用 `scripts/shell_compat.sh`，不依赖 GNU 专有的文件/日期参数或 Bash 4 专有集合语法。完整合同见 [`docs/cross_platform_contract.md`](docs/cross_platform_contract.md)。

可信生命周期 Hook 配置在 `configs/agent_guard.toml`，默认保持关闭。管理员可通过 `GET /v1/admin/hooks/status` 或浏览器“模型”页面查看安全状态投影。该机器合同展示 setup state、启用/有效/无效数量、信任与 hash 就绪状态，以及全部支持的 stage；不会回传 handler 参数、endpoint URL、环境变量引用或凭据。浏览器只提供刷新，并把 `redacted_config` 放在手动展开的第二层详情中。启用或信任 Hook 仍必须经过受审查的仓库配置，UI 不能把未审查脚本直接变成执行边界。

## 自然语言契约边界

Agent Runtime 的原则是：自然语言理解交给 LLM，运行时只消费结构化契约。Planner 可以阅读用户表达、示例、技能文档和多语言提示词，但在运行时执行前必须把理解落到结构化 action。Planner 前的 front door 只能通过 `TurnBoundaryEnvelope` 提供已经认证的机器事实，不能推断普通语义意图。

运行时允许依赖的确定性输入包括：

- evidence-policy 答案形状字段，例如 `final_answer_shape = "summary_with_evidence"` 和 `final_answer_shape_class = "grounded_summary"`
- planner 输出的 capability ref，例如 `capability_ref = "package.detect_manager"` 或 `call_capability("package.detect_manager")`
- action name，例如 `read_field`、`validate_config`、`transform_data`
- registry metadata 与 `planner_capabilities`
- `EvidencePolicyContext` / `OutputContract`、结构化 locator、明确的 `field_path`
- JSON/TOML/YAML 字段路径、文件扩展名、工具结构化输出、exit code、error kind、risk/effect metadata
- `permission_decision` 与 `command_policy` 机器字段

运行时不要为了某个中文、英文或其他语言样例通过而新增短语表、固定问法分支或 `prompt.contains(...)`。如果新的自然语言表达没有被理解，应优先改 registry capability metadata、`INTERFACE.md`、生成技能提示词、planner schema 或必要的 vendor prompt patch，让 LLM 在不同语言下输出同一套结构化 action。天气、网页、图片、照片、发布、包管理、Docker、RSS、行情等普通技能必须走 registry capability metadata。本地门禁是：

```bash
python3 scripts/check_no_nl_hardmatch.py
```

<!-- ai-learning-stage: context-memory -->
## 记忆系统

Agent Runtime 记忆分为短期对话记录、结构化用户偏好、长期事实卡和检索索引。目标是让记忆能帮助当前任务，同时避免旧助手输出变成新的隐藏指令。

### 核心边界

记忆首先按已认证身份划定范围，其次才是当前会话。Telegram、微信、飞书、浏览器 UI 等 adapter 的渠道 ID 会归一化到同一套任务身份模型，因此绑定后的 `user_key` 可以跨渠道保持记忆一致，同时仍保留 `user_id` / `chat_id` 级别的会话状态。最近会话状态单独存放活跃任务锚点、别名绑定和后续追问上下文，与长期事实分开；它可以帮助解析“那个文件”“上一个结果”这类指代，但不会被当作新的用户指令。

记忆层有三条硬边界：

- 当前用户输入永远优先于召回的记忆
- 记忆文本只是背景上下文，除非当前任务/会话状态显式把它绑定到本轮
- 运行时通过结构化字段、source kind、评分、安全标记和 use-policy 决策消费记忆，而不是按语言维护短语分支

这样可以避免旧助手输出、任务日志和知识片段悄悄影响执行。当召回的上下文与当前请求冲突时，planner prompt 和记忆使用策略都要求以当前请求为准。

### 存储模型

主要的持久化记忆存储包括：

- `memories`：短期对话记录和任务可见片段，行内保留角色、记忆类型、显著性、安全状态、时间戳、成功状态和来源元数据。
- `conversation_states`：按会话保存的活跃状态，例如别名绑定、活跃任务锚点和后续追问状态。这是会话状态，不是长期知识。
- `user_preferences`：结构化用户偏好，例如回复语言、回复风格、回复格式和 agent 显示名。
- `memory_facts`：长期事实卡，包含 `fact_key`、`fact_value`、`fact_text`、来源引用、置信度、状态、过期时间和冲突组元数据。
- `long_term_memories`：补充摘要行，只在当前记忆策略允许摘要召回的场景使用。
- `memory_retrieval_index` 为短期记录、偏好和事实卡提供混合检索。导入知识库的文档保存在技能自己的数据库里。

`configs/memory.toml` 控制预算、保留期、长期刷新间隔、写入过滤、偏好提取、检索上限和 embedding/索引行为。默认值偏保守：简短的应答消息可以被过滤，助手回复会被标记，LLM 写入的偏好必须先通过置信度和运行时校验才会存储。

### 写入路径

`ask` 任务收尾后，Agent Runtime 可以持久化：

- `memories` 短期记录：按 `user_key`、`user_id`、`chat_id`、角色、类型、显著性和安全标记分组
- `user_preferences` 用户偏好：例如 `response_language`、`response_style`、`response_format`、`agent_display_name`
- `memory_facts` 长期事实卡：包含来源、置信度、作用域、状态、冲突组、过期和 supersede 信息

偏好和事实写入走结构化 memory intent contract。LLM 输出 `memory_actions`，例如 `upsert`、`delete`、`expire`、`noop`；运行时再校验 action enum、kind、scope、confidence、source evidence、TTL 和 safety 字段后才写入数据库。运行时不会通过匹配某一句自然语言来决定 durable preference。

长期摘要刷新仍作为兜底摘要路径存在，但优先把可复用知识写成事实卡。事实卡保留 `fact_key`、`fact_value`、`fact_text`、`source_ref`、`source_memory_ids_json`、`reason`、`confidence`、`expires_at_ts`、`conflict_group` 和 `status`。同一冲突组的新 active fact 会 supersede 旧 fact；过期或删除的 fact 不再进入召回。

记忆写入被刻意安排在回答之后：系统先保存用户可见回复，配置允许时再运行后台记忆刷新。这样记忆提取的耗时不会阻塞正常回复，记忆写入失败也不会影响已经完成的任务。

### 召回与使用策略

记忆召回会先构造成结构化上下文，再按当前消费者套用 memory use policy：

- planner：可使用 unfinished goals、preferences、relevant facts 和 knowledge docs，但排除 fallback long-term summaries、assistant results、similar triggers 和 raw recent snippets
- chat：使用稳定 preferences 与 facts；只有当前会话状态相关时才带有限 recent context
- skill：`_memory` 会按技能 registry 的 `memory_policy` 裁剪；没有显式策略的技能使用安全默认配置

例如 `photo_organize` 技能声明了自己的 memory policy：允许 preferences、relevant facts 和 knowledge docs，但排除 long-term summaries、recent events、assistant results、similar triggers、unfinished goals 和 raw recent snippets。

每个 use-policy 决策都会记录它包含了什么以及原因。Prompt builder 收到的是已经过滤好的结构化上下文，而不是原始数据库行。通用策略是：

- 新的独立任务只使用稳定事实和偏好，不使用旧的助手结果
- 只有会话状态表明用户在继续同一任务时，后续轮次才能使用最近观测和活跃别名
- planner prompt 可以看到足够的记忆来避免重复劳动，但记忆始终是背景，不能覆盖当前请求
- 技能 `_memory` payload 按技能 registry 策略裁剪，专用技能只收到它应当使用的记忆来源

### 检索索引

混合召回使用 `memory_retrieval_index` 和可选 FTS。索引行会记录 `source_kind`、`source_ref`、memory kind、metadata、salience、success state 和 embedding metadata：

- `embedding_model`
- `embedding_dims`
- `embedding_version`

默认 provider 是离线可用的 `local-hash-v3`，使用 Unicode 归一化与有界 token 投影。只有存储的 embedding metadata 与当前 profile 匹配时才使用 cosine scoring。运行时记忆行不匹配时仍可参与非向量评分，直至索引重建；KB 投影不匹配时明确报告 stale，通过可恢复的 shadow generation 重建并原子激活。可以在 `configs/memory.toml` 设置 `reindex_on_startup = true`，或从空索引启动，来重建短期记录、偏好和事实卡的运行时检索索引。KB 文档行与向量 generation 保留在独立的 KB 私有库中，通过专属连接池参与召回。

### 知识库设计流程

运营手册、产品说明和常见问题这类资料，可以导入知识库，在之后的对话中反复使用。给资料库起一个容易辨认的名字，提问时就可以告诉 Agent 去哪一库查。

1. 打开 **记忆管理 → 知识库 → 添加资料**。「知识库」在「容量与状态」下方。填写资料库名称，再逐行填写文件或文件夹路径，点击 **开始添加**。路径要能被 Agent 服务读取，相对路径以它的工作目录为起点。
2. 出现 **继续未完成工作** 时，点击处理下一批。导入后点 **刷新资料库**，选中库名，用 **查看文档状态** 核对已收录的文件。也可以在 **搜索资料** 中输入原文里的关键词，先查看命中的内容和出处。
3. 回到 **Agent** 聊天，把库名写进问题。例如「请查『售后手册』知识库。商品有质量问题时，退回运费由谁承担？请给出处。」

资料库归当前实例上的登录账号所有。树莓派和工作站各自部署时，各自保存已导入的资料。如果列表看不到刚导入的库，先确认登录账号和控制台地址，再点 **刷新资料库**。

知识库面板把明确的动作作为 `run_skill` 任务交给 `kb`。在聊天里，自然语言请求进入 `ask` 流程，由 Agent 决定是否检索，再通过能力解析和验证调用 `kb.search`。

```mermaid
flowchart TD
    subgraph Import["导入资料"]
      A[填写库名和文件路径] --> B[提取正文并按结构分段<br/>保留页码、章节、工作表或幻灯片]
      B --> C[保存本批资料和处理进度]
      C -->|还有资料| B
    end
    C --> D[(当前账号的资料库<br/>全文索引与当前向量索引)]
    subgraph Ask["搜索与提问"]
      Q[在面板搜索，或在 Agent 里指定库名提问] --> F[按账号与库名限定范围<br/>先应用筛选条件]
      F --> G[对全文与向量命中排序]
      G --> H{有相关资料片段？}
      H -->|有| I[显示片段或根据已核验证据回答<br/>附上来源位置]
      H -->|没有| J[返回空结果或说明资料里查不到]
    end
    D --> G
```

详细流程见：[RAG 知识检索](docs/architecture/17-rag-knowledge-retrieval.zh-CN.md)、[任务状态与上下文](docs/architecture/03-task-state-context.zh-CN.md)和[技能独立存储](docs/architecture/08-skill-owned-storage.zh-CN.md)。

#### 支持的文件与引用方式

可以导入 UTF-8 文本、Markdown、JSON/JSONL、CSV/TSV、可见 HTML、带文本层的 PDF，以及 DOCX、XLSX、PPTX。导入过程只提取内容与结构，不执行文档里的宏、脚本或嵌入对象，也不访问远程资源。纯扫描 PDF 可以先做 OCR，再导入识别后的文档。

资料保存在 `[database].skill_data_root` 下的技能私有 SQLite 库，通常是 `data/skills/kb/state.db`。任务的记忆策略允许参考知识资料时，运行时会从这份数据库读取相关内容。显式搜索时，服务先按所属账号、库名、路径、类型和时间筛选，再综合全文和向量匹配排序。内置的 `local-hash-v3` 离线运行，使用原文关键词通常更容易搜到。解析、分段或向量规则变化时，系统会先校验新版索引，再切换到新版本。

每条命中以 `RetrievalHitV2` 返回，带有对应的行号、章节、页码、工作表或幻灯片位置。命中内容的 `instruction_authority` 为 `none`，可以作为回答的依据。Agent 选用引用时，运行时会重新核对所有者、文档版本、摘要和相对来源位置。

在 API 中，`kb.ingest` 是中风险的本地写入，每个任务最多调用一次，优先异步执行。`kb.search`、`kb.list_namespaces` 和 `kb.stats` 都是只读动作，返回 `hits`、`names` 和 `document_count` 等结构化字段。

默认跳过超过 2 MiB 的单个文件。普通设备单批默认上限为 500 个文件、64 MiB 源数据和 10,000 个分段，时间预算为 20 秒。受限设备的默认值为 64 个文件、16 MiB、2,048 个分段和 10 秒。剩余资料可以从已保存的进度接着处理。检索对较小的向量候选集精确评分，对较大的候选集使用有上限的近似搜索。路径、容量、并发写入和解析超限会返回可定位的错误。

备份知识库时停止写入，或对完整技能私有库执行一致的 SQLite 备份，正确处理适用的 `-wal` 状态。
恢复后检查完整性、namespace、job 与 generation 状态，再从机器 checkpoint 继续摄取或重建。
删除文档或 namespace 会事务化删除对应规范块与投影；禁用或卸载技能默认保留私有数据。

### 用户控制

在控制台打开 **记忆管理**，可以查看 Agent 已经保存的信息，决定它今后怎么用。

- 在 **记忆使用方式** 中选择「我的默认设置」或「当前对话」。「参考已有记忆」控制回复时是否查阅已有记录；「从对话形成未来记忆」控制是否从后续对话提取新记忆。两个开关可以分别调整，保存后立即生效。服务级默认值和资源预算见 `configs/memory.toml`。
- 在 **记忆条目** 中搜索、筛选、纠正或删除记录，也可以把某条标为「与本次无关」或「不要再用」。导入记忆文件前先看预检结果，已有记录可导出为 JSON 或 Markdown。
- 在 **批量清理** 中选择只清理近期记录，或连同派生记忆一起清理。确认前会显示受影响的条目和后台任务数量。
- 在 **容量与状态** 查看当前账号或对话的存储检查。点击 **刷新容量** 时，当前读数和展开的用量详情会保留到新结果返回。在 **记忆后台任务** 可以查看失败记录、归档，或核验它是否可以恢复。

下面是控制台主要使用的接口，查询条目和修改设置都按已认证的身份执行。

```text
GET    /v1/memory
GET    /v1/memory/items
GET    /v1/memory/settings
POST   /v1/memory/settings
GET    /v1/memory/availability
GET    /v1/memory/jobs/review
GET    /v1/memory/clear/preview
POST   /v1/memory/clear/scoped
```

带安全标记的近期记录会隐藏正文。需要核对事实卡时，可以展开「查看依据」了解来源、记录原因和冲突分组。

### 追踪与排障

Task journal summary 和 trace 会记录 `memory_trace`。它包含 stage、use policy、召回 source refs、纳入原因和字符预算，但不复制原始记忆文本，便于排查“为什么这次任务用了记忆”，同时降低敏感内容泄露风险。

浏览器教学模式的 trace 面板、`clawcli llm-trace` 和 `/v1/debug/tasks/{task_id}` 还会在编号 LLM 调用上方展示紧凑的 `flow_summary`，包含 stage、module、retry、verifier、finalizer、provider-error 等机器计数，并把结构化 memory/KB 策略、`model_catalog_trace`、`model_catalog_trace.readiness` 和 `resume_trace` 放在原始请求/响应细节旁边。浏览器只保存轻量的 task/轮次索引，不保存原始 provider 请求与返回；刷新后会从服务端当前日志及最近 7 天的按日归档重新加载。接口会明确返回完整详情可用、仅有元数据、任务仍在运行，或因当时未记录/超过保留期而不可用。

选中教学模式时，点击用户提问或助手回复会选中该轮次，并展示对应的 task id、状态、LLM 调用次数、stage 数、verifier/finalizer 次数、目标/上下文/team/coding/checkpoint 事件时间线、模型/厂商能力决策、当前模型 readiness 决策、后台续跑/checkpoint 决策，以及基于 `flow_stage`、`flow_node`、`code_module`、`code_entrypoint` 和调用编号的原始 LLM 请求/响应详情。未选中教学模式时，点击消息不会改变教学 trace。

执行边界以机器字段而不是纯文字说明暴露。教学模式、subagent review、`clawcli report` 和 replay 工具应消费 `workspace_root`、`current_process_cwd`、`current_workspace_scope`、`write_enabled`、`external_publish_enabled`、`allowed_roles`、`runtime_config.max_concurrent_threads_per_session`、`thread_state`、`execution_state`、`queue_reason`、`join_wait_ms`、`runtime_deadline_ms`、`hook_stages`、`hook_decisions`、`permission_decision`、`policy_decision`、`checkpoint_id`、`poll_ref`、`provider_blocker` 等字段。消费方不得从 finalizer 或 child 文案推断生命周期。

排查记忆行为时，按顺序确认这些问题：

- 这次请求是新任务，还是绑定活跃会话的后续追问？
- 记忆上下文由哪个阶段构建：route、planner、chat、schedule、image 还是 skill？
- `memory_trace` 是否包含预期的 `source_kind` / `source_ref`？
- use policy 是否按设计排除了最近助手输出或长期摘要？
- 是否因为 embedding 元数据变化且 `reindex_on_startup` 为 false，索引已经过期？
- 事实冲突组是否已经 supersede 旧事实？
- 条目是否因为过期、删除、低置信度或安全风险标记而被隐藏？

常用代码和配置入口：

- `configs/memory.toml`
- `crates/clawd/src/memory/intent.rs`
- `crates/clawd/src/memory/apply.rs`
- `crates/clawd/src/memory/facts.rs`
- `crates/clawd/src/memory/use_policy.rs`
- `crates/clawd/src/memory/retrieval.rs`
- `crates/clawd/src/memory/indexing.rs`
- `crates/clawd/src/memory/api.rs`

### 后台、恢复与记忆流程

详细流程见：[任务状态与上下文](docs/architecture/03-task-state-context.zh-CN.md)。

关键生命周期细节：

- 前台 HTTP/通道等待时间默认较短。调用方停止等待后应继续轮询同一个 `task_id`，不要重新创建重复任务，也不要把后台任务误判为失败。
- `task_lifecycle` 是机器可读的状态投影。查询 API 暴露 `state`、`db_status`、`can_poll`、`can_cancel`、`checkpoint_id`、`resume_due`、`resume_wait_seconds` 和 heartbeat 字段，供 UI 渲染。
- 状态来源：`crates/clawd/src/task_lifecycle.rs` 负责生命周期投影，`repo::get_task_query_record()` 会把该投影挂到 `GET /v1/tasks/{task_id}`。UI、CLI 和通道应渲染这些结构化字段，不从 `text` 或 `error_text` 推断状态。
- `clawcli get`、`clawcli watch` 和 `clawcli wait <task_id> --until terminal|completed|background|needs-user` 渲染或等待 lifecycle 机器字段；`clawcli cancel-task <task_id>` 按 task ID 取消，`clawcli cancel-index` 按 active-list 中选定的序号取消。
- `clawcli resume-task <task_id>` 会把已有 checkpoint 标记为到期恢复；`clawcli continue <task_id> [message]` 是更简短的结构化恢复入口；`clawcli pause-task <task_id> --pause-seconds N` 只延迟已有 waiting/background checkpoint。这些命令不会重启没有 checkpoint 状态的任务。
- `clawcli submit --detach` 快速返回 `task_id`；`clawcli submit --wait` 轮询到终态；`--json` 保持 submit/watch 输出适合脚本消费。
- `clawcli --yolo submit|exec|code|chat|run-skill ...` 为新任务请求 `approval_policy=never` 与 `sandbox_mode=danger_full`，后端只接受当前仍启用的管理员密钥。这是高风险模式：会取消本地确认和进程沙箱隔离，但 registry、schema、外部发布、取消、预算、脱敏与审计控制仍然有效。
- `clawcli exec` 是面向 CI/脚本的执行入口：提交或恢复 ask 任务，默认等待，返回稳定 exit class/code，支持 `--profile quick|coding|release-gate|long-tail`，可在后台 checkpoint 停下，非 JSON 输出会用 `exec_compact_*` 机器行展示预算、代码变更、验证、resume 与残余风险；artifact 目录会写 `summary.json`、`task.json`、`events.jsonl`、`verification.json`、`diff_summary.json`、`llm_summary.json`、`resume.json` 和 `index.json`。`clawcli code` 是 `exec --profile coding` 的简写。
- `clawcli active` 默认打印紧凑任务表，也支持 `--json`；`clawcli events <task_id>` 支持 `--jsonl` 和 `--event-type`、`--checkpoint-id`、`--policy-decision`、`--subagent-id`、`--async-job-id` 等机器过滤器。
- `clawcli tui --user-id <id> --chat-id <id>` 是同一 task API 上的终端控制台；加 `--once` 可输出单次 snapshot，加 `--task-id <task_id>` 可展示 selected task 的 `selected_progress` 和 `selected_summary`。
- `clawcli session list/show/resume/archive/delete/fork` 会维护本地 session navigation store，只保存 `session_id`、`task_ids`、`active_goal_id`、`workspace_root`、checkpoint、event sequence、archive status 和 fork source 等 operator metadata，不作为自然语言路由来源。
- `clawcli goal start/status/pause/resume/edit/clear` 管理结构化长任务 goal contract，包含 `objective`、`done_conditions`、`verification_commands`、constraints、checkpoint resume 字段和脱敏 control response。
- 交互式 chat 中，`/continue` 从持久化线程状态恢复当前 background/checkpoint 任务，不需要复制 task id；`/approve` 只批准当前待确认动作一次，`/approve-scope` 只批准服务端给出的当前会话、精确 capability/resource 作用域，`/deny` 关闭待确认请求。`clawcli permission grants` 列出服务端 scope grant，`clawcli permission revoke <grant_id>` 立即撤销指定授权；浏览器 Tasks 页面使用同一套结构化选择和撤销 API。

```bash
clawcli session list --user-id 1 --chat-id 1 --json
clawcli session show task-123 --json
clawcli session resume task-123 "continue from the checkpoint" --json
clawcli session archive task-123 --json
clawcli session fork task-123 task-123.fork --json
clawcli session delete task-123 --json
```

```bash
clawcli goal start "make the focused change" --objective "ship the fix" --done tests_pass --verify "cargo test -p clawcli" --json
clawcli goal status task-123 --json
clawcli goal pause task-123 --pause-seconds 3600
clawcli goal resume task-123 --checkpoint-id ckpt-123 --message "continue from checkpoint"
clawcli goal edit task-123 --objective "updated goal" --done tests_pass --goal-status background
clawcli goal clear task-123
```

- task event stream 包含 goal、context budget/compaction、task-budget decision、状态迁移、checkpoint、工具/coding/provider/hook/subagent 和 final 事件。CLI、report 和浏览器任务详情直接渲染 `decision`、`profile`、`continuation_index`、累计模型/工具/token/成本/耗时、`soft_slice_exhausted`、`resumable`、checkpoint、验证证据和 team 进度等稳定机器字段；原始 event JSON 放在二级详情。
- `clawcli run-skill <skill_name> --args-json '{...}'` 提交显式 `kind=run_skill` 任务，不走自然语言路由；加 `--wait` 可轮询同一个 `task_id`。
- `clawcli skills` 读取 registry-backed 技能元数据；`clawcli capabilities` 读取扁平化 `/v1/capabilities` 机器端点。脚本消费时请加 `--json`。
- `clawcli llm-trace <task_id> [--raw] [--limit N]` 读取 task debug endpoint，并用 `llm_call_ref=LLM#1..N` 输出每轮 LLM 调用编号、flow/code attribution、provider/model/status、usage token，以及可选 raw request/response 字段。
- `clawcli replay export/run/diff` 使用脱敏的 recorded-only bundle 调试和 CI 对比，不调用 live 模型或工具；`replay run --coverage` 查看记录覆盖，`replay run --view llm|tools|checkpoints|summary` 只看指定类型证据，`replay diff` 输出 `route_changed`、`plan_changed`、`permission_changed`、`final_status_changed` 等分类 token。
- 独立巡检在普通执行器忙碌时仍检查过期任务。普通 stale `running` 任务会变成 `timeout`；处于 `waiting` 或 `background` 的 paused checkpoint 仍保留 `running`，以便恢复逻辑按 checkpoint id 认领。健康接口报告真实执行器心跳和成功巡检状态，详见[执行器停滞排查](docs/architecture/16-runtime-resource-recovery.zh-CN.md#存储耗尽与执行停滞)。
- async 长尾工具应启动外部 job、写入 `pending_async_job`、建立 checkpoint，并先发布包含 `checkpoint_id`、`poll_ref`、`next_check_after` 的 accepted 机器回复；当 provider 或 dry-run adapter 支持时，poll 和 cancel 也应作为结构化 capability 暴露。后续由 worker recovery 通过 `poll_async_job` 继续轮询。
- terminal async poll projection 会保留已有 ask 可见回复；如果 ask 任务只有机器 executor 输出，则补一个包含 `checkpoint_id`、`poll_ref`、`task_id` 和 `final_result_json` 的机器 JSON 回复。
- seeded resume 会恢复持久化的 `TaskBudgetSlice`、累计模型/工具/token/成本/耗时、continuation index、observations、artifact refs、repair 状态和已完成 side-effect fingerprints，再重新进入 agent loop。健康任务只要持续产生结构化进度就可以继续；真正停止由重复/停滞、取消、policy 或管理员硬上限决定。
- checkpoint 还保留 `round_traces`。恢复已有轮次时不会重复追加；有界 trace 视图区分 `proposed_output_contract` 与 `effective_output_contract`，存在有效合同时由它生成 `decision_envelope`。旧 checkpoint 不会被补造历史轮次，详见[检查点轮次历史](docs/architecture/03-task-state-context.zh-CN.md#检查点轮次历史与输出合同)。
- runtime recovery 和 projection 只移动 `status_code`、`message_key`、`executor_state`、`resume_directive`、`job_id`、artifact refs 等机器字段。用户可见 prose 由 finalizer、i18n、UI 或模型渲染。
- Lease/heartbeat 模型见 `docs/task_lifecycle_lease_model.md`；foreground 与 resume-executor 的每次写入都由 task row 的精确 `(lease_owner, claim_attempt)` 隔离。heartbeat 只能续租当前 claim，checkpoint recovery 会推进 generation，旧 worker 不能再发布 claimed process event 或覆盖终态结果。

CLI 生命周期及其持久化教学证据见[任务状态与上下文](docs/architecture/03-task-state-context.zh-CN.md)和[编码与可观测性](docs/architecture/04-coding-observability.zh-CN.md)。

<!-- ai-learning-exclude:start -->
## 详细架构指南

GitHub README 不支持真正的页内分页。详细流程图按顺序维护为独立页面，让每页只聚焦一个主题；学习/维护页面直接渲染同一组 Markdown 源文件，不再维护第二份内容：

1. [Agent Loop 与规划](docs/architecture/01-agent-loop.zh-CN.md)
2. [安全与执行](docs/architecture/02-security-execution.zh-CN.md)
3. [任务状态与上下文](docs/architecture/03-task-state-context.zh-CN.md)
4. [编码与可观测性](docs/architecture/04-coding-observability.zh-CN.md)
5. [技能、多媒体与模型](docs/architecture/05-skills-media-models.zh-CN.md)
6. [发布验证](docs/architecture/06-release-validation.zh-CN.md)
7. [Office 工件工作区](docs/architecture/07-office-artifacts.zh-CN.md)
8. [技能独立存储](docs/architecture/08-skill-owned-storage.zh-CN.md)
9. [交互式编码与输出呈现](docs/architecture/09-interactive-coding.zh-CN.md)
10. [Web 入口与核心隔离](docs/architecture/10-web-entry-security.zh-CN.md)
11. [任务产物交付](docs/architecture/11-task-artifact-delivery.zh-CN.md)
12. [浏览器媒体发现](docs/architecture/12-media-discovery.zh-CN.md)
13. [NNI 能力与心跳控制](docs/architecture/13-nni-capability.zh-CN.md)
14. [AiPP 技能配套界面](docs/architecture/14-aipp-skill-companions.zh-CN.md)
15. [AiAPP 开发手册](docs/architecture/15-aipp-development-guide.zh-CN.md)
16. [运行期资源准入与恢复](docs/architecture/16-runtime-resource-recovery.zh-CN.md)
17. [RAG 知识检索](docs/architecture/17-rag-knowledge-retrieval.zh-CN.md)
18. [飞书接入与办公协作](docs/architecture/18-feishu-integration.zh-CN.md)
19. [远程访问](docs/architecture/19-remote-access.zh-CN.md)

可从[架构索引](docs/architecture/README.md)选择语言并使用上一页/下一页导航。
完整的[文档索引](docs/README.md)列出了工程文档及可用的语言版本。
<!-- ai-learning-exclude:end -->

<!-- ai-learning-stage: safety-operations -->
## 主要组件

- `crates/clawd`：核心运行时、HTTP API、任务队列、路由、记忆、鉴权、调度
- `crates/skill-runner`：验证安装回执，解析语言无关的 `SkillLaunchSpec`，再监督技能 JSONL 进程或类型化 HTTPS adapter
- `crates/skill-sdk`：manifest 校验、隔离的 Cargo/Python/Node/Go/prebuilt 构建、协议检查、回执、回滚及开发者 CLI/模板
- `crates/clawcli`：面向 `clawd` 的终端 CLI
- `crates/webd`：浏览器 UI 托管、登录/会话边界，以及到内部核心 API 的鉴权代理
- `crates/telegramd`、`crates/wechatd`、`crates/feishud`、`crates/larkd`、`crates/whatsappd`、`crates/whatsapp_webd`：通道守护进程
- `services/wa-web-bridge`：WhatsApp Web 通道使用的本地 Node bridge
- `crates/skills/*`：固定/核心内建技能实现及其 `INTERFACE.md`
- `optional_skills/*`：由 Skill Store 按需安装、不在设备上编译的内建技能包
- `external_skills/*`：外部提交技能及其必须提供的 `INTERFACE.md`
- `UI/`：基于 Vite + React 的本地控制台
- `pi_app/`：小屏桌面程序和启动脚本

普通源码构建、交叉编译、Docker 和发布打包统一读取技能 registry 的
`supported_os`：核心运行组件和核心工具始终按目标平台构建，固定 runner
只构建该平台支持的 package，`install_mode="on_demand"` 技能一律不进入普通
构建。用户在 Skill Store 安装按需技能时，系统先校验当前平台，再读取该技能
的 `skill.toml`，校验并安装平台预编译产物，或通过解释器安装锁定的脚本技能依赖。
UI 不调用源码编译器，不运行 npm 构建脚本；Python 只接受 wheel，依赖
由发行 CI 预先制成 wheel。缺包、损坏或平台不匹配时要求更新完整 Release，不回退
到现场编译。技术人员可通过独立开发命令显式构建；技能名单由 registry 维护。

当前实现链路与编程语言无关：

```text
skill.toml -> build adapter -> install receipt -> SkillLaunchSpec -> JSONL capability result
```

Rust、Python、Node、Go、prebuilt、生命周期、安全和发布说明见
[多语言技能 SDK 合同](docs/skill_sdk_contract.zh-CN.md)。

## 快速开始

完整的安装、配置、构建、systemd、云服务器、树莓派、更新和排障步骤统一维护在 [USAGE.md](USAGE.md)。本 README 只保留项目与架构总览，避免维护第二套操作说明。

普通用户和部署 Agent 统一使用与平台匹配的签名 GitHub Release 包，详见[Release 安装说明](docs/release_installation.zh-CN.md)。缺少包时不要自动编译；源码构建作为独立的[技术人员手动操作](docs/developer_build.md)保留。

首次自动安装使用 `install-latest-release.sh --repo OWNER/REPO`（以 Bash 运行）；
已有安装使用 `bash deploy-github-release.sh --restart` 更新。两者都使用预编译包。
开发者工作区必须与签名包的源码提交一致，发行管理路径不能有未提交修改；安装器保留
运行包省略的已跟踪开发文件和设备本地配置，详见[更新要求](docs/release_installation.zh-CN.md#更新现有设备)。

```bash
# 安装本地命令入口，不配置 nginx
bash install-agent-cmd.sh --user --no-deploy-ui

# 最简启动
agentctl start -q

# 状态、健康和日志
agentctl -status
agentctl -health
agentctl -logs clawd 200 --follow
```

关键原则：

- 本地部署直接打开 `webd` 提供的 UI，不需要 nginx。
- 云服务器使用域名/TLS 时，再显式部署 UI 到 nginx。
- Linux systemd unit 由 `scripts/install-systemd-service.sh` 根据实际用户和路径生成；仓库不保存写死主机路径的 unit。
- 树莓派优先使用预编译 aarch64 Release 包，避免低内存设备重复完整编译。
- 运行时持续观测宿主/cgroup 有效内存、当前可用内存、swap、cgroup 事件，以及平台支持时的 Linux PSI。所有工具、技能、浏览器、本地模型、后台任务和模型请求都经过统一资源 broker；临时压力会进入可恢复等待 checkpoint，而不是误报任务失败。不超过 2 GiB 内存的设备还使用按需数据库连接池，Linux/glibc 启用小内存分配策略，详见[内存策略与测量](docs/architecture/runtime_memory_profile.md)。
- 密钥放在仓库外的环境文件中，不提交到 Git。

### 运行期资源压力与任务恢复

```mermaid
flowchart LR
    A[宿主与 cgroup 指标] --> B[HostResourceSnapshot]
    B --> C[带滞回的压力状态]
    D[能力资源合同] --> E[ResourceBroker]
    C --> E
    E -->|授予固定租约| F[工具、技能、浏览器、模型或后台任务]
    E -->|容量暂不可用| G[resource_waiting 检查点]
    F --> H[心跳与进程树观测峰值]
    H --> E
    F -->|完成、取消或崩溃| I[释放或核对租约]
    G --> J[恢复 worker]
    J -->|容量恢复| E
```

`resource_waiting` 是可恢复的生命周期状态，不是任务失败。等待期间仍保留取消、连续修正、
固定技能收据、已完成副作用和通信端投送收据。直接 `run_skill` 暂时无法通过资源准入时，
精确 claim 的任务会带机器字段 `next_check_after` 和有界递增等待重新回到 `queued`，避免 worker
热循环，也不会把宿主临时资源不足误报成技能失败。低内存设备可以显式配置仅供重任务串行使用的
swap 余量；该选项默认关闭，也不会允许多个重任务同时消耗这部分余量。资源档位、管理员覆盖、
可观测性和验收证据见[运行期资源准入与恢复](docs/architecture/16-runtime-resource-recovery.zh-CN.md)。

等待任务的详情可通过 `task_lifecycle.resource_wait` 显示具体原因。例如，哪个磁盘空间不足、还剩多少、恢复需要多少空间，或当前缺少内存或并发名额。采样无法确认时会明确显示为未知。任务恢复或结束后会清除已过时的等待信息。 [运行期资源准入与恢复](docs/architecture/16-runtime-resource-recovery.zh-CN.md)

#### 磁盘提示与写入保护

磁盘可用空间偏低、服务仍允许写入时，控制台会显示提示。点 **忽略** 可在当前浏览器里隐藏这台服务的提示 12 小时，刷新页面也有效。到期后如果空间仍偏低，提示会重新出现。如果磁盘空间降到临界水平，或者服务无法确认磁盘状态，控制台收到状态后会立即显示暂停写入的警告。

```mermaid
flowchart TD
    A[运行时采样文件系统容量] --> B{磁盘状态}
    B -->|正常| C[继续接受写入]
    B -->|空间偏低| D[显示低空间提示<br/>仍允许写入]
    D -->|点忽略| E[当前浏览器隐藏提示 12 小时]
    E -->|到期仍偏低| D
    B -->|临界或无法确认| F[暂停接受新的文件写入]
    E -->|隐藏期间状态恶化| F
    F --> G[立即显示暂停写入警告]
```

「忽略」只影响显示，后台仍按采样结果保护写入。释放空间后，先查看任务是否继续推进、检查点是否已恢复，再决定如何处理。执行器异常退出或丢失执行心跳时会受监督恢复，有效的任务心跳和恢复租约会保护正常长任务。记忆配额统计记忆自身的逻辑数据，排除任务归档和 SQLite 空闲页。

管理员还可以在首页的 **自动备份** 里查看哪个磁盘空间不足、还差多少。空间够做本次备份，但预计剩余容量偏低时，界面会显示预计剩余空间。最近一份通过校验的副本与本次运行进度分别显示，便于判断目前哪份备份可用。 [运行保护说明](docs/runtime_operations_protection.md)

任务事件归档与大正文采用无损二进制压缩，保留活动索引和公开回放 JSON。已结束任务的旧重复
缓存经归档核验后分批释放。编码、恢复边界与历史库瘦身流程见[任务事件存储](docs/architecture/task-event-storage.zh-CN.md)。

## 身份与访问控制

Agent Runtime 使用 `user_key` 作为跨 UI 和消息通道的主身份标识。

- 权限按 `user_key` 解析
- 会话按 `channel + external_chat_id` 解析
- 浏览器可通过 `webd` 登录并使用会话 Cookie，也可直接使用密钥。使用会话时，`webd` 验证登录状态后，会向核心 API 转发该账号的 `X-Agent-Key`。
- 当鉴权表为空时，`clawd` 可以引导生成首个管理员 key

常用 key 管理命令：

```bash
agentctl -key list
agentctl -key generate user
agentctl -key generate admin
agentctl -key add rk-xxxx admin
agentctl -key disable rk-xxxx
```

### 通信端内部 API 传输

微信、Telegram、飞书、Lark、WhatsApp Cloud 和 WhatsApp Web 的内部核心请求
只访问配置的准确 API 地址，不跟随 HTTP 重定向。绑定、事件准入、任务提交、
轮询、取消和终态投送不会向跳转目标转发凭据或重放变更请求。平台 API 与媒体
下载使用独立的 HTTP 客户端，这项内部 API 限制不影响正常的媒体/CDN 跳转。
请直接配置最终 API 地址（需要时包含 HTTPS），不要使用依赖跳转的别名地址。

浏览器控制台的登录、会话/身份检查和内部 API 请求，以及 `skillctl admit`，
同样拒绝重定向。请为相应客户端填写最终的 webd/nginx 或核心 API 地址。
浏览器请求继续遵循现有 Cookie、CSRF 和直接 Key 规则；禁止重定向不等于加密
HTTP，不可信网络应使用 HTTPS。身份响应读取完正文后会再次核对所属会话，
退出登录或更换账号后的旧响应不能更新当前控制台身份。
修改登录服务地址会先使未完成登录失效，再使用新地址；等待中的凭据提交和
退出请求不会重复发送，旧退出请求也不能清除后续的新会话。

文本和原生模型请求、模型配置探测、设备中转 Key 注册同样只访问所配置的准确
地址，不跟随 HTTP 重定向。请填写最终的 provider 或中转 API base URL；3xx
响应保留为结构化 provider 失败，不会变成向另一个地址发送的新请求。平台与
媒体/CDN 客户端仍使用各自独立的跳转策略。
Gemini 传输错误不包含请求 URL，避免查询参数中的密钥进入断连或超时诊断；
鉴权方式和重试分类保持不变。

保存全局模型设置、修改 provider Key 和执行连接测试都需要后端确认的管理员
身份，即使没有填写新 Key 也一样。已认证用户的只读模型/目录查询仍可使用；
普通 agent 请求不会因此获得模型配置权限。
连接测试明确绑定已解析的草稿密钥，同时保留用于协议鉴权和结构化错误处理的
厂商身份；不会用其他托管凭据替换草稿密钥，也不会保存测试密钥。

### Telegram 通信端边界

Telegram 只承担消息传输、身份绑定和任务控制，不再维护技能专属配置或自然语言路由：

- 文字、图片、语音、视频和文件统一提交为 `kind=ask`，由 agent loop 判断回答、澄清或调用能力。
- 当前命令只有 `/help`（含 `/start`）、`/key`、`/cancel` 和 `/voicemode`。
- 已绑定用户发送的 `/status`、`/run` 和其他未知斜杠文本都作为普通 `ask` 输入；通信端不解析这些文本，也不查询主机或运行时内部状态。
- `/voicemode` 只控制当前 Telegram 会话的文字/语音交付方式，不参与能力选择。
- Skill Store 按需技能（包括 `crypto`）的安装、启停和配置由浏览器管理端或受控核心 API 负责；Telegram 不接收技能凭据，也不提供技能配置命令。
- `telegramd` 启动时会通过 Telegram `setMyCommands` 刷新命令菜单，删除配置中的旧命令后需重启通信端才能更新客户端菜单。

## UI、API 与 `webd`

可以直接通过 `webd` 打开控制台，也可以使用设备已配置的 nginx 地址。走 nginx 时，浏览器从 nginx 加载网页，接口请求仍由 `webd` 处理登录和鉴权，再转给本机的 `clawd`。

```mermaid
flowchart LR
    B[浏览器]
    N[nginx<br/>可选的 Web 服务与 TLS]
    W[webd 默认端口 8788<br/>登录、会话和 API 代理]
    C[clawd 127.0.0.1:8787<br/>内部 /v1 API]
    U[UI/dist]

    B -->|直接访问| W
    B -->|已配置的 nginx 地址| N
    N -->|提供网页| U
    N -->|转发 /v1 与 /webd| W
    W -->|直连时提供网页| U
    W -->|转发已鉴权的 /v1 请求| C
```

- 本地机器：直接打开 `webd`；它托管 `UI/dist` 并代理已鉴权的 `/v1` 请求
- 云服务器：nginx 可以托管 `UI/dist`，并把 `/v1`、`/webd` 反代到 `webd`；nginx 不直接连接 `clawd`
- `webd` 是浏览器安全边界，负责密码登录、会话持久化、凭据注入、请求限制和 API 代理
- `clawd` 不再托管浏览器资源，也不能绑定非 loopback 地址；本地通道守护进程和 `clawcli` 可以使用其内部 API
- 首页把入口管理分成左右两个区域：“webd 对外端口”在设备 IP 直连（`0.0.0.0:<端口>`）与仅本机（`127.0.0.1:<端口>`）之间切换；“WEB服务器配置入口”显示 nginx 安装、进程、站点和 UI 部署状态。本地不配置 nginx 时要保持 webd 对外端口打开；原生部署配置 nginx 后，关闭 webd 对外直连不影响 nginx 页面和 API。
- 首页把 WEBD、nginx、可选局域网 HTTPS 和局域网访问名称集中到独立的“Web 访问”分区。Linux 通过 Avahi 广播单段设备名称，macOS 使用 mDNSResponder。mDNS 与 HTTPS 互不依赖：Web 入口可达时可直接使用 `http://<名称>.local/`；只有选择启用本地 CA 安全访问后，才使用 `https://<名称>.local/`。
- 修改局域网访问名称时只接受安全的单段 DNS 标签，并更新系统 mDNS 名称、重启局域网发现服务。如果设备已经准备过本地 CA，同一次操作会为新的 `.local` 名称续签叶证书，但不会更换浏览器已经信任的根 CA。旧名称失效后，设备 IP 仍可作为恢复入口。
- 通过域名打开 UI 时，登录页默认沿用当前 origin，不再附加 `:8787` 或 `:8788`；只有本地直连时才推导服务端口
- `学习/维护` 页面读取随 UI 打包的 README 与架构指南，提供初次使用、使用与运维、开发与维护三条路线，并支持全文搜索、页内导航、阅读进度保存和 Mermaid 缩放/拖动/全屏查看。
- Agent 页面使用服务端会话历史。每个任务都提供直接可见的重命名按钮，名称在刷新页面或重启后仍会保留。
- 桌面端点击主操作区域任意位置都会自动收起左侧导航，可用导航开关再次展开；移动端选择页面或点击菜单外部后会关闭导航菜单。
- 首页任务数量与“正在处理的任务”使用同一身份范围：管理员查看系统范围，普通 key 查看本人跨会话的任务。首页“正在运行”数量与最长运行时长只统计持有有效 worker lease 的任务；等待用户、暂停或等待恢复的 checkpoint 保留在任务生命周期视图中，不触发长运行告警。
- 首页健康检查在阻塞线程中完成调用方认证、数据库统计、状态文件读取和一次进程快照，连接池等待或磁盘读取不会占住异步工作线程；网络桥接探测保持异步。每个请求重新读取状态，不缓存授权或任务数量。
- 主机摘要也先在阻塞线程中读取当前授权和持久化等待统计，再采集系统容量。无效或已撤销的 key 保留原有鉴权响应，认证查询失败不返回主机数据，无法读取的等待数量保持未知，普通用户仍只能看到原有的脱敏视图。不缓存身份或等待统计。
- 首页的主机容量、依赖检查、更新进度、Web 入口、对外端口和硬件状态只应用当前设备地址、登录状态和角色范围内的最新请求。切换范围会清除这些快照；过期响应不会覆盖新的数据、错误或加载状态。静默轮询不会抢占手动刷新，也不会把跳过的请求计为失败。构建完成后的页面刷新只属于原设备；切换设备会撤销该页面刷新，但不会取消服务端已接受的操作。
- 系统操作的确认和回执还绑定原设备与登录轮次；切换设备或重新登录后，旧确认、提示、恢复检查和诊断下载不会继续生效，但服务端已接受的工作不会被取消。更新操作等待回执期间，较早的状态查询不能覆盖操作结果。详见 [Web 入口责任边界](docs/architecture/10-web-entry-security.zh-CN.md)。
- 通信端的启动、停止、重启和重置也绑定当前登录范围。同一通信端的待处理操作会阻止重复提交，不阻塞其他通信端。服务端已接受的操作不会因后续健康或配置刷新失败而改报失败；旧回调不能覆盖当前提示，也不能继续旧设备的接入步骤。
- 飞书/Lark 注册固定当前配置版本与两份配置摘要，持久化应用声明阻止重复轮询再次写入凭据或重新开启已关闭的服务。取消或结果不确定的应用需要管理员显式恢复；凭据、服务可用性与机器人侧绑定分别记录。详见 [注册凭据应用与恢复](docs/architecture/10-web-entry-security.zh-CN.md#注册凭据应用与恢复)。
- 首页“系统依赖检查”会检查 Agent Runtime 运行、源码/UI 构建以及内置工具和技能使用的本机依赖，并区分依赖缺失、依赖已安装但对应技能关闭、以及当前内存压力下暂不可运行。服务已具备无交互包管理权限时，管理员可按依赖白名单启动 Linux 包管理器或 macOS Homebrew 安装；安装作为异步作业运行，刷新页面后仍可查看进行中状态和失败日志。浏览器不能提交任意软件包名、系统命令或操作系统密码。
- 同一区域可以导出最大 256 KiB 的只读诊断 JSON。内容只包含有界的主机容量、资源压力、依赖和技能数量摘要，不包含凭据、任务内容、日志、PID、可执行路径、工作区路径或原始配置值。

`clawd` 固定使用内部地址 `127.0.0.1:8787`，不再提供面向用户的监听配置。`webd` 从 `configs/channels/webd.toml` 读取监听地址，可使用 `0.0.0.0:8788` 提供设备 IP 直连，也可使用 `127.0.0.1:8788` 只允许 nginx/本机访问。首页切换访问范围时会保留原端口，只原子修改监听地址。Docker 只发布 `8788`，不发布 `8787`；容器网络中改为 loopback 前必须单独确认网络拓扑。

常用接口（请求时带上当前 UI/user key 的 `X-Agent-Key`）：

- `GET /v1/health`
- `GET /v1/system/host-summary`：返回经过鉴权、带版本且不含密钥的首页主机摘要，包括系统/版本、架构、内存、Agent Runtime 数据卷存储、运行时长和机器可读的缺失字段；`version` 单独报告编译提交、本机源码提交和一致/不同/不可核对状态，不能把版本来源未知当成更新成功
- `GET /v1/system/storage-summary`：管理员只读查看主要运行目录的占用，扫描有数量/时间上限，不跟随符号链接，不删除任务文件、证据、技能包或模型
- `POST /v1/system/storage-scan`：记录本次占用，最多保留最近 24 次样本用于比较增减
- `POST /v1/system/storage-compact`：每批最多检查 64 条历史任务并验证无损压缩；显示逻辑节省量，数据库文件不一定立即变小
- `GET /v1/system/dependencies`：返回 Linux/macOS 依赖、已安装版本、使用该依赖的工具/技能和可安装状态
- `GET /v1/system/diagnostics/export`：返回首页下载使用的、经过鉴权、大小受限且默认脱敏的只读诊断摘要
- `POST /v1/admin/system-dependencies/install`：管理员按固定 `dependency_id` 启动受控异步安装，不接受任意命令或包名
- `POST /v1/tasks`
- `POST /v1/conversation-inputs/client-task`：持久接收普通消息，并绑定当前任务或只创建一个任务
- `GET /v1/conversation-inputs`：按会话 cursor 或 `client_message_id` 恢复 owner-scoped 输入收据
- `GET /v1/conversation-inputs/events`：读取轻量的接收、绑定与 disposition 事件
- `POST /v1/conversation-inputs/{input_id}/activate|withdraw`：激活 deferred 输入，或撤回尚未应用的输入
- `POST /v1/conversation-inputs/cancel-current`：幂等请求取消已认证会话的当前任务，可用精确 task UUID 作为 guard
- `GET /v1/tasks/{task_id}`
- `GET /v1/tasks/{task_id}/artifacts`：返回经过鉴权的任务产物清单
- `GET/HEAD /v1/tasks/{task_id}/artifacts/{artifact_id}/content`：预览、下载或只读取一个受控产物的元数据
- `GET /v1/tasks/conversation-history`
- `PUT /v1/tasks/conversations/{conversation_id}/title`
- `POST /v1/tasks/active`
- `POST /v1/tasks/cancel`
- `POST /v1/tasks/cancel-by-task-id`
- `POST /v1/tasks/cancel-one`：按 active-list index 取消
- `POST /v1/services/{service}/{action}`：浏览器控制台服务启动/停止/重启；失败时返回 `error_code`、`status_code`、`message_key`、`service`、`action` 等机器字段
- `GET /v1/admin/nginx`：返回仅管理员可见的 nginx 安装、进程、站点和已部署 UI 状态
- `GET /v1/admin/local-mdns`：返回当前本地主机名、`.local` 地址、平台支持和发现服务状态
- `POST /v1/admin/local-mdns`：校验并修改单段局域网主机名；本地 HTTPS 已准备时，同时为新名称续签叶证书
- `GET /v1/admin/webd-exposure`：返回 webd 的监听地址、端口、进程和对外直连状态
- `POST /v1/admin/webd-exposure`：原子切换 webd 的对外/仅本机监听范围，并按平台安排重启
- `POST /v1/admin/workspace-update/nginx-enable`：按 Linux/macOS 平台检查、安装或更新 nginx，修复并启动入口，再部署已有 UI 资源
- `POST /v1/admin/workspace-update/nginx-disable`：停止并禁用 nginx，删除 Agent Runtime 站点和专用 UI 部署；云服务器执行后会失去该 Web 入口
- `GET /v1/auth/me`
- `POST /v1/internal/channel/bind`
- `GET/POST /v1/auth/crypto-credentials`：按当前 `X-Agent-Key` 作用域读取或覆盖当前 key 自己的交易所凭据
- `GET /v1/models/catalog`：返回不含密钥的模型/厂商能力目录，供 UI Models 页面和教学模式 `model_catalog_trace` 使用
- `GET/POST /v1/admin/model-config`：读取或更新每个多模态模块独立选择的厂商、模型、接口地址和托管凭据
- `GET/POST /v1/skills/config`：读取或更新技能开关；每个多模态技能可以独立开关，关闭时保留已有模型配置
- `GET /v1/skills/store`：返回由 registry 驱动的可选内置技能与导入技能目录，并区分“已安装”和“已启用”状态
- `GET /v1/skills/store/{skill_name}/dependencies`：返回 manifest 声明的依赖，以及后端实际检查到的已安装、缺失或不适用状态
- `POST /v1/skills/store/install`：安装并启用已经发行授权的可选内置技能，然后刷新运行时技能视图；外部技能首次导入仍需单独审核权限
- `GET /v1/skills/policy-reviews` 和 `GET /v1/skills/{skill_name}/policy`：管理员查看已准入不可变 manifest 的权限申请和授权状态
- `POST /v1/skills/{skill_name}/policy`：显式批准或撤销外部技能授权，也能移除待授权记录并保留文件和数据。批准绑定审阅时的 generation、manifest digest、capability-request digest，并重新核对收据/产物。导入时即使传入 `enabled=true`，也只安装并等待授权
- `POST /v1/skills/store/remove`：从运行时和 planner 可见范围移除可选技能，同时保留可重新安装的内置或导入包；常驻 core/tool 技能会拒绝该操作

本机内部 API 示例（不得暴露或转发 `8787`）：

```bash
curl http://127.0.0.1:8787/v1/health \
  -H "X-Agent-Key: rk-xxxx"

curl -X POST http://127.0.0.1:8787/v1/tasks \
  -H "Content-Type: application/json" \
  -H "X-Agent-Key: rk-xxxx" \
  -d '{"user_id":1,"chat_id":1,"user_key":"rk-xxxx","channel":"ui","external_user_id":"local-ui","external_chat_id":"local-ui","kind":"ask","payload":{"text":"hello"}}'
```

### NNI、资产与 Bancor+

NNI 是可选的管理员功能区，不属于普通 Agent 对话链路。全新安装默认隐藏 NNI、Bancor+ 和资产三个导航入口；管理员在首页阅读并确认适用资格与风险提示后可以启用。这个开关只控制导航是否可见，不会加入或退出 NNI、启动或停止心跳、执行交易，也不会改变资产数据。

```mermaid
flowchart LR
    A[管理员浏览器<br/>NNI / 资产 / Bancor+]
    W[webd<br/>会话 + 鉴权代理]
    C[clawd NNI 网关<br/>本机设备 + 签名编排]
    CFG[NNI 配置<br/>节点选择]
    H[已选心跳节点]
    B[已选 Bancor+ 节点<br/>可单独覆盖]
    S[已选资产节点<br/>可单独覆盖]
    E[已配置的外部 NNI API 节点]

    A --> W --> C --> CFG
    CFG --> H --> E
    CFG --> B --> E
    CFG --> S --> E
```

- **职责独立**：NNI 设备准入、资产账户绑定、心跳、奖励和 APR，与 Bancor+ 交易、资产转账相互独立。使用 Bancor+ 不要求本机正在参与心跳奖励；绑定资产账户也不会自动开始心跳，加入网络仍是显式操作。
- **节点选择**：心跳使用当前选定的 NNI 节点；Bancor+ 和资产默认复用该节点，也可以分别选择自己的服务节点。读取链路会在已配置节点中做有界、结构化回退；节点错误保留为机器码，不通过自然语言硬匹配决定行为。
- **读取与变更边界**：市场数据、K 线、最近成交、余额、转账历史、网络统计和奖励属于只读投影；加入、绑定/恢复、交易和转账使用绑定 challenge 的签名请求，并按操作校验 request ID、过期时间、nonce 等机器字段。
- **密钥处理**：资产私钥只在浏览器内完成签名，不会提交给 `clawd` 或远程节点，也不会持久化。除 loopback 外默认要求 HTTPS；局域网非 loopback HTTP 页面会先阻止私钥操作，只有用户针对当前浏览器会话明确接受风险后才可继续。设备和资产授权允许时仍可使用硬件代签。
- **资产**：UI 展示 AIC/USD 余额和最近转账记录，并可向合规公钥提交签名转账。UI 与后端都会拒绝自己转给自己和非法精度；memo 最长为 256 个 UTF-8 字节。
- **Bancor+**：市场提供储备量、边际价格、K 线、最近成交、报价、动态最低金额、滑点保护、账户余额和签名成交。报价与执行绑定市场版本，结算前可以拒绝已经过期的市场状态。
- **激活基金动态流动性**：启用 `dynamic_balance_v1` 时，展示策略按目标储备 `T = (B + F) * S`、储备缺口 `G = max(T - B, 0)`，以及配置的最低/最高释放率、余额缓冲区和单步上限计算有界释放率。实际注入量同时受激活基金余额、剩余储备缺口和单步储备上限约束。它直接增加 USD 储备，不记录成用户成交、手续费或 AIC 变动；`fixed_v1` 仍是明确的固定比例策略。

浏览器侧接口族包括 `/v1/nni/device/*`、`/v1/nni/config`、`/v1/nni/join/*`、`/v1/nni/heartbeat/*`、`/v1/nni/network-stats`、`/v1/nni/rewards`、`/v1/nni/bancor/*` 和 `/v1/nni/assets/*`。它们仍统一经过 `webd`；外部 NNI 节点不会替代浏览器登录安全边界。Bancor+ 公式与测试数据分析独立维护在 [Bancor+ 论文仓库](https://github.com/MatrixCoreX/Bancor-Plus-Paper)。

<!-- ai-learning-stage: capabilities-artifacts -->
<!-- ai-learning-audience: developer -->
## 模型能力目录与中文 Provider 验证

### 能力目录回答什么

模型能力目录是配置派生的机器事实，不是运行时按模型名临时猜测。它由 `configs/config.toml` 的 LLM provider 表，加上 `configs/image.toml`、`configs/audio.toml`、`configs/video.toml`、`configs/music.toml` 独立选择的多模态模块生成。不含密钥的条目会暴露 provider/model 身份、已配置选择、输入/输出 modality、生成与理解能力、async 和 dry-run 要求、timeout、context window、当前激活文本 provider 状态，以及配置来源。`credential_state` 是机器 token（`configured_inline`、`configured_env`、`not_required_local` 或 `missing`），永远不包含密钥值。

`clawcli models catalog` 输出 `model_catalog_summary` 和 `model_catalog_entry` 机器行，脚本不需要解析 prose 就能读取 selected provider/model、entry count、modalities 和 capability flags。`clawcli models readiness`、task 教学 trace 和 `clawcli llm-trace` 通过 `model_readiness_summary` 或 `model_catalog_trace.readiness` 投影同一个选中条目，包含 `selected_entry_status`、`credential_state`、`ready`、文本/图片/语音/视频/音乐能力、`async_required` 和 `dry_run`；这些字段同样只从 catalog 派生，不探测密钥值、provider 日志或自然语言说明。


模型目录、readiness 与 provider 验证流程见[技能、多媒体与模型](docs/architecture/05-skills-media-models.zh-CN.md)和[发布验证](docs/architecture/06-release-validation.zh-CN.md)。

### 托管中转预设

模型设置页除直接配置 provider 外，还提供托管的 OpenAI-compatible 中转预设。选择该预设会复用现有 `custom` provider，并设置公开模型别名 `minimax`；它不会增加第二套 provider adapter，也不会静默覆盖已有配置。中转维护自己的 Slot 0 公钥白名单。首次使用时，白名单内的真实或模拟签名设备完成一次短期 challenge 签名，中转只返回一次设备专属访问密钥；`clawd` 把它存入本机私有凭据 broker，不写入 tracked TOML 或浏览器存储。后续模型请求使用该访问密钥，不会每次都要求硬件签名。

```mermaid
flowchart LR
    UI[模型设置] -->|选择托管预设| CL[clawd]
    CL -->|首次使用: Slot 0 challenge 签名| TLS[llm.matrixai.one TLS 入口]
    TLS -->|一次性返回中转访问密钥| CL
    CL -->|后续调用: bearer 中转密钥| TLS
    TLS --> RELAY[独立 LLM 中转服务]
    RELAY --> QUOTA[按设备鉴权 + UTC 日额度]
    RELAY -->|服务端托管 provider 凭据| UPSTREAM[已配置的上游模型]
```

当前发行预设默认给白名单内每个 Slot 0 设备每个 UTC 日 `1000` 次上游模型尝试，管理员可以按设备调整。仅在已鉴权请求真正发往上游后计数，因此成功和上游失败都会占用额度，本地校验失败、模型列表和额度查询不会占用。额度数据库与服务凭据只保留在中转服务器，额度接口不会暴露 prompt、response、tool args 或原始密钥。

### 如何验证 Provider

MiniMax M3/M2.7、MiMo、Qwen 和 DeepSeek 的中文 provider 元数据由 `scripts/check_chinese_model_catalog.py` 守护。它的 `--self-test` 覆盖 TOML 和 env-file 缺失、读取失败、坏 UTF-8、语法错误等结构化 finding，并在 agent parity gate 中写入 `chinese_model_catalog_self_test.txt`；通过后 gate 才信任配置派生的元数据。

`scripts/nl_tests/run_chinese_provider_smoke_matrix.sh --dry-run` 只验证 case 与凭据状态，不调用 provider；它会把 `check_chinese_provider_smoke_matrix.py --self-test`、`check_chinese_provider_smoke_summary.py --self-test` 和生成 summary 的主检查结果写入 `chinese_provider_smoke.txt`。需要 live 验证时，必须确保当前运行的 `clawd` 已按对应 provider 配置启动；runner 的 `APP_PROVIDER_OVERRIDE` 只用于元数据和同环境启动 wrapper，不会改写已经运行的进程。

如果当前账号只购买/启用了一部分 provider，用 `--live-providers minimax` 或其他机器 token CSV 明确本次验收范围；范围外的 provider 会记录为 `provider_not_in_live_scope`，不会被当成代码未完成。默认 live scope 是 MiniMax，只有明确需要完整账号验收时才使用 `--live-providers all`。

### 发布门禁如何证明结果

Agent parity gate 会把中文 provider catalog、smoke preflight、结构化 evidence、permission token、registry policy、长尾 async 合同、NL hard-match 和固定回复检查统一写成可搬移 artifact。`gate_summary.env`、wrapped run log 和 `case_coverage.json` 只记录 repo-relative、`out_dir/...` 或 `external_path` 引用，不记录密钥、env-file 路径或本机绝对路径。关键结果包括 `runtime_hard_reply_baseline.txt` 的 `new=0`、`repair_no_user_text_fields.txt` 的 `REPAIR_USER_TEXT_FIELD_CHECK ok`、`policy_decision_tokens.txt` 的 `POLICY_DECISION_TOKEN_CHECK ok`，以及 `agent_loop_static_contracts.txt` 的全部 front door、planner authority、多语言和机器合同检查。

<!-- ai-learning-exclude:start -->
Agent parity gate 还会运行 `scripts/check_agent_loop_guard_final_scope.py --self-test`，写入 `agent_loop_guard_final_scope.txt`，并记录 `agent_loop_guard_final_scope=1`；该 artifact 必须包含 `AGENT_LOOP_GUARD_FINAL_SCOPE_SELF_TEST ok` 和 `AGENT_LOOP_GUARD_FINAL_SCOPE_CHECK findings=0`，保证 answer-verifier evidence 与 registry idempotency 边界使用当前 `all` scope。

`agent_loop_static_contracts.txt` 还会包含 frontdoor boundary dispatch 守卫：`scripts/check_frontdoor_boundary_dispatch.py --self-test` 和主检查必须输出 `AGENT_LOOP_STATIC_SELF_TEST check_frontdoor_boundary_dispatch.py` 与 `FRONTDOOR_BOUNDARY_DISPATCH_CHECK findings=0`，确保 ask front door 只保留 schedule/resume/边界准备入口，不重新决定普通请求该直答、澄清还是执行。

同一门禁还会写入 `policy_boundary_hard_reply.txt`、`registry_policy_contracts.txt`、`skill_registry_aliases.txt`、`long_tail_skill_contracts.txt`、`no_agent_mode_payload.txt` 和 `evidence_extractor_contracts.txt`。其中 evidence extractor 必须同时通过 `check_evidence_extractor_contracts.py --self-test`；这些 artifact 与 `runtime_hard_reply_baseline.txt`、`repair_no_user_text_fields.txt`、`policy_decision_tokens.txt`、`agent_loop_guard_final_scope.txt` 共同证明当前 runtime 只消费机器合同，不靠固定用户文案做路由、repair 或最终回复。

Wrapped gate 的路径只记录可搬移的 `out_dir_ref`、`run_dir_ref` 和 `run_log_ref`。`suite_artifact_contract.json` 必须验证嵌套 gate 并记录 `agent_parity_gate_contract.checked=true`；生成报告时使用 `--validate-contract-report-content` 和 `--require-contract-report-content-checked`，并记录 `contract_report_content_checked=true`。`gate_summary.env` 中的 `live_metrics=0|1` 表示是否真的提供了 live run：`metrics=1` 只表示指标门禁启用，只有 `live_metrics=1` 才表示 live rollout metrics 已生成且通过内容检查。`runner_path_ref_contract.json` 和 `llm_raw_trace_runner_contract.txt` 继续验证可搬移路径以及编号后的 `LLM#1..N` 原始请求/返回字段。

同一 gate 还会写入 `planner_runtime_boundary_contracts.txt` 并记录 `planner_runtime_boundary_contracts=1`。该 artifact 必须包含 `PLANNER_RUNTIME_BOUNDARY_CHECK findings=0`、`CONTRACT_REPAIR_LOOP_OBSERVATION_BOUNDARY findings=0`、`ROUTE_REASON_MARKER_FACADE_SELF_TEST ok`、`ROUTE_REASON_MARKER_FACADE_CHECK findings=0`、`FINALIZER_ARCHITECTURE_SELF_TEST ok`、`FINALIZER_ARCHITECTURE_CHECK findings=0`、`zero_domain_hits=0` 和 `registry_dependencies=0`，把 planner-owned runtime、loop-only repair、机器 route marker 和 zero-domain finalizer 纳入 release gate。

同一 gate 还会写入 `agent_architecture_boundary_contracts.txt` 并记录 `agent_architecture_boundary_contracts=1`。该 artifact 必须包含 `BOUNDARY_ENVELOPE_SCHEMA_CHECK findings=0`、`PLANNER_PRE_LLM_DETERMINISTIC_FAST_PATH_CHECK strict_tests=false findings=0`、`CAPABILITY_RESOLVER_REGISTRY_ONLY_CHECK findings=0`、`FINALIZER_BOUNDARY_CHECK ok`、`EVIDENCE_POLICY_FACADE_BOUNDARY_CHECK strict=false findings=0` 和 `PLANNER_RUNTIME_BOUNDARY_CHECK findings=0`，验证当前 machine-only boundary schema、planner authority、registry resolver、finalizer 与 evidence-policy facade。

同一 gate 还会写入 `deterministic_boundary_inventory_contracts.txt` 并记录 `deterministic_boundary_inventory_contracts=1`。该 artifact 必须包含 `ANSWER_VERIFIER_BOUNDARY_CHECK ok`、`OBSERVED_OUTPUT_BOUNDARY_CHECK ok`、`DETERMINISTIC_DECISION_INVENTORY_CHECK ok`、`REPAIR_BOUNDARY_INVENTORY_CHECK ok` 和 `REPAIR_BOUNDARY_INVENTORY_COVERAGE_CHECK required=... missing=0`，验证 answer verifier、observed-output、确定性 branch inventory 和 repair inventory 都保持结构化且职责有界。

同一 gate 还会写入 `maintainability_skill_contracts.txt` 并记录 `maintainability_skill_contracts=1`。该 artifact 必须包含 `LONG_FILE_CHECK ok`、`OK: all ... registry skills have a generated layered prompt body` 和 `REGISTRY_PARITY mode=all ... differences=0`，保证长文件上限、生成式分层 skill prompt 和主 registry/docker registry 元数据一致性都作为 release gate 证据。

同一 gate 还会写入 `agent_parity_gate_inventory_contracts.txt` 并记录 `agent_parity_gate_inventory_contracts=1`。该 artifact 必须包含 `AGENT_PARITY_GATE_INVENTORY_SELF_TEST ok`、`AGENT_PARITY_GATE_INVENTORY_CHECK ok`、`NL_TEST_CHECKER_INVENTORY_SELF_TEST ok` 与 `NL_TEST_CHECKER_INVENTORY_CHECK ok`，保证 top-level `scripts/check_*.py` 和 nested `scripts/nl_tests/check_*.py` 守卫都由 release runner 或明确的 live-run scope 管理。

同一 gate 也会写入 `task_lifecycle_contracts.txt` 并记录 `task_lifecycle_contracts=1`。该 artifact 来自 `scripts/check_task_lifecycle_contracts.py --self-test` 和主检查，必须包含 `TASK_LIFECYCLE_CONTRACT_SELF_TEST ok` 与 `TASK_LIFECYCLE_CONTRACT_CHECK findings=0`。它把后台执行、checkpoint/resume、resume executor lease、seeded agent-loop resume、async poll/cancel projection 以及 CLI/UI task lifecycle 展示都固定在机器字段上，而不是本地化 `text/error_text`。

同一 gate 也会写入 `task_event_context_team_contracts.txt` 并记录 `task_event_context_team_contracts=1`。该 artifact 来自 `scripts/check_task_event_context_team_contracts.py --self-test` 和主检查，必须包含 `TASK_EVENT_CONTEXT_TEAM_CONTRACT_SELF_TEST ok` 与 `TASK_EVENT_CONTEXT_TEAM_CONTRACT_CHECK findings=0`。它保证 `task_goal`、`context_budget`、`context_compaction`、provider prompt-budget metrics、coding evidence，以及 subagent/team lifecycle events 继续作为结构化 event-stream 字段提供给 CLI、UI、教学模式和 replay 工具；允许写入的 child 仍必须隔离在 task-scoped worktree，并由父任务接纳。

同一 gate 也会写入 `clawcli_exec_replay_contracts.txt` 并记录 `clawcli_exec_replay_contracts=1`。该 artifact 来自 `scripts/check_clawcli_exec_replay_contracts.py --self-test` 和主检查，必须包含 `CLAWCLI_EXEC_REPLAY_CONTRACT_SELF_TEST ok` 与 `CLAWCLI_EXEC_REPLAY_CONTRACT_CHECK findings=0`。它把 `clawcli exec`/`clawcli code` 的 CI artifacts（`summary.json`、`task.json`、`events.jsonl`、`verification.json`、`diff_summary.json`、`llm_summary.json`、`resume.json`、`index.json`）、`exec_compact_*` 输出，以及 `clawcli replay export/run/diff` 的 recorded_only coverage/view/diff class 行为都固定在机器字段合同上。

同一 gate 也会写入 `clawcli_session_tui_contracts.txt` 并记录 `clawcli_session_tui_contracts=1`。该 artifact 来自 `scripts/check_clawcli_session_tui_contracts.py --self-test` 和主检查，必须包含 `CLAWCLI_SESSION_TUI_CONTRACT_SELF_TEST ok` 与 `CLAWCLI_SESSION_TUI_CONTRACT_CHECK findings=0`。它把 `clawcli session list/show/resume/archive/delete/fork`、本地 session store metadata、`clawcli tui` selected task snapshot、`selected_progress`、`selected_summary`、operator key tokens，以及 TUI report/review/subagents/permission 投影都固定在机器字段合同上。

同一 gate 也会写入 `clawcli_goal_contracts.txt` 并记录 `clawcli_goal_contracts=1`。该 artifact 来自 `scripts/check_clawcli_goal_contracts.py --self-test` 和主检查，必须包含 `CLAWCLI_GOAL_CONTRACT_SELF_TEST ok` 与 `CLAWCLI_GOAL_CONTRACT_CHECK findings=0`。它把 `clawcli goal start/status/pause/resume/edit/clear`、`done_conditions`、`verification_commands`、constraints、resume/checkpoint control summary 和敏感字段脱敏都固定在结构化机器合同上。

同一 gate 也会写入 `clawcli_llm_trace_contracts.txt` 并记录 `clawcli_llm_trace_contracts=1`。该 artifact 来自 `scripts/check_clawcli_llm_trace_contracts.py --self-test` 和主检查，必须包含 `CLAWCLI_LLM_TRACE_CONTRACT_SELF_TEST ok` 与 `CLAWCLI_LLM_TRACE_CONTRACT_CHECK findings=0`。它把 `clawcli llm-trace`、`llm_call_ref=LLM#1..N`、flow/code attribution、provider/model/status/usage token、raw request/response 字段、`llm_trace_model_readiness` 和 UI 教学 trace helper 都固定在机器字段合同上。

同一 gate 也会写入 `clawcli_models_catalog_contracts.txt` 并记录 `clawcli_models_catalog_contracts=1`。该 artifact 来自 `scripts/check_clawcli_models_catalog_contracts.py --self-test` 和主检查，必须包含 `CLAWCLI_MODELS_CATALOG_CONTRACT_SELF_TEST ok` 与 `CLAWCLI_MODELS_CATALOG_CONTRACT_CHECK findings=0`。它把 `clawcli models catalog`、`model_catalog_summary`、`model_catalog_entry`、provider filter、`credential_state`、active text provider、modalities、capability flags、async/dry-run metadata 和 UI model catalog display 都固定在无密钥机器字段合同上。

同一 gate 也会写入 `clawcli_models_readiness_contracts.txt` 并记录 `clawcli_models_readiness_contracts=1`。该 artifact 来自 `scripts/check_clawcli_models_readiness_contracts.py --self-test` 和主检查，必须包含 `CLAWCLI_MODELS_READINESS_CONTRACT_SELF_TEST ok` 与 `CLAWCLI_MODELS_READINESS_CONTRACT_CHECK findings=0`。它把 `clawcli models readiness`、`clawcli llm-trace`、`model_readiness_summary`、`model_catalog_trace.readiness`、selected provider/model 匹配、`selected_entry_status`、`credential_state`、`ready`、capability flags、async/dry-run metadata、UI teaching trace tokens 和缺失选中条目的行为都固定在无密钥机器字段合同上。

Agent parity gate 还会先运行 `scripts/nl_tests/check_secret_scan_contract.py --self-test` 并写入 `secret_scan_contract_self_test.txt`；该 artifact 必须包含 `SECRET_SCAN_CONTRACT_SELF_TEST ok`，证明 forbidden secret field 和 secret-like value 的拒绝路径有效，之后才信任主 JSON 结果。随后它运行 `scripts/nl_tests/check_secret_scan_contract.py --json` 并写入 `secret_scan_contract.json`，把禁用密钥字段、非 object JSON artifact 和疑似密钥值的检查固定成机器合同，而不是靠人工约定；同时运行 `scripts/nl_tests/check_suite_wrapper_contract.py` 并写入 `suite_wrapper_contract.json`，保证长任务回放和教学追踪依赖的 wrapped-suite 恢复产物保持稳定。它还会运行 `scripts/nl_tests/check_runner_path_ref_contract.py` 并写入 `runner_path_ref_contract.json`，保证 full/manual/multi-turn/client-like/provider A/B/dynamic/regression runner 的 console log 继续使用可搬移 path-ref，而不是本机绝对路径。它还会运行 `check_suite_wrapper_contract.py --self-test`、`check_runner_path_ref_contract.py --self-test` 和 `check_compact_coverage.py --self-test`，并写入 `nl_suite_checker_self_tests.txt`；该 artifact 必须包含 `SUITE_WRAPPER_CONTRACT_SELF_TEST ok`、`RUNNER_PATH_REF_CONTRACT_SELF_TEST ok` 与 `COMPACT_COVERAGE_SELF_TEST ok`，证明这些 NL-suite checker 能拒绝坏 snippet、坏 path ref、compact tag 缺失、不安全媒体 dry-run 行和禁止 live 发布行，之后才信任它们的 JSON 报告。它还会运行 `scripts/nl_tests/check_suite_artifact_contract.py --self-test`、`scripts/nl_tests/print_llm_raw_trace.py --self-test` 和 `scripts/nl_tests/summarize_rollout_metrics.py --self-test`，并写入 `suite_artifact_contract_self_test.txt`、`llm_raw_trace_runner_contract.txt`、`rollout_metrics_contract.txt`，证明 checker 会拒绝 report 缺失、不可读取、JSON 损坏、顶层不是 object、基础 report 字段错误、未完成自证、summary 不一致、嵌套 agent parity contract 不一致、中文 live provider scope 非法、env-file state/source 非法、gate summary path ref 不安全、中文 provider smoke path ref 不安全、rollout metrics source/output ref 不安全或意外带入嵌套 agent parity contract 的 report，之后才把它作为 release artifact 信任。当通过 `scripts/nl_tests/run_suite.sh agent_parity_gate` 启动时，`suite_artifact_contract.json` 还会验证嵌套的 `agent_parity_gate/` artifacts，并记录 `agent_parity_gate_contract.checked=true`，证明 runtime hard-reply、policy-boundary hard-reply、repair no-user-text、policy-decision-token、final-scope、registry-policy、registry-alias、long-tail-skill、clawcli exec/replay、clawcli session/TUI、clawcli goal、clawcli LLM trace、agent-loop static、no-agent-mode、evidence-extractor、secret scan self-test、secret、wrapper、runner path-ref、NL-suite checker self-tests、suite-artifact self-test、raw LLM trace 和 rollout metrics path 合同都参与了该 wrapped run；如果嵌套 gate summary 缺失，checker 会返回结构化 `agent_parity_gate_summary_missing` finding，而不是 traceback。最终 report 写入会使用 `--validate-contract-report-content` 和 `--require-contract-report-content-checked`，要求既有 report 为 `ok=true`、无 findings、与当前 summary 和嵌套合同计数一致，并且已经标记 `contract_report_content_checked=true`。`gate_summary.env` 必须包含 `live_metrics=0|1`，`chinese_provider_live_providers` 必须是 `all` 或已知中文 provider 机器 token 的 CSV，env-file state/source 也必须保持在允许的机器 token 集合内；`metrics=1` 只表示 metrics gate 没有被禁用，`live_metrics=1` 才表示提供了 run directory 且 `run_metrics.*` 已生成并以可搬移 source/output refs 通过内容校验，checker 不会从 `metrics` 推断 live metrics。NL/live NL runner 会保留 `logs/model_io.log` offset、`task_id`、`PRINT_LLM_TRACE` 和 `LLM#1..N` 原始字段回放合同。

同一个 raw LLM trace artifact 现在会同时运行 `print_llm_raw_trace.py --self-test`、`check_llm_raw_trace_runner_contract.py --self-test` 和 checker 主检查。`llm_raw_trace_runner_contract.txt` 必须包含 `LLM_RAW_TRACE_RUNNER_CONTRACT_SELF_TEST ok` 与 `LLM_RAW_TRACE_RUNNER_CONTRACT ok`，证明原始字段打印 helper 和 runner wiring checker 都通过后，才信任 NL/live NL 的 `LLM#1..N` trace 输出。
<!-- ai-learning-exclude:end -->

<!-- ai-learning-stage: development-release -->
## NL 回归快捷入口

### 选择最小但有效的范围

代码还在快速推进时，优先跑最小受影响 NL 集；阶段收口或 release gate 时再扩大覆盖：

1. 静态 compact 覆盖：`python3 scripts/nl_tests/check_compact_coverage.py --report`，只检查源控 case 覆盖基础技能、route/lifecycle 分类和媒体 dry-run，不调用 provider。
2. 受影响小集合：针对本次修改路径挑 10-30 条。
3. 典型聚合集：一个阶段完成后跑压缩代表性覆盖。
4. Canary：高风险 runtime 边界变更使用 500 条 client-like。
5. Safe aggregate：先跑 compact 等价覆盖；受影响范围确有需要时，再用完整 2100+ 做发布硬化。

实际 NL 建议通过 `bash scripts/nl_tests/run_all_nl_with_server.sh` 运行。该入口
默认使用随机 loopback 端口、隔离的 task/audit 数据库和不会向外发送消息的
`ui` channel，结束后自动删除临时状态。只有显式传入 `--reuse-server` 才会
复用正在运行的开发服务器。可用 `--suite <name>` 或 `--category <name>` 选择
最小受影响范围；除非明确关闭，仍会打印带编号的原始 `LLM#1..N` 请求/返回字段。

### 验收证据与长尾回归

当前 release 验收组合使用受影响范围的 compact live NL、release-gate 等价覆盖（`scripts/nl_tests/build_release_gate_subset.py --check` 选择维护中的代表性集合）、loop-boundary/replay 无 unexplained mismatch，以及 planner/runtime/repair 静态门禁。Planner/output-contract 改动运行 `python3 scripts/check_planner_runtime_boundary.py`、`python3 scripts/check_route_reason_marker_facade.py` 和 `python3 scripts/check_finalizer_architecture.py`；repair 改动运行 `python3 scripts/check_repair_boundary_inventory_coverage.py` 和 `python3 scripts/check_repair_no_user_text_fields.py`。

面向长尾闭环链路的常用入口：

- `bash scripts/nl_tests/run_suite.sh ops_closed_loop`
- `bash scripts/nl_tests/run_suite.sh long_tail_flows`
- `bash scripts/nl_tests/run_suite.sh ops_http_repair`

其中 `ops_http_repair` 是专门盯 `ops_http_repair_then_validate_{zh,en}` 的双语回归入口，日志写到 `scripts/nl_suite_logs/ops_http_repair/<timestamp>/`。

### 验证 UI 构建与部署

源码在 `UI/`，浏览器加载的是 `UI/dist` 或 nginx 站点中的构建产物。改动源码后，可以对候选提交运行 [UI 与浏览器验证工作流](.github/workflows/ui-browser-reliability-ci.yml)。Linux 作业生成 `verified-web-ui-<commit-sha>`，包含校验和、源提交和构建指纹，方便上线前核对。

- `build-ui-nginx.sh` 默认只构建 `UI/dist`。将已有产物部署到 nginx 时使用 `--deploy`，同时构建和部署时使用 `--build --deploy`。
- `build-ui-nginx.sh --deploy-if-configured` 会构建前端，并在已有 Agent Runtime nginx 站点时部署。已有构建产物时可用 `--copy-if-configured` 更新已配置的站点。
- `build-all.sh` 的完整编译流程会调用上述按需部署模式：没有 nginx 时只更新 `UI/dist`，已经部署 nginx 时会把最新 UI 同步到现有站点的实际 `root`
- `deploy-ui-nginx.sh` 更偏向“部署已有 `UI/dist`”，可选 `--build`
- `install-agent-cmd.sh` 默认走本地无 nginx 安装；云服务器使用 `--deploy-ui-nginx`
- 管理员打开首页时会自动检查源码版本和当前平台可用的 GitHub Release，并显示运行版本与最新 Release 标签
- Release 包安装只检查和展示 Release 更新，不执行 Git 命令，也不显示源码编译区；管理员可通过“切换到源码模式”先安全克隆、验证并迁移完整源码，成功重启后才启用 Git 拉取与编译入口
- 首页系统信息区显示系统/版本、架构、内存、系统存储、部署类型和运行时长，不暴露主机路径或环境变量；Linux/macOS 缺失的指标会显示为部分数据，不会让整个首页失败
- 首页依赖区优先展示缺失项；发布包运行依赖、源码构建依赖和按需能力依赖分开标记，未安装的可选能力不会被误报为 Agent Runtime 核心故障
- 只有真实构建或部署任务才显示进度；完整编译/部署、仅 UI、仅 clawd 成功完成后会自动刷新一次页面
- 登录页和导航会显示界面构建版本，便于直接比较 nginx 托管页面与 `webd` 的 `8788` 端口页面是否使用同一版 UI
- 模型页把文字主模型与七个多模态模块分开设置：图片编辑、图片生成、图片理解、语音合成、语音转写、视频生成和音乐生成。每个模块都有自己的厂商/模型配置与独立开关；关闭模块不会清空已有设置
- “工具/技能”管理已安装技能的开关；相邻的 Skill Store 负责可选技能安装、移除、重新安装、配置保留和第三方导入
- Skill Store 的安装信息会逐项展示 manifest 声明的依赖，并按后端实际检测结果标出已安装或缺失，便于安装或修复前确认
- 服务控制提示基于后端机器码（`error_code` / `message_key`）渲染，不解析后端英文错误字符串
- `webd` 是唯一面向浏览器的 Agent Runtime 服务；nginx 只是可选的外层 TLS/静态资源层，`clawd` 始终只监听 loopback

<!-- ai-learning-stage: capabilities-artifacts -->
## 技能体系

### 准入、热插拔、更新与卸载

仓库维护的 core/bundled 技能来自只读 base registry。运行时导入统一经过
`SkillAdmissionService`；UI、CLI 和 extension manager 都不能直接修改 Git 跟踪的
registry、配置或 prompt。准入流程会验证类型化 manifest，使用声明的 adapter 隔离构建，
执行 JSONL 或类型化 HTTP 协议冒烟，验证不可变 package receipt，由宿主授予 policy，
最后原子发布 data-root overlay generation。

```mermaid
flowchart LR
    A[Package + capability request] --> B[校验 + 隔离 adapter 构建]
    B --> C[协议冒烟 + 不可变 receipt]
    C --> D[记录宿主授权与启用状态]
    D --> E[原子发布新的技能配置版本]
    E --> EN{已批准并启用？}
    EN -->|是| F[进入能力目录并接受解析与验证]
    EN -->|待批准或已禁用| WAIT[保留安装，暂不开放调用]
    WAIT -->|审核并启用| D
    F --> G[固定版本/receipt/policy 执行]
    G --> H[结构化结果 + 证据]
    E --> I[更新发布下一代]
    I --> J[旧版本 lease 排空]
    J --> K[版本 GC]
    E --> L[禁用/撤权/tombstone]
    L --> M[阻止新调用]
    M --> J
```

外部包安装后默认禁用或等待批准；只有宿主显式 grant 才能启用。禁用或撤权会立即
阻止新调用，运行中的调用继续使用已经固定的 generation 和版本 lease 收尾。卸载先
tombstone，再排空 lease，只删除技能自己的 package；技能私有数据默认保留，Cargo、
Python、Node、Go 等共享工具链和缓存永远不会随技能卸载。

Agent Runtime 当前内置的技能已经比较完整，按类别可大致分为：

- 系统与运维：`system_basic`、`process_basic`、`service_control`、`health_check`、`log_analyze`、`task_control`
- 运行时与工作区基础工具：`run_cmd`、`read_file`、`write_file`、`list_dir`、`make_dir`、`remove_file`、`workspace_patch`、`task_plan`、`subagent`
- 文件、配置与开发工具：`fs_basic`、`code_index`、`config_basic`、`config_edit`、`config_guard`、`archive_basic`、`fs_search`、`git_basic`、`package_manager`、`install_module`、`docker_basic`、`db_basic`
- 网络与内容处理：`http_basic`、`rss_fetch`、`browser_web`、`browser_session`、`media_download`、`web_search_extract`
- 文档与办公：`doc_parse`、`office_workspace`、`transform`
- 多模态与媒体生成：`image_generate`（`image.preview_generate` / `image.generate` / `image.poll` / `image.cancel`）、`image_edit`、`image_vision`、`audio_transcribe`（`audio.preview_transcribe` / `audio.transcribe`）、`audio_synthesize`（`audio.preview_synthesize` / `audio.synthesize` / `audio.poll` / `audio.cancel`）、`video_generate`（`video.preview_generate` / `video.generate` / `video.poll` / `video.cancel`）、`music_generate`（`music.preview_generate` / `music.generate` / `music.poll` / `music.cancel`）
- 工作流与发布类：`schedule`、`extension_manager`、`photo_organize`、`invest_copy`、`x`
- 业务与知识类：`crypto`、`stock`、`weather`、`chinese_almanac`、`map_merchant`、`kb`

打开明确的公开 URL 并提取有界证据时使用 `browser_web`。只有任务需要连续导航、点击、
输入、选择、下载或验证页面跳转时，才使用独立的任务级 `browser_session`；它的元素引用
绑定当前快照 generation，外部交互和写入动作仍受 policy 与确认控制。

浏览器辅助代码和锁定的 JavaScript 依赖属于不可变技能包，受 receipt 摘要校验，
不会从源码工作区加载。源码构建的依赖准备和打包规则见
[SDK 运行资源合同](docs/skill_sdk_contract.zh-CN.md)。

`media_download` 默认交付原始媒体。抖音和小红书图文帖还会交付经过验证的平台正文；
最多 9 张图片逐张发送，更多图片按来源顺序打成一个 ZIP。只有用户明确要求把媒体转成
文字时，才会执行 OCR 或语音转写。图片识别优先使用已配置的 `image_vision` 模型，也可
明确使用本地 Tesseract 兜底；音频和视频则使用语音转写。

技能“安装”和“启用”是两个独立状态。Skill Store 会从 registry 读取可选技能，
并在展开安装信息时把该技能声明的宿主、运行时和模型依赖逐条显示为已安装、缺失或
不适用。安装仍由统一准入服务验证 manifest、协议、receipt 与宿主 policy；关闭技能只
阻止新调用并保留配置，移除可选技能则让它退出运行时与 planner 可见范围，之后仍可重新安装。
当前按需安装集合为 `chinese_almanac`、`crypto`、`git_forge`、`invest_copy`、`map_merchant`、
`media_download`、`media_discovery`、`photo_organize`、`stock`、`weather` 和 `x`；普通 `build-all.sh`
不会主动编译它们，正式发行包通过对应平台的显式 Skill Store 预编译流程提供兼容产物。

已启用技能还可以在 `skill.toml` 声明版本化 `[aipp]` 配套界面。AiPP 用于展示不适合在
聊天流中完整查看的任务结果。技能可以选择经过审核的宿主 renderer，也可以携带
`sandbox_bundle_v1` 静态应用。通用 sandbox 宿主只实现一次，以后新增 Ai APP 只需增加
manifest 声明和包内资源，不需要给 `clawd` 或主 UI 增加技能专用分支。sandbox 应用没有
同源权限、runtime key、Cookie、宿主存储或直接网络访问，只能通过父页面请求 manifest
明确声明的 capability。bundle 文件会进入不可变安装目录，并作为 receipt artifact 校验后
才能提供给浏览器。

Ai APP 安装不会重新编译或重启 `clawd`，也不会重新构建主 UI。经过审核的宿主 renderer
完全由 manifest 合同选择；自定义 Ai APP 在技能包中独立构建，以最终静态文件放在 `aipp/`，
主 UI 只提供通用隔离宿主。`python3 scripts/check_aipp_decoupling.py` 会检查这一边界。

Ai APP 可用性与精确安装 manifest、receipt、policy grant、启用状态和 registry generation
一致。安装技能时可以同时安装其 Ai APP。控制台卸载前会明确提示同时卸载应用及对应技能，
通过现有 Skill Store 卸载任务执行，保留配置和私有数据。后台确认成功后移除图标及缓存条目，
可从 Skill Store 重新安装。仅通过展示层 API 隐藏的应用可从独立的「安装应用」入口恢复。
禁用或卸载技能会使其 Ai APP 不可用。`media_discovery` 使用技能私有 collection ledger，
展示采集记录、预览、来源链接、筛选和游标分页。`media_download` 使用通用 task-activity renderer，
只展示 Agent UI 或通信端中真实执行过该技能且仍保留的任务，包括已验证来源链接、最终处理文本、
失败状态和鉴权产物；它不会读取媒体发现 collection。两类界面都保持只读，启动、停止或修改任务
仍通过 Agent 完成。
缩略图优先加载经过鉴权的本地图片。打开多图帖子后，可用左右箭头或滑动翻看，
单独下载当前图片，或按图片顺序打包下载全部图片。加载失败可以重试；
任一图片下载失败时不会把缺图的 ZIP 当作完整结果保存。
每个 AiAPP 提供「查看结果」和「使用说明」页面。说明基于应用声明的名称、简介和审核过的
展示合同，提供可编辑、可复制的自然语言示例，说明如何在 Agent 中启动、查询和停止任务。
说明页不会自动提交任务；查看说明时暂停结果轮询。
媒体发现默认在小红书显示浏览器窗口，抖音和快手保持静默；显式模式优先，必要时临时弹窗供用户登录或人工验证，各平台独立退避。
详见[浏览器媒体发现](docs/architecture/12-media-discovery.zh-CN.md)。

```mermaid
flowchart LR
    P[技能包] --> A[准入与 receipt]
    A --> G[已启用 generation]
    G --> C[Ai APP 目录]
    C --> H{渲染方式}
    H -->|collection contract| R[技能 ledger renderer]
    H -->|task activity contract| Q[运行时任务 ledger renderer]
    H -->|sandbox bundle| F[无同源权限 iframe]
    F --> B[capability allowlist bridge]
    B --> L[Agent capability loop]
    C -->|通过 API 仅隐藏应用| T[更新应用显示状态]
    T -->|重新安装并校验| C
    C -->|控制台卸载应用和技能| U[确认后提交 Skill Store 卸载任务]
    U -->|服务端确认完成| X[移除应用和技能<br/>保留配置与私有数据]
```

如果要回答“某个 skill 怎么配置、怎么绑定、缺什么前置条件”，优先看：`prompts/references/skill_setup_guide.zh-CN.md`。

技能发现与运行主要由这些位置驱动：

- `configs/skills_registry.toml`
- `configs/config.toml` 里的 `[skills]`
- `crates/skills/*/INTERFACE.md`
- `optional_skills/*/INTERFACE.md`
- `external_skills/*/INTERFACE.md`
- `prompts/layers/generated/skills/*.md`

Planner 的技能选择必须由 registry、capability metadata 与 interface/prompt 驱动。一个技能完成注册、开启、补齐 `INTERFACE.md`、执行 `python3 scripts/sync_skill_docs.py`，并在需要给 planner 使用时在 `configs/skills_registry.toml` 声明 `planner_capabilities` 后，planner 应该通过 registry metadata 与生成的 skill prompt 学会何时使用它。不要为了让某个新自然语言样例通过，就在 `clawd` 里新增按技能名分支的选择逻辑。若选择准确率不够，优先改 registry capability metadata、`INTERFACE.md`、生成提示词或必要的 vendor patch；Rust 代码只保留协议校验、resolver/verifier 边界、权限/安全边界、runner 派发、输出合同校验和确定性的跨平台执行兼容。

技能接入入口：

- 内置和普通 `runner` 技能：`skill_develop/README.md`
- 外部技能示例：`external_skills/example/README.md`
- 技能配置和前置条件参考：`prompts/references/skill_setup_guide.zh-CN.md`

### 语音转写后端

当前仓库 `configs/audio.toml` 默认使用 MiniMax `asr-1.0`。本地 whisper.cpp
仍是离线选项：当 `default_vendor = "custom"` 且 `default_model = "local-whisper"`
时，runtime 会随主程序启动配置的 loopback 模型服务，并在正常关闭时停止它。
系统也支持通过 `/chat/completions` `input_audio` 调用 Qwen `qwen3-asr-flash`。
Provider 与模型只由 `configs/audio.toml` 选择，不根据用户输入的语言猜测。

#### 本地 whisper.cpp

`audio_transcribe` 可以通过 `custom` OpenAI-compatible provider 接本地 whisper.cpp 服务。建议使用专用本地端口，例如 `8178`，避免和 `clawd`、UI 或其他组件端口冲突。

先把多语言模型下载到被 git 忽略的本地模型目录。脚本会按设备内存自动选择 `tiny` / `base` / `small` / `medium`，只有显式传 `--model large-v3` 时才会下载大模型。

```bash
bash scripts/download-whisper-model.sh
component_start/start-whisper-server.sh --check
```

检查命令只验证已配置的二进制和模型，不启动服务。正常的 `start-all-bin.sh` 和
`component_start/start-clawd.sh` 启动流程负责实际拉起服务。

中文语音要选多语言 Whisper 模型，例如 `ggml-small.bin`、`ggml-medium.bin` 或 `ggml-large-v3.bin`；不要用 `.en` 结尾的英文专用模型。

```toml
[audio_transcribe]
default_vendor = "custom"
adapter_mode = "compat"
allow_compat_adapters = true
default_model = "local-whisper"
custom_models = ["local-whisper", "whisper-1"]

[audio_transcribe.providers.custom]
base_url = "http://127.0.0.1:8178/v1"
api_key = ""
model = "local-whisper"
timeout_seconds = 120
```

空 `api_key` 只允许本机 `custom` provider（`localhost`、`127.0.0.1`、`::1`）。如果是远端 custom provider，仍然必须配置真实 key。

<!-- ai-learning-stage: development-release -->
## 目录说明

- `configs/`：运行时、通道、模型、记忆、技能配置
- `crates/`：Rust 服务、守护进程、CLI 和技能实现
- `optional_skills/`：由 Skill Store 按需安装的内建技能包
- `external_skills/`：外部提交技能与示例脚手架
- `prompts/`：提示词分层和自动生成的技能提示词
- `scripts/`：安装、回归、维护、技能调用辅助脚本
- `services/`：非 Rust 辅助服务，例如 WhatsApp Web bridge
- `UI/`：浏览器控制台项目
- `pi_app/`：桌面小屏程序
- `docker/`：Docker 相关配置和入口
- `systemd/`：服务模板

## Pi App 小屏程序

小屏桌面程序位于 `pi_app/`。

```bash
cd pi_app && ./run-small-screen.sh
cd pi_app && ./install-desktop.sh
cd pi_app && ./enable-autostart.sh
cd pi_app && ./open-small-screen.sh
```

它会读取 `clawd` 的健康状态，所以需要先启动后端。
树莓派小屏伴随程序运行时，技能遇到登录或人工验证可以从自己的私有存储发布一份短时、
经过校验的挑战截图。小屏会按设备尺寸缩放显示，并在需要交互时唤起同一个浏览器窗口；
该流程不会复制浏览器凭据，也不会创建第二套登录会话。

## 开发说明

- 如果你是源码开发者，`build-all.sh` 是最贴近当前仓库脚本行为的统一构建入口
- Linux 本机构建默认复用当前 Rust 工具链自带的 LLD。ARM 和内存紧张的主机使用一个 Cargo job；总内存 12-16 GiB、当前至少 8 GiB 可用且至少四个 CPU 的 x86 主机使用两个 job；更大的主机保留 Cargo 自身默认值。本地重复构建保留增量编译。可显式设置 `CARGO_BUILD_JOBS` / `CARGO_INCREMENTAL` 覆盖默认值，排查 linker 兼容性时可设置 `APP_DISABLE_BUNDLED_LLD=1`。
- 如果你是部署或体验使用者，`install-agent-cmd.sh` 是更直接的入口，因为它会同时处理启动器安装和可选的 UI/nginx 部署
- 安装器会校验带 `tomllib` 的 Python 3.11+；macOS 缺失时安装当前 Homebrew `python` 公式，运行和编译入口会精确选择该解释器，同时不替换已经选定的 Rust 工具链
- 如果只想重建本地 UI，使用 `build-ui-nginx.sh`；只有 nginx 托管的服务器才使用 `deploy-ui-nginx.sh`
- UI 构建复用和界面版本显示使用同一个内容指纹，覆盖 UI 源码、资源、构建配置、选定的产品身份、根目录中英文 README，以及「学习/维护」导入的 `docs/architecture/*.md` 编号页面。只修改这些文档也会重建内嵌页面；输入不变则复用已有产物。部署 Release 自带的预编译 UI 不需要 Node.js 或源码。
- 如果你在做技能接入，记得显式执行 `python3 scripts/sync_skill_docs.py`，不要依赖启动脚本帮你同步
- 各类回归和辅助脚本主要集中在 `scripts/`
- 如果要跑本地 `ops_closed_loop` 闭环回归，执行 `bash scripts/regression_ops_closed_loop.sh`

<!-- ai-learning-exclude:start -->
## 许可证

本项目使用非商用、源码可见许可。

- [英文许可原文](LICENSE)
- [简体中文参考说明](LICENSE.zh-CN.md)
<!-- ai-learning-exclude:end -->
