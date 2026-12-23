# Agent Runtime 使用手册

本文档是 Agent Runtime 配置、启动、更新和排障的操作手册；安装统一遵循
[Release 安装说明](docs/release_installation.zh-CN.md)，同样适用于代为部署的 Agent。

- 项目定位、Agent Loop 和能力架构：见 `README.zh-CN.md`
- 英文项目总览：见 `README.md`
- UI 开发说明：见 `UI/README.md`
- [技能开发与接入](skill_develop/README.md)

## 1. 先选择部署方式

| 场景 | 推荐方式 | 是否需要 nginx | 服务管理 |
| --- | --- | --- | --- |
| 本地 Linux/macOS | 匹配架构的 Release 包，直接运行 | 否 | `agentctl` 命令 |
| 树莓派 | Pi aarch64 Release 包 | 否；公网访问时可选 | `agentctl` 或 systemd |
| 云服务器 | Ubuntu x86_64 Release 包 | 公网域名推荐 | systemd |
| 开发环境 | Git 源码 | 否 | 前台命令 |

普通用户和部署 Agent 只使用与机器架构匹配的签名预编译包。缺少包时应报告并等待
对应平台发行，不要改用现场编译。源码构建仅供技术人员明确选择。

## 2. 系统要求

基础依赖：

- `bash`
- Python 3.11 或更高版本（需要标准库 `tomllib`）
- `curl`
- `tar`
- OpenSSH 的 `ssh-keygen`（校验发行签名）

安装发布包不需要 Rust、Clang、protoc 或 UI 编译工具。技能依赖按需安装；
源码构建所需工具链见[开发者说明](docs/developer_build.md)。

登录 UI 后，首页“系统依赖检查”也会检查运行环境、源码/UI 构建工具以及内置工具和
技能的本机依赖，并显示已安装版本。管理员可以对支持自动处理的缺失项点击“安装”；
后端只接受固定依赖编号并使用当前 Linux 包管理器或 macOS Homebrew，不执行浏览器
传入的任意命令，也不会要求浏览器提交系统密码。Linux 服务需以 root 运行或已具备
无交互 sudo 权限才会启用自动安装；否则页面只显示缺失状态和手动配置提示。安装在
后台运行，刷新页面不会丢失进行中状态。

`install-agent-cmd.sh` 会校验这项 Python 运行时依赖；macOS 缺失时通过
Homebrew 安装当前 `python` 公式，并让 Agent Runtime 精确使用它，不受系统自带旧版
`/usr/bin/python3` 的 PATH 顺序影响。

## 3. 获取 Agent Runtime

### 3.1 使用 Release 包

下载与平台匹配的最新包：

- Ubuntu/通用 Linux x86_64：`<artifact-id>-ubuntu-x86_64-*.tar.gz`
- 树莓派 64 位：`<artifact-id>-pi-aarch64-*.tar.gz`
- Intel Mac：`<artifact-id>-macos-x86_64-*.tar.gz`
- Apple Silicon Mac：`<artifact-id>-macos-aarch64-*.tar.gz`

`<artifact-id>` 与发布仓库由发行方在 `configs/product_identity.toml` 中定义。

同时下载 `.sha256`、`.spdx.json`、`.manifest.json`、`.manifest.json.sig`，
按[安装说明](docs/release_installation.zh-CN.md)用可信签名公钥验证后再解压。
仅校验 SHA-256 不能证明发行来源可信。

Release 包包含预编译二进制和 UI 静态资源，不需要在目标机器重新编译。

### 3.2 技术人员开发入口

需要修改源码时单独使用[开发者构建流程](docs/developer_build.md)，不属于安装步骤。

## 4. 首次配置

主要配置入口：

- `configs/config.toml`：模型、工具权限、技能开关、运行时设置
- `configs/skills_registry.toml`：技能和 capability 注册信息
- `configs/channels/*.toml`：Telegram、微信、飞书、WhatsApp、webd
- `configs/image.toml`、`audio.toml`、`memory.toml` 等：专项能力配置

密钥优先放入仓库外的环境脚本，例如：

```bash
export MINIMAX_API_KEY="..."
```

启动前加载：

```bash
export APP_RUNTIME_ENV_SCRIPT=/absolute/path/runtime_env_filled.sh
```

不要把真实密钥、登录密码、Token 或设备私钥提交到 Git。

无交互启动前至少确认：

- `llm.selected_vendor`
- `llm.selected_model`
- 所选 provider 的 API key
- 需要启用的通道配置

## 5. 安装命令入口

本地用户安装，不配置 nginx：

