# mini-remote 文档中心

想了解一次远控怎样从设备发现走到第一下鼠标点击，可以直接阅读 **[01　项目目标与设计原则](design/01-overview.md)**。后续各篇按连接、授权、媒体、数据和交付展开。

## 设计与实现

| 阅读目的 | 入口 |
| --- | --- |
| 两端无法直连 | [中继架构与技术路线](design/17-relay.md) · [中继选型决策](adr/README.md#adr-005自建中继复用远控连接) · [部署与排障](relay.md) |
| 系统学习当前设计 | [软件设计说明书 · 全 17 篇](design/README.md) |
| 快速了解进程与代码分工 | [系统总体架构](design/02-architecture.md) · [源码导读](development/README.md) |
| 理解关键取舍 | [架构决策记录](adr/README.md) |
| 验证实现 | [按模块查找测试](testing/README.md) · [运行与验收记录](operations.md) |
| 排查现场故障 | [问题分析报告](../issues/README.md) |
| 追查旧版行为或早期选型 | [历史资料](archive/README.md) |

## 安装与使用

- [Linux X11](linux-x11.md)说明 Debian、Ubuntu 与 Deepin 的选包、登录条件、架构和双机验收。

- [使用指南](usage.md)介绍安装、跨网段添加、控制、声音和访问策略。
- [离线手册](help/01-start.md)按操作场景说明界面。[命令行手册](cli.md)说明本机自动化和会话选择。
- [构建与发布](linux-arm64-build.md)和[离线手册构建](../build/help/README.md)记录开发环境与构建步骤。

## 专题资料

下列文档保留更细的配置、兼容条件、原型或验证记录。涉及特定版本时，以各节标注的适用范围为准。

[局域网实现](mini-remote-lan.md) · [设备会话](device-sessions.md) · [设备身份](device-identity.md) · [安全策略](security-design.md) · [多人视频](shared-video.md) · [本地存储](storage.md) · [在线更新](updates.md)

[返回项目首页](../README.md)
