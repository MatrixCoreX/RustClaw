# 飞书接入与办公协作

<!-- ai-learning-stage: capabilities-artifacts -->
<!-- ai-learning-audience: operator,developer -->

<!-- ai-learning-navigation:start -->
上一页 [RAG 知识检索](17-rag-knowledge-retrieval.zh-CN.md) |
[架构索引](README.md) |
下一页 [远程访问](19-remote-access.zh-CN.md)
<!-- ai-learning-navigation:end -->

现有飞书机器人支持官方扫码创建应用和账号绑定，能接收文字、图片、文件和音视频，并通过渠道交付任务结果。业务能力沿用现有任务、技能、审批和审计机制。飞书中国站和国际版 Lark 分别管理凭据、租户和功能支持。 [飞书开放平台](https://open.feishu.cn/document/client-docs/intro) · [渠道架构](10-web-entry-security.zh-CN.md)

## 从一条消息开始

在控制台完成扫码和账号绑定。先私聊机器人发送一条文字，再检查群聊中直接 @ 机器人能否回到原话题。需要操作文档、表格或待办时，还要单独配置办公技能的身份与资源权限。若私聊成功但读不到文档，先核对当前租户、授权身份和文档分享范围。

## 技术边界

- 机器人通道处理消息、平台事件、绑定和交付。办公工具通过受控 MCP 或技能接入，由现有能力解析和审批机制管理。官方远程 MCP 负责其明确支持的工具，其他能力根据场景使用结构化 OpenAPI。 [远程 MCP 工具](https://open.feishu.cn/document/mcp_open_tools/supported-tools?lang=zh-CN) · [OpenAPI 总览](https://open.feishu.cn/document/home)
- 按用途授予最小权限，区分应用身份与用户身份。账号绑定、工具授权、资源可见范围与租户审批分别核对。 [申请 API 权限](https://open.feishu.cn/document/ukTMukTMukTM/uQjN3QjL0YzN04CN2cDN?lang=zh-CN)
- 事件用平台事件 ID 去重，出站结果按任务和交付目标核对。长连接和 Webhook 在平台时限内确认，耗时的媒体下载、模型调用和跨应用写入交给后台任务。 [长连接接收事件](https://open.feishu.cn/document/ukTMukTMukTM/uYDNxYjL2QTM24iN0EjN/event-subscription-configure-) · [接收回调](https://open.feishu.cn/document/event-subscription-guide/callback-subscription/receive-and-handle-callbacks)

## 消息接收、恢复与回复

- 长连接先把事件写入按应用隔离的本地加密队列，再确认收到。重启后继续处理未完成事件，沿用核心服务的事件去重和任务交付记录。队列上限为 512 条，单条上限为 512 KiB。写入失败或达到上限时返回失败，由飞书按其投递规则重试。队列和同目录密钥需要一起保留。
- 已绑定用户的群聊任务将文字和附件回到触发任务的原消息，话题消息在原话题内交付。回发前核对应用、群、发送者和签名。不同话题使用不同的会话标识。 [回复消息](https://open.feishu.cn/document/server-docs/im-v1/message/reply)
- 群聊默认核对飞书事件中被 @ 对象的实际 `open_id`。可配置 `bot_open_id`，留空时通过飞书获取机器人信息。已绑定的消息可将富文本图片、同群引用原文和合并转发中的文本带入任务。
- `observed_event_types` 可按需启用消息表情增删、文档编辑、多维表格字段与记录变更、审批实例与任务变更、任务可见范围变更和录制就绪诊断。平台管理后台仍需分别添加订阅和权限。可通过 `event_tenant_key` 限定接收这些业务事件的租户。内部状态接口显示连接状态和每类最近一次接收时间，统计从进程启动起计算。 [飞书订阅官方事件清单](https://github.com/larksuite/oapi-sdk-go/tree/v3_main/event/dispatcher)

## 回归场景

用测试应用和平台样例验证扫码绑定、私聊文字、群内富文本、原话题回复、图片和文件、服务重启、重复事件、权限撤销、任务失败及卡片回调。办公能力使用测试知识空间和指定数据表。以每日新闻生成云文档、指定知识库的原文问答、媒体发现自动入表三条流程做联合验收。

## 功能范围与租户验收

| 功能 | 已实现 | 仍需在租户验证或开发 |
|---|---|---|
| 卡片与工作台 | 同一张任务卡片展示排队、运行、待确认及结束状态。群聊卡片沿用原消息和话题。可打开任务详情、取消自己的任务，在私聊里查看简短的审批预览和处理一次性确认。未开始执行的私聊纯文本任务可以重试。工作台支持用已绑定的飞书账号登录。 | 租户工作台发布及飞书登录实测。 |
| 办公资料 | 云文档搜索和文字读取、文档创建和写入、知识空间节点、云盘目录和定向分享、电子表格单元格读写、多维表格查找和新增、附件上传下载、画板节点读取和追加。 | 新闻、知识库、媒体三条业务链路的真实租户验收。 |
| 日程与流程 | 日历和忙闲查询、会议室列表、创建日程和待办、审批查询及通过或拒绝、服务台工单、查看和切换多维表格自动化、飞书项目工作项读写、业务变更事件接收。 | 业务事件订阅权限和跨系统流程联调。 |
| 会议与沟通 | 视频会议和录制信息、录制启停、按人授予或撤销录制查看权限、妙记转录和基于原文的会后待办、邮箱读取和草稿、发送草稿、通讯录和群成员操作。指定会议生成妙记后可自动准备私有待办草稿。 | 真实租户验收。 |
| 组织管理 | 部门、人事、考勤、OKR、应用和审计查询。可按控制台管理员授权指定操作，也可授权重命名特定部门。已授予离线权限的用户凭据可续期，续期后核对原用户和租户。 | 租户产品权限实测、企业专属写入接口和跨租户验收。 |

卡片默认关闭。管理员可在飞书渠道配置中打开 `task_status_cards`，并将 `task_workbench_url` 指向已启用访问认证的 HTTPS 控制台。卡片链接不携带访问凭据。 [飞书卡片按钮](https://open.feishu.cn/document/common-capabilities/message-card/add-card-interaction/interactive-components/button?lang=zh-CN)

同时打开 `task_card_actions` 并在飞书订阅 `card.action.trigger` 后，按钮操作会核对应用、对话和原任务所有者的当前绑定。超出预览长度、包含摘要字段或需要长期授权的审批在控制台确认。 [飞书回调说明](https://open.feishu.cn/document/event-subscription-guide/callback-subscription/callback-overview)

启用工作台登录时，在网页网关进程配置 `FEISHU_WEB_CONSOLE_URL`、`FEISHU_WEB_TENANT_KEY` 和同一飞书应用的 `FEISHU_APP_ID`、`FEISHU_APP_SECRET`。将工作台入口指定为控制台域名下的 `/webd/feishu/start`，并在飞书登记同域的 `/webd/feishu/callback` 作为授权回调地址。登录校验同租户和唯一的有效飞书绑定，仍由原来的网页登录会话管理。 [飞书授权流程](https://open.feishu.cn/document/uAjLw4CM/uYjL24iN/mobile-app)

办公技能按需安装并启用。它只在已登录的管理员控制台执行，应用身份和用户身份分别使用独立连接。发送邮件、共享文件、拉群和其他写入通过现有任务审批。为服务台补充同租户服务台凭据，为邮箱等用户身份功能配置有效的用户授权。 [办公技能参数](../../optional_skills/feishu_office/INTERFACE.md) · [飞书 API 权限](https://open.feishu.cn/document/ukTMukTMukTM/uQjN3QjL0YzN04CN2cDN?lang=zh-CN)

### 会议待办草稿

管理员在飞书应用开启 `minutes.minute.generated_v1`，并授予对应用户读取妙记转录、管理订阅和校验用户身份的权限。管理员可以通过办公能力发起订阅或退订，确认后调用飞书。录制就绪事件用于状态诊断，生成妙记后才有可读取的妙记标识。 [飞书官方事件及接口模型](https://pkg.go.dev/github.com/larksuite/oapi-sdk-go/v3/service/minutes/v1)

在飞书渠道配置填写 `event_tenant_key`，将示例中的空 `meeting_followups = []` 替换为每场会议一条 `[[feishu.meeting_followups]]`，包含会议 ID（`meeting_id`）、已绑定管理员的飞书 `owner_open_id` 和用户连接名称（`connection`）。通过宿主凭据配置授予该连接 `preview_minutes_followups`，并填写同一应用、租户与用户的 `app_id`、`tenant_key`、`actor_open_id`。修改后重启飞书接收服务。

收到事件时，服务核对应用、租户、会议和订阅者，以及该事件当前的受信租约。相同妙记只排入一个私有控制台任务。最多保留 12 条带明确待办标记的原文。需要订阅、退订或正式创建待办时，从控制台的询问模式单独发起。