```bash
bash install-agent-cmd.sh --user --no-deploy-ui
```

安装器不接受编译操作；缺少二进制、架构不匹配或 UI 不完整时会明确失败。

检查结果：

```bash
command -v agentctl
agentctl -h
agentctl -status
command -v clawcli
```

删除安装器创建的 `agentctl` / `clawcli` 链接不会删除工作区、配置或数据；systemd
部署应先按第 8 节卸载 unit。当前不提供会删除工作区或数据的一键卸载脚本。

## 6. 发布包与按需技能

发布包已包含核心二进制和 UI；现场安装不编译。源码开发步骤单独保留在
[开发者构建说明](docs/developer_build.md)。

正式平台发行流程会显式预编译匹配目标平台的 Skill Store 包，再由
`package-release.sh` 打包。发布配置保持 TOML 字段类型和内容不变；若包含内嵌
凭据、私钥或本地通信端绑定，打包会拒绝并只报告字段位置，不打印秘密值。
请使用空凭据、环境变量引用或预先准备好的无秘密发布配置。发布检查不会修改
本机正在使用的配置，也不会把正常的 `provider`、`*_id` 或技能 schema 当作秘密改写。
按需非 Cargo 技能随发行包携带 Git 跟踪的独立源码和锁文件，以便无需主程序源码
也能从 Skill Store 安装；不会携带本机依赖缓存、登录状态或未跟踪文件，不会在打包时
安装、授权或启用这些技能。

## 7. 启动与停止

最简快速启动：

```bash
agentctl start -q
```

带 UI 启动：

```bash
agentctl -start release all --with-ui
```

指定模型：

```bash
agentctl -start --vendor minimax --model MODEL_NAME --profile release --channels all
```

常用运维：

```bash
agentctl -status
agentctl -health
agentctl -logs clawd 200 --follow
agentctl -restart release all --quick --skip-setup
agentctl -stop
```

不安装命令入口时也可直接运行：

```bash
./start-all-bin.sh release
./stop-agent.sh
```

已发布安装包首次成功启动后会幂等注册系统自启动：Linux/树莓派使用 systemd，
macOS 使用当前用户的 LaunchAgent。源码开发目录默认不自动注册，避免测试或开发启动污染主机。

```bash
# 查看、启用或关闭系统自启动
bash scripts/configure-autostart.sh --status
bash scripts/configure-autostart.sh --enable
bash scripts/configure-autostart.sh --disable
```

使用 `install-latest-release.sh --no-start` 时，安装器既不启动运行时，也不注册自启动。

Ubuntu x86_64 和 macOS 完整 Release 已携带并启用全部兼容的仓库维护 Skill Store 技能与
AiAPP，以及这些技能需要的发行版 Python/Node 运行时，包括本地 FunASR 所需的固定
SenseVoiceSmall/FSMN VAD 模型资产；安装时不在用户机器安装开发工具或编译。Whisper.cpp
及其模型仍是独立可选能力。更新只初始化缺失的技能私有
目录，不覆盖已有数据；重复安装会覆盖发行管理的程序和 bundled 技能版本，但保留账号、
会话、配置、凭据、external skill 与技能私有数据。第三方 external skill 仍需单独准入和授权。

### 7.1 在终端中连续使用 Agent

启动或恢复最近一次 CLI 会话：

```bash
clawcli chat
```

新建会话或恢复指定会话：

```bash
clawcli chat --new
clawcli chat --conversation-id CONVERSATION_ID
```

启动时附加文件或图片：

```bash
clawcli chat --file README.md --image path/to/image.png
```

会话内可用 `/model`、`/permissions`、`/compact`、`/diff`、`/file`、
`/image`、`/attachments`、`/goal`、`/resume` 和 `/resume-task` 等显式
命令；运行 `/help` 查看当前完整列表。`@path` 也是显式文件引用语法，不会按
自然语言短语猜测路径。附件限制为最多 10 个、单文件 20 MiB、总计 60 MiB，
且只能引用当前 workspace 内通过符号链接与敏感文件检查的文件。

脚本消费事件时使用严格 JSONL：

```bash
printf 'inspect the workspace\n/exit\n' | clawcli chat --jsonl
```

JSONL 模式的 stdout 每行都是独立、带版本的 JSON 对象，不包含 ANSI 或动画。
模型与权限请求仍由服务端校验；只有管理员密钥显式使用全局 `--yolo` 时，
`clawcli` 才请求无确认、`danger_full` 的执行策略。

## 8. 系统自启动与 Linux systemd 服务

