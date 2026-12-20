# 历史设计与版本资料

[文档中心](../README.md) · [当前设计说明书](../design/README.md)

历史内容保留原文路径和章节锚点，方便从旧提交、问题记录和发布说明回查。下表按演进阶段给出入口，旧版约束仅适用于当时的实现。

| 阶段 | 原始资料 | 当前设计 |
| --- | --- | --- |
| 一期 Windows 控制 Deepin | [最初的系统边界](../mini-remote-lan.md#一期设计与历史实现) · [早期硬件后端提案](../mini-remote-lan.md#可替换的硬件视频后端扩展目标) | [双角色架构](../design/02-architecture.md) |
| 早期单向认证 | [原有访问策略](../security-design.md#原有方向的访问策略) | [认证与访问控制](../design/06-authentication.md) |
| 0.5.0 多人协助 | [共享视频方案](../shared-video.md) | [视频传输和回退](../design/08-video.md) |
| 0.11.0 局域网在线发现 | [当时的公告行为](../mini-remote-lan.md#0110--局域网在线发现) | [主动查询与跨网段添加](../design/04-discovery.md) |
| 0.21.0 身份与数据升级 | [身份兼容方案](../device-identity.md) · [本地存储迁移](../storage.md) | [设备身份](../design/05-identity.md) · [数据与迁移](../design/12-storage.md) |
| 0.24.0 及先前版本 | [按版本回查](../mini-remote-lan.md#0240--windows-无人值守) · [验证记录](../operations.md) | [平台适配](../design/14-platform.md) |

[早期交互原型](../prototype/)用于回顾界面方案。现行操作以[使用手册](../help/01-start.md)和当前构建为准。
