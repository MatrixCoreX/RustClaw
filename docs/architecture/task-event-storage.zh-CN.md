# 任务事件存储

归档是持久化回放源。事件序号、事件哈希、前序哈希、快照范围和原始脱敏 JSON 的逻辑内容保持
一致。存储压缩不概括事件，不改变 HTTP、SSE 和 CLI 返回格式。

```mermaid
flowchart LR
    A[脱敏后的事件] --> B[近期 JSON 缓存]
    A --> C[可索引字段与压缩二进制正文]
    C --> D[有界解压与 SHA-256 核验]
    D --> E[原始事件 JSON 与回放]
    C --> F[核对已结束任务的旧缓存]
    F --> G[释放重复缓存副本]
```

`task_event_archive` 与 `task_event_artifacts` 增加宿主管理的 `storage_version` 和可空
`storage_blob` 列。0 表示旧 JSON，1 表示已检查的原文，2 表示少量 JSON 查询字段与 `EVJ1`
二进制正文，正文包含投影标志、原始字节数、SHA-256 和 zlib 压缩数据。技能活动索引所需的
`event_kind`、`payload.skill`、`payload.requested_action_ref` 继续可查询。

读取会检查 16 MiB 解压上限、精确长度、摘要、压缩流边界与查询字段一致性。未知版本或损坏会
明确报错；用户正文中的自定义 JSON 标记不会被当作存储协议。

512 字节至 16 MiB 的正文只在节省足够空间时压缩；更大的历史正文按原文保留。产物 ID 与
`payload_bytes` 仍对应原始内容。归档快照保留，继续使用原始事件哈希。

每轮后台维护对每种数据最多检查 128 条旧记录，提交后的版本列作为可恢复进度。每轮最多释放
128 条超过 24 小时的重复缓存，要求任务已结束、归档哈希相同且逻辑内容核验一致。运行中、
等待中、缺少归档或内容不一致的记录保留缓存。旧缓存全部释放后，回放、进度读取、去重和
事件序号追加仍继续工作。

## 离线瘦身

使用与部署版本匹配的 CI 产物 `task-event-maintenance`。安排维护窗口，停止运行时写入，确认
WAL checkpoint 成功，先保存可恢复的数据库备份与对应旧程序，再处理历史数据。

1. `verify --database PATH` 只读计算归档、事件产物、快照、任务、记忆、偏好和认证记录的有序
   逻辑摘要，作为处理前基线。
2. `prepare --database PATH` 幂等升级存储列和待处理索引。
3. `pack --database PATH` 逐条验证压缩往返一致，再分批提交；中断后可继续。
4. `prune --database PATH --before-ms TIMESTAMP` 核验并释放符合条件的重复缓存。
5. 再运行 `verify`，基线中的逻辑摘要必须全部一致。缓存减少是预期行为，完整证据保留在归档。
6. 空间足够时，用 `vacuum --database PATH --output NEW_PATH` 生成紧凑数据库；已有目标文件
   会被拒绝。核对新库的逻辑摘要和 SQLite 完整性后，在写入停止且 WAL 已清空时替换。

压缩产生的 SQLite 空闲页不会自动归还给文件系统；VACUUM INTO 需要足够空间保存紧凑副本。
部署后验证回放、技能历史、认证与任务执行，再按备份策略保留恢复副本。回滚到不支持本编码的
旧程序时，须同时恢复配套数据库备份；只替换程序无法读取版本 2 正文。

## 终态结果快照

对于 `task_lifecycle.resume_executor_result_projection.final_result_json` 中至少 16 KiB 的完整
对象，只有现有 codec 确实节省空间并通过完整往返校验时，才存成不可变的压缩任务事件产物。
终态行改为保存 `final_result_ref`，包含 schema、artifact ID、原始长度和 SHA-256；顶层回复、
任务 journal 和运行中 checkpoint 保持完整。引用按 task 隔离，通过已有鉴权接口
`GET /v1/tasks/{task_id}/events/artifacts/{artifact_id}` 读取。快照写入与任务行替换属于同一 SQLite
事务；已有对象损坏时不能替换原始内联证据。历史处理跳过运行中的任务。

受监督的维护 tick 和管理员存储操作每批最多检查 64 条结果，验证后再替换重复副本，游标与
累计逻辑节省量在同一事务中提交。扫到末尾后，下一轮会重新检查由其他写入路径完成的任务。
普通任务文件的保留和节点交付确认后的清理规则保持原样。若回退到不支持这些引用的旧程序，
必须同时恢复升级前配套的数据库备份。
## 冷存储的任务轮次与事件副本

已完成的根 `ask` 任务可将 `task_journal.trace.rounds` 与
`task_journal.trace.event_stream` 无损归档。恢复检查点、执行证据、预算、生命周期、
摘要和最终回复仍在主记录中。近期、运行中、失败和子任务不参与此迁移。
归档绑定所属任务、原始长度和 SHA-256；缺失、损坏、冲突或非法引用明确失败。

任务查询和教学/调试查询会在投影前还原原字段，历史列表继续避免加载完整结果。
删除任务也会删除其私有归档。自动维护默认关闭；只有显式执行
`task-event-maintenance pack-journals --database <path> --before-ms <cutoff>`
才启用。迁移事务化、可断点续跑，每批最多 64 个行 ID、约 250 毫秒，输入和解压大小均有上限。

维护工具 `verify` 返回 `fingerprint_version=2`：任务结果使用完整还原、排序后的 JSON
计算逻辑摘要，事件归档和其他列保持原有字节与摘要规则。必须在可恢复备份和停机栅栏下
核对迁移前后结果。回滚旧宿主时需配套恢复迁移前数据库，不能只回滚二进制。

## 将冷事件正文移出主数据库

在已核对、可恢复的数据库副本上，先运行 `verify`，再运行
`externalize-chunks --offline --database PATH`。正文进入同目录的
`PATH.cold-events.sqlite3`，主库保留摘要、索引和引用。每批先将正文写入外置库
并校验，再提交主库引用。重复执行会跳过已完成的批次。运行时不会自动开启迁移。

外置后再次运行 `verify`。所有逻辑摘要应与迁移前一致。需要归还主库空闲页时，
使用 `vacuum --database PATH --output NEW_PATH` 生成配套的两份数据库，然后
重新校验。运行和恢复时必须使用同一代的主库与外置库。检查点会纳入两份文件。

离线执行 `prune-sidecar --offline --database PATH` 可清除无主库引用的正文。
回退旧程序前，可在同一副本执行 `inline-chunks --offline --database PATH`，
并通过 `verify` 确认正文已完整返回主库，数据库兼容版本恢复为 0。
