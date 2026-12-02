# Raspberry Pi aarch64 Release 包

## 在树莓派上安装

首次在 64 位 Raspberry Pi OS 上安装时，请按[官网树莓派安装指南](https://rustclaw.matrixai.one/zh/raspberry-pi-install/)操作。先在树莓派上用 `--check-only` 运行 [install-latest-release.sh](../install-latest-release.sh)，确认所选版本标签以 `pi-aarch64-` 开头。指南给出了安装签名包和检查服务状态的命令。需要手动验签时，请参阅[发布包安装说明](release_installation.zh-CN.md)。

以 [2026 年 12 月 1 日的树莓派版本](https://github.com/MatrixCoreX/RustClaw/releases/tag/pi-aarch64-2dcbe83a82e8)为例，首次安装所需的完整压缩包为 843,932,674 字节（约 805 MiB），已有安装使用的更新包为 212,187,512 字节（约 202 MiB）。解压还需要额外的磁盘空间。要测量执行任务时的内存占用，请参阅[运行时内存指南](architecture/runtime_memory_profile.md)。

## 构建与发布

以下步骤供维护者通过 GitHub Actions 构建和发布预编译包。

推荐命令：

```bash
./release-latest.sh --platform pi
```

脚本创建并推送下一个 `pi-aarch64-YYYYMMDD[-N]` tag，触发 `Build Pi aarch64 Release` 并发布正式 GitHub Release。也可以手动运行 workflow；只有测试包不应成为普通更新源时才设置 `prerelease=true`。

只构建签名验收候选包、不创建或更新 GitHub Release：

```bash
gh workflow run pi-aarch64-release.yml -f publish_release=false
```

记录该次运行的源码 SHA，整轮成功后下载 `agent-runtime-pi-aarch64` Actions artifact。
交叉编译、依赖、receipt、签名、SBOM 和 provenance 校验仍完整执行。不部署、不创建
tag、不发布或清理 Release。仅设置 `prerelease=true` 仍会发布 Release，并非只构建模式。
手动运行默认仍发布；显式推送发布 tag 的行为也保持不变。

Workflow 构建：

- `aarch64-unknown-linux-gnu` Rust workspace 二进制；
- `UI/dist`；
- 依据所选 product identity 的 `release_artifact_id`、平台和 tag 命名的 runtime archive；
- 对应 `.sha256`、`.spdx.json`、`.manifest.json` 和 `.manifest.json.sig`。

Archive 上传为 workflow artifact；仅在启用发布时上传为 GitHub Release asset。

旧 Release 默认保留，只有维护者显式运行独立清理 workflow 才会删除。删除某个平台的
旧版前须验证替代版本；只构建候选包不会触发清理。

## 树莓派更新说明

已有安装必须保留：

- `configs/`
- `data/`
- `logs/`
- `.pids/`

`data/` 同时包含主运行时数据库和 `data/skills/` 下的技能私有库；更新时必须
保留整个目录，不能只保留 `agent-runtime.db`。

更新包提供二进制、脚本、prompt、migration 和 `UI/dist`，不得用包内默认值覆盖线上 secret 或 channel 设置。

替换文件后重启所需服务。仅后端更新重启 `clawd`；完整 runtime 更新还应重启已选择 channel adapter。

Admin Release 更新路径验证 checksum、保留 runtime 目录，并通过原子替换逐个更新预编译二进制，避免覆盖正在运行的 `clawd` 时出现 `Text file busy`，随后重启 `clawd`。systemd 托管的 Linux 安装会用独立 transient unit 调度重启，避免旧 service 停止时同时杀死自己的重启进程。已有 Agent Runtime nginx site 时直接复制包内 `UI/dist`，不在树莓派本地编译 UI；没有 nginx 的本地安装不会被配置 nginx。
