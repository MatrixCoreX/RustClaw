# 持久化子任务图合同

Agent Runtime 把 planner 授权的 subagent 工作持久化为任务图。任务图是执行合同，不是语义路由器：模型提出角色、目标、依赖和结构化 scope；runtime 验证并执行可信角色策略、权限、所有权、就绪条件和生命周期。

## 子任务预算

子任务默认使用系统分配的额度。即使只回复一行，模型也需要读取完整输入并预留输出空间。明确要求限制总用量时，才填写 `budget.max_tokens`，它包括重试和核验的消耗。限制读取次数用 `budget.capability_call_limits`，指定参考资料用 `context_refs`。系统会在调用模型前检查权限和明确指定的额度。

## 修正子任务参数

如果模型把行号等整数写成字符串，系统会在创建子任务前拒绝请求。对于含义明确的整数，系统会指出出错字段，给出正确类型的示例。模型需要保留原来的权限范围，修改后重新提交校验。同一轮用户指令下，如果枚举类型错误连续三次相同，系统会停止自动重试。用户追加新指令后重新计数。

如果允许读取整个文件，且只限定了路径，主任务应锁定该路径，由子任务选择读取方式。自行添加行数上限可能漏掉目标内容。用户指定的范围和系统已有的限制都必须保留。数字边界被写成字符串时，系统可提供正确类型的示例，供模型修正后重新提交。系统不会自动改写授权参数。

## 核对只读子任务的结果

并行核对资料时，每个子任务应同时返回结论和支持结论的原文片段。主任务先核对来源、片段和结论，再按用户要求答复。证据缺失、互相矛盾、可能过期或需要独立复核时，主任务再查阅相应的原始资料。

只有当前主任务收到完整且未经截断的结果，才会看到 `read_only_child_review_v1` 提示。每个子任务的标识都必须唯一且匹配，并且要有只读执行成功的状态、工具调用记录、结构化结果和指向自身结果的引用。提示只说明材料已齐，主任务仍需核对内容，原有校验规则继续生效。

## 持久化记录

- `child_task_graphs` 保存父任务、schema version、图状态和最大并行 child 数。
- `child_task_graph_nodes` 保存每个 child task ID、可信 role token、required 标记、就绪状态、权限和 merge policy、拥有的 workspace 路径、预算、模型/工具策略、结果合同和带版本 steering。
- `child_task_graph_edges` 保存声明的依赖和 runtime 新增依赖。

图和 child task 行在同一个 SQLite 事务中准入。节点缺失、自依赖、环、无效 workspace 路径、不可信角色或权限组合都会被拒绝。

## 就绪与所有权

节点使用稳定机器状态：

- `ready`
- `blocked_dependency`
- `blocked_capacity`
- `running`
- `succeeded`、`failed`、`timeout`、`canceled` 等终态

队列只认领 ready 节点。必需前置节点失败会取消依赖工作；可选节点失败不会自动使无关节点失败。每次终态迁移后都会重新协调容量与依赖。

可写 child 必须声明 workspace 相对 `owned_paths`。缺失时规范化为 workspace 根。相等或祖先重叠路径通过确定性 edge 串行化；路径不相交且使用隔离 worktree 的 writer 可并行。Patch 准入会根据持久化所有权重新检查每个变更文件，并拒绝过期、缺失或越界所有权。

## 角色与策略

可信角色定义位于 `configs/agent_guard.toml`。定义把 role token 绑定到 role family、默认和允许的权限 profile、结果合同要求及可选模型/工具策略。模型可以选择可信 token，但不能创建权限或扩大策略。

每个持久化节点记录生效后的角色、权限、预算、模型/工具策略、merge policy 和结果合同。Runtime 不得匹配用户自然语言来选择角色。

## 重启、重试与控制

- 启动协调根据权威任务行推导节点就绪状态。
- 过期 child claim 会重新入队，并在下一次认领时获得更大的 claim generation。
- 重试终态 child 会创建新 task/node，并在事务中重连入边和出边。
- Pause/resume 输入可以通过 compare-and-swap 保存 steering directive，包括 checkpoint、trigger、用户输入和结构化约束。
- 父任务失败、超时或取消时，取消未完成 child，并以机器状态关闭任务图。

## 事件与结果

Runtime 在父任务写入带版本的 `subagent_graph` 快照，并在 child 状态变化时写入 `subagent_node` 快照。图快照包含：

- 父/子任务 ID 和依赖；
- 就绪状态、角色、required、权限、所有权和 merge policy；
- 预算、模型/工具策略、结果合同和 steering version；
- child 状态、结构化结果、evidence/artifact/patch/findings ref；
- provider 报告的 token/成本用量。

CLI event/replay 命令保留这些 payload。UI task trace 显示精简的图或节点摘要，原始 JSON 通过渐进披露展示。消费者必须使用机器字段，不得解析 child 自然语言来推断就绪、成功、权限或 merge 资格。

### 父任务内的补丁短引用

子任务补丁操作的 `child_task_id` 可使用完整任务 ID，或宿主提供的 `child_node:<node_id>`。短引用只精确解析当前父任务下冻结合同中的唯一节点，并与归属校验使用同一个读取事务；缺失、重名、非法引用都会被拒绝，完整 ID 不做模糊匹配。任务图及恢复后的父任务观察从宿主合同投影 `child_task_ref`，不采信子任务业务输出中的同名字段；存在歧义时不提供短引用。补丁摘要、归属、确认、检查点及清理校验保持有效。

## 报告与单项重试

先检查哪些子任务是必需的。必需项失败时，父任务仍有未完成的目标。可选项失败时，报告说明缺失部分。允许单项重试时，沿用原权限范围并检查依赖与当前状态。保留其他已完成项的证据，避免重复启动。核算时按独立请求统计实际用量，不能把父任务汇总再加一次。
