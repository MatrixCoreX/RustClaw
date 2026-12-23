# 简体中文文档索引

<img src="./app-illustration.png" width="420" alt="应用示意图" />

第一次使用时，可以先在 [RustClaw 官方网页（中文）](https://rustclaw.matrixai.one/zh/) 了解功能和安装方式。本页收录 MatrixCoreX 仓库中的中文文档。

完整版中文总览：

- [项目总览](README.zh-CN.md)

英文版：

- [English README](README.md)

## 我该先看哪个

如果你是第一次接触这个仓库，建议按下面顺序阅读：

1. [中文项目总览](README.zh-CN.md)
2. [使用手册](USAGE.md)
3. [前端控制台说明](UI/README.md)

## 按场景找文档

### 1. 想快速了解项目是什么

- [中文项目总览](README.zh-CN.md)包含架构和流程图。

### 2. 想安装、构建、启动、排障

- [签名发布包安装说明](docs/release_installation.zh-CN.md)
- [使用手册](USAGE.md)

### 3. 想看前端 UI 怎么开发和部署

- [前端控制台说明](UI/README.md)

### 4. 想新增普通 `runner` 技能

- [多语言技能 SDK 合同](docs/skill_sdk_contract.zh-CN.md)
- [技能开发文档](skill_develop/README.md)
- [技能编写规范](skill_develop/skill_authoring_strict.md)

### 5. 想看外部技能示例

- [多语言技能 SDK 合同](docs/skill_sdk_contract.zh-CN.md)
- [外部技能示例](external_skills/example/README.md)

### 想让 Agent 按自己的文档回答

- [导入知识库、查看已收录文档和提问](README.zh-CN.md#知识库设计流程)

## 当前推荐入口

- [中文项目总览](README.zh-CN.md)
- [Agent Loop 架构和运行流程图](README.zh-CN.md#agent-loop-架构)
- [使用手册](USAGE.md)
- [多语言技能 SDK 合同](docs/skill_sdk_contract.zh-CN.md)
- [前端控制台说明](UI/README.md)

## 架构与运行时流程

[Agent Loop 架构](README.zh-CN.md#agent-loop-架构)包含架构导语、运行时流程图、LLM 请求流程图和逐项说明。

## 常用入口

- [操作与排障](USAGE.md) · [控制台](UI/README.md)
- [架构章节](docs/architecture/README.md) · [飞书接入](docs/architecture/18-feishu-integration.zh-CN.md) · [远程访问](docs/architecture/19-remote-access.zh-CN.md)
- [文件交付与补发](docs/architecture/11-task-artifact-delivery.zh-CN.md) · [知识检索](docs/architecture/17-rag-knowledge-retrieval.zh-CN.md)