Release 首装会自动调用跨平台入口 `scripts/configure-autostart.sh --enable`。Linux
优先安装系统级 systemd unit；普通直接启动无法无提示提权时，会回退到当前用户的
systemd unit。macOS 写入当前用户的 `~/Library/LaunchAgents/`。两种方式都读取安装
目录和产品身份配置，不写死用户路径或品牌服务名。

仓库不保存写死用户或安装路径的 `agent-runtime.service`。Linux/systemd 主机应使用
安装器按当前环境生成 unit：

```bash
bash scripts/install-systemd-service.sh --print
```

仅渲染到文件供审查：

```bash
bash scripts/install-systemd-service.sh \
  --workspace "$PWD" \
  --user "$(id -un)" \
  --runtime-env /absolute/path/runtime_env_filled.sh \
  --output /tmp/agent-runtime.service
```

安装、启用并启动：

```bash
bash scripts/install-systemd-service.sh \
  --workspace "$PWD" \
  --user "$(id -un)" \
  --runtime-env /absolute/path/runtime_env_filled.sh \
  --enable \
  --start
```

查看状态和日志：

```bash
sudo systemctl status agent-runtime.service
sudo journalctl -u agent-runtime.service -n 200
sudo journalctl -u agent-runtime.service -f
```

卸载：

```bash
bash scripts/install-systemd-service.sh --uninstall
```

macOS、本地无 systemd 环境和容器内应使用直接进程启动；安装器会返回明确的
unsupported 错误，不会尝试 Linux 服务命令。

## 9. UI 与云服务器

本地部署由 `webd` 提供 UI、登录会话和到 loopback `clawd` 的 API 代理，
不需要 nginx。`clawd` 固定监听 `127.0.0.1:8787`，不得对外暴露。

首页的“webd 对外端口”开关控制浏览器是否能通过设备 IP 和 webd 端口直接访问：

- 开启：监听 `0.0.0.0:<当前端口>`，适合可信局域网直连，但必须结合防火墙控制访问范围。
- 关闭：监听 `127.0.0.1:<当前端口>`；同机 nginx 仍可代理 UI/API，直接访问 `IP:<端口>` 会断开。
- 切换时只修改 `configs/channels/webd.toml` 的监听地址并保留端口，随后短暂重启入口服务。

Release 已包含 UI 静态资源，不需要 npm 编译。UI 开发见
[开发者构建说明](docs/developer_build.md)。

云服务器使用域名和 TLS 时，可显式部署静态 UI 到 nginx：

```bash
bash install-agent-cmd.sh \
  --deploy-ui-nginx /var/www/html/agent-runtime
```

脚本会保留已有 TLS 站点配置，不会用默认 HTTP 模板覆盖已管理的证书配置。
nginx 只负责静态资源以及 `/v1/`、`/webd/` 反向代理；Agent Runtime 进程仍由
systemd 或直接启动方式管理。

首页的“Nginx Web 入口配置”提供两个管理动作：

- “启用/修复 nginx”会在 Linux/macOS 上检查并按需安装或更新 nginx，修复站点、
  启动服务并部署当前 `UI/dist`。
- “关闭 nginx”会停止并禁用服务，删除 Agent Runtime 站点和专用 UI 部署，但不卸载
  nginx。云服务器通过该入口访问时会立即断开，执行前必须确认仍有服务器终端或直连
  `webd` 的恢复通道。

## 10. 身份与 Key

```bash
agentctl -key list
agentctl -key generate user
agentctl -key generate admin
agentctl -key add rk-xxxx admin
agentctl -key disable rk-xxxx
agentctl -key enable rk-xxxx
```

- `user`：普通对话和允许的技能调用
- `admin`：管理操作；UI/webd 管理员会按策略获得自动批准执行能力

同一 IP 和用户名连续登录失败达到限制后会暂时锁定。不要在日志、截图或工单中
公开 key。

## 11. 树莓派小屏

仅在树莓派上安装桌面入口与登录自启：

```bash
bash install-agent-cmd.sh --user --pi-app
```

手工运行：

```bash
cd pi_app
./run-small-screen.sh
```

没有 MatrixAI 签名硬件时，Agent Runtime 主功能仍可使用，但 NNI 设备签名和网络原生
智能参与能力不可用。

## 12. 更新

UI 首页会检查与当前平台匹配的最新 Release。Release 更新会保留本地配置、数据、
日志和 `.pids` 目录，再部署新二进制与 UI。

也可以在服务器或本地运行目录中直接部署与当前 Linux/macOS 平台匹配的最新 Release：

```bash
./deploy-github-release.sh
```

