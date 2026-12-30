# mini-remote 设计图索引

初次阅读请从[软件设计说明书](../design/README.md)开始。这里按图号提供放大和打印入口，右侧链接可回到对应图所在的正文小节。[文档中心](../README.md)

## 连接与发现

| 图号 | 设计图 | 对应章节 |
| --- | --- | --- |
| 01 | [系统架构](architecture.svg) | [两端组件、端口与传输方向](../design/02-architecture.md#两端如何协作) |
| 02 | [服务探测流程](discovery.svg) | [合并同网段公告与直连地址](../design/04-discovery.md#合并公告与已保存地址) |
| 03 | [在线状态转换](presence.svg) | [首次漏检、恢复和离线](../design/04-discovery.md#页面如何判定离线) |
| 04 | [跨网段添加时序](direct-request.svg) | [单方发起、接收方确认与双方保存](../design/04-discovery.md#跨网段添加) |

## 会话与权限

| 图号 | 设计图 | 对应章节 |
| --- | --- | --- |
| 05 | [权限矩阵](permissions.svg) | [添加、核验、只读观看与远控](../design/06-authentication.md#从用户决定到实际权限) |
| 06 | [文件传输滑动窗口](transfer-window.svg) | [累计确认如何推进发送窗口](../design/11-transfer.md#发送窗口如何推进) |
| 07 | [Windows 无人值守](windows-service.svg) | [系统服务与桌面代理的权限边界](../design/14-platform.md#windows-无人值守) |
| 08 | [Deepin 特权采集](capture-boundary.svg) | [普通用户进程与特权采集服务](../design/13-security.md#deepin-的特权采集边界) |
| 09 | [设备身份与方向性绑定](identity-links.svg) | [一台设备的多条独立授权](../design/05-identity.md#方向性绑定) |

## 画面与输入

| 图号 | 设计图 | 对应章节 |
| --- | --- | --- |
| 10 | [首帧与输入时序](first-frame.svg) | [画面切换与输入目标校验](../design/07-session.md#首帧与输入目标) |
| 11 | [多人视频分发](shared-video.svg) | [按视图共享编码，按连接发送](../design/08-video.md#视图与订阅) |
| 12 | [动态帧率曲线](frame-rate.svg) | [三人场景的策略推算](../design/08-video.md#动态帧率) |
| 13 | [超时阈值对照](timeouts.svg) | [区分列表刷新与会话超时](../design/07-session.md#暂停恢复与结束) |

## 数据与交付

| 图号 | 设计图 | 对应章节 |
| --- | --- | --- |
| 14 | [SQLite 逻辑结构](schema.svg) | [设备资料、历史查询与图片读取](../design/12-storage.md#从旧资料到设备时间线) |
| 15 | [备份与迁移范围](storage.svg) | [本机快照与跨机导出](../design/12-storage.md#快照导出与恢复) |
| 16 | [双平台构建流水线](release.svg) | [版本检查、打包与发布条件](../design/15-update.md#同一提交如何生成发布包) |
| 17 | [在线更新决策](upgrade.svg) | [下载校验、会话确认与安装](../design/15-update.md#从检查到允许安装) |

## 自建中继

| 图号 | 设计图 | 对应章节 |
| --- | --- | --- |
| 18 | [中继三方架构](relay-architecture.svg) | [控制端、中继与被控端](../design/17-relay.md#三方架构与职责) |
| 19 | [中继连接时序](relay-sequence.svg) | [从登记到第一次点击](../design/17-relay.md#从登记到第一次点击) |
| 20 | [中继数据报封装](relay-datagram.svg) | [回环端口、加密记录与双向转发](../design/17-relay.md#信令怎样转为媒体隧道) |

## 文件传输

| 图号 | 设计图 | 对应章节 |
| --- | --- | --- |
| 21 | [共用文件传输引擎](file-channels.svg) | [聊天与远控的授权和传输路径](../design/11-transfer.md#共用传输引擎与独立通道) |

## 阅读与维护

图示对应当前源码。直连添加和主动探测从 `v0.25.0` 起提供。图中 IP 为示例，帧率曲线按示例条件推算。

所有 SVG 都可独立打开。运行 `node build/design-gallery.mjs` 会检查本索引与正文中的图片引用，并生成可离线浏览的 `dist/mini-remote-design.html`。图册支持方向键切换、缩放和打印。

设计变更时，优先用时序图标明双方动作和失败出口，用状态图表达等待、恢复与超时，用数据流图标明进程和权限边界。把图放在对应小节，保留关键条件与实现链接。SVG 中的 `title`、`desc` 和正文中的替代文字应随图更新。新增条目沿用上方表格，图号唯一，文件名与引用路径一致。
