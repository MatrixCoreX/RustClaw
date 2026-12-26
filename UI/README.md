# Agent Runtime UI

本目录是 Agent Runtime 的浏览器控制台前端项目。

控制台通过 `webd` 连接核心服务。在这里可以聊天、跟进任务、配置模型和查看主机状态。想把手册或文档交给 Agent 查询，可以从「记忆管理」打开知识库。 [知识库使用步骤](../README.zh-CN.md#知识库设计流程)

## 从哪里查看结果

- 打开「任务」并从历史记录进入任务报告，查看执行、验证和投送状态。补发前先核对原聊天。
- 在报告里查看并行任务。失败项满足重试条件时可单独重试。模型用量来自已记录的请求，缺失数据不能按零计算。
- 报告精简了长任务的执行记录时，可点击「查看归档步骤」。页面按步骤编号合并状态，并提示归档缺口。
- 在[备份状态面板](src/components/RuntimeCheckpointPanel.tsx)查看本地验证、异机同步、预计可用空间和下次重试时间。

## 技术栈

- Vite
- React
- TypeScript

## 目录说明

- `src/App.tsx`：主界面与主要页面逻辑
- `src/main.tsx`：前端入口
- `src/lib/`：前端辅助逻辑
- `dist/`：构建产物

## 本地开发

前置条件：

- Node.js
- npm

安装依赖：

```bash
cd UI
npm install
```

启动开发服务器：

```bash
cd UI
npm run dev
```

当前开发服务器默认监听：

- `http://127.0.0.1:3000`
- `http://<your-ip>:3000`

`package.json` 中的开发命令使用 `--host 0.0.0.0 --port 3000`，便于局域网设备访问。

## 构建

```bash
cd UI
npm run build
```

构建输出目录为 `UI/dist`。发布前应对候选提交运行 UI 与浏览器验证工作流，并使用通过验证的提交产物。 [验证与部署流程](../README.zh-CN.md#验证-ui-构建与部署)

类型检查：

```bash
cd UI
npm run lint
```

这里的 `lint` 实际执行的是 `tsc --noEmit`。

## 部署方式

Agent Runtime 当前常见的 UI 使用方式有两种：

1. 使用完整 Release 包中的 UI，由 `webd` 提供页面与 API 入口
2. 构建后复制到 nginx 静态目录，API 反向代理给 `webd`

根据已有产物和部署方式选择命令。

```bash
# 构建整个仓库时顺带构建 UI
./build-all.sh

# 同时构建前端并部署到 nginx
./build-ui-nginx.sh --build --deploy

# 已有构建产物时，更新当前配置的 nginx 站点
./build-ui-nginx.sh --copy-if-configured

# 安装 agentctl 启动器时一并部署 UI 到 nginx
bash install-agent-cmd.sh --deploy-ui-nginx
```

如果你只想本地安装而不部署 nginx，建议显式加上：

```bash
bash install-agent-cmd.sh --user --no-deploy-ui
```

## 与后端的关系

- 浏览器入口是 `webd`（默认 `http://127.0.0.1:8788`），也可以使用 nginx 对外地址
- `clawd` 只提供本机内部 API，不直接提供网页或公网入口
- UI 通过 `webd` 使用健康检查、任务、鉴权、配置和日志接口
- 登录、会话与内部 API 请求只访问填写的最终地址，不跟随重定向；外链和媒体请求不受这项限制
- Cookie 会话继续使用 CSRF 校验；直接 Key 仅保留在当前内存中。退出或换账号后，旧身份响应不能更新当前身份
- 登录期间不能重复提交凭据；修改服务地址会使未完成登录失效，可以直接登录新地址。重复退出不会重复发送退出请求或清除后续新会话
- 本机 HTTP 仍可使用；这不提供网络加密，不可信网络应使用 HTTPS

如果后端没有启动，UI 中依赖 API 的页面将无法正常工作。

## 认证回归测试

```bash
cd UI
npm ci --ignore-scripts
npm test
npm run lint
node node_modules/playwright/cli.js install chromium
node test/runtime-api-transport.browser.mjs
node test/authentication-ownership.browser.mjs
node test/authentication-concurrency.browser.mjs
```

浏览器测试使用独立的临时页面服务、回环 HTTP 服务和测试凭据，不访问真实
后端、不调用模型。它们覆盖正常密码/Key 登录、同源与跨源五种重定向，以及
响应头已经返回、正文仍在等待时退出并更换账号、切换服务地址、重复回车和
重复退出后的新登录。也可通过
`BROWSER_EXECUTABLE` 指定测试浏览器；该配置不改变业务技能使用的浏览器。

### Saved workflow editor

Use an array for serial steps or a versioned object for explicit dependencies in the advanced editor. See the [graph example](../docs/saved_workflow_graph.md) and [中文说明](../docs/saved_workflow_graph.zh-CN.md). The server validates the definition and checks authorization again when scheduling.