脚本会选择 Linux x86_64、树莓派 aarch64 或 macOS 对应架构的资产，强制校验
签名、清单、SBOM、目标架构和 SHA256，
保留本地配置和运行数据，为被替换的程序文件建立回滚备份，并在原服务处于运行状态时
自动重启。仅检查可用版本或由其他进程安排重启时：

```bash
./deploy-github-release.sh --check-only
./deploy-github-release.sh --no-restart
```

源码更新和 Release 更新是两条不同路径：

- 普通用户和部署 Agent：只使用 Release 更新
- 开发者：使用 Git 拉取并重新构建

Release 包安装没有 `.git` 和完整构建源码，因此 UI 默认只显示 Release 更新，不会
执行 Git 状态检查，也不会显示源码编译按钮。需要在同一设备上继续开发时，管理员可在
Release 更新卡片中选择“切换到源码模式”。该操作会先把完整仓库克隆到临时目录并验证，
再保留 `configs`、`data`、`logs`、`.pids`、外部技能和现有运行二进制，原子替换运行
目录并重启。迁移成功后 UI 才显示 Git 拉取和本机编译功能；原 Release 目录会保留为一个
回滚备份。不要在 Release 运行目录中手工执行 `git init`。

命令行执行同一迁移：

```bash
./scripts/switch-to-source-checkout.sh
./deploy-github-release.sh --package-mode
```

更新后检查：

```bash
agentctl -status
agentctl -health
```

## 13. 开发与测试

Rust：

```bash
cargo fmt --all -- --check
cargo test --workspace
python3 scripts/check_long_files.py
python3 scripts/check_cross_platform_contracts.py
```

技能 prompt 或 registry 变更：

```bash
python3 scripts/sync_skill_docs.py
python3 scripts/check_skill_prompts.py
python3 scripts/check_skill_registry_parity.py --mode all --strict
```

UI：

```bash
cd UI
npm run lint
npm run build
```

NL 测试必须使用隔离数据库/端口，打印每个 case 及编号后的原始 LLM 请求和响应。
具体入口见 `scripts/nl_tests/README.md`。

## 14. 故障排查

按以下顺序检查：

1. `agentctl -status`
2. `agentctl -health`
3. `agentctl -logs clawd 200`
4. 对应 `configs/channels/*.toml`
5. provider API key、额度和网络
6. 端口占用、磁盘和内存

常见问题：

- UI 无法访问：确认后端健康；云部署再检查 nginx/TLS/防火墙。
- 通道无响应：检查通道配置、绑定状态和对应 daemon 日志。
- Release 更新后仍显示旧版本：刷新版本状态并确认下载资产与系统架构匹配。
- 树莓派编译 OOM：使用 Release 包；必须构建时保持低并发并启用足够 swap。
- systemd 启动失败：先用 `--print` 审查生成 unit，再查看 journal。
- 签名芯片不可用：确认设备是否安装 MatrixAI 硬件、I2C 和 cryptoauthlib。

报告问题时提供结构化状态、错误码、相关日志时间段和系统信息，不要附带密钥。

## 找回结果和核对消息

1. 从任务历史打开对应报告。先看执行结果，再看投送状态。执行完成后仍可能有文件没送达。
2. 若提示需要核查，先打开原聊天核对内容。确认全部收到后再点击「我已收到」。缺少内容时按页面提示核查并补发。渠道明确拒绝且允许重试的部分可以单独补发。
3. 补发排队后先刷新状态。缺少回执或绑定失效时，请先核对账号和接收会话。可直接在报告中取回结果。
4. 需要以前的文件时，给出时间、文件名或原任务。指定「按原文件发送」可保留每个附件，指定「打成 ZIP」可合并下载。文件已删除或校验失败时，需要重新生成。
5. 长任务报告会显示摘要和保留的详情条数。点击「查看归档步骤」检查各步骤的最新状态。早期事件不可用时请保留任务编号，以便排查。

## 磁盘和备份

自动备份会先检查任务与可用空间，在服务运行时复制已提交的数据。遇到写入冲突会延后重试，原有备份仍会保留。先检查本地备份的验证结果，再看异机副本状态。恢复时先还原到新目录，核对文件与数据库，再决定是否切换。

开发工作区可用 `python3 scripts/clean_dev_artifacts.py --json` 预览编译缓存。按需给定时任务配置 `--apply --low-space-only`。此模式只在可用空间低于磁盘容量的 10% 且不足 8 GiB 时处理闲置超过一天的编译中间文件。检测到构建或无法核对文件占用时跳过清理。用户文件、对话、模型和已安装的技能保持原样。
