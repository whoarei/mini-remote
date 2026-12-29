# 源码导读

[文档中心](../README.md) · [设计目录](../design/README.md) · [测试索引](../testing/README.md)

## 跟踪一次仅凭 IP 的控制请求

选择一台正在运行、尚未绑定的设备作为被控端。以下顺序跨越两台电脑，函数间有网络、进程或线程边界。

| 顺序 | 从哪里读 | 应观察的状态 |
| --- | --- | --- |
| 1 | [Windows 连接请求](../../client/src/access.rs)或 [Deepin 查看工作进程](../../host/src/view.rs) | 选择本次请求、观看或已有凭据 |
| 2 | [request::connect 与 incoming](../../core/src/chat/request.rs) | 请求通道携带的预期身份、本机决定和一次性票据 |
| 3 | [receive_request](../../host/src/access.rs) | 核对连接来源，生成已认证信令 |
| 4 | [Peer::connect_while](../../core/src/rtc.rs)和 [mini_init](../../native/transport.cpp) | SDP 交换、传输就绪和能力标志 |
| 5 | [stream](../../host/src/lib.rs)和 [Subscription::poll](../../host/src/shared.rs) | 视图编号、格式变化和关键帧 |
| 6 | [Windows 渲染](../../native/viewer.cpp)或 [Deepin 渲染](../../host/remote_view.py) | 显示首帧后发出确认 |
| 7 | [控制权仲裁](../../host/src/control.rs)、[输入状态](../../host/src/input.rs)及 [Windows](../../host/src/windows.rs) 或 [X11](../../host/src/desktop.rs) 后端 | 当前操作者、控制权版本、选屏、按键持有和释放 |

## 修改前确认影响范围

- 新增 [Msg](../../core/src/lib.rs) 字段时，同时核对两端序列化、旧版接收行为、[只读限制](../../core/src/watch.rs)和[通道分派](../../core/src/rtc.rs)。
- 调整授权时，同时检查 [Windows 审批](../../client/src/host_session/approval.rs)、[Deepin 授权存储](../../client/src/linux/host_access.rs)和[共享策略](../../core/src/host_policy.rs)。
- 调整数据库时，同时核对[升级事务](../../core/src/storage.rs)、[快照与导入](../../core/src/storage/manage.rs)、[历史读取](../../core/src/storage/history.rs)及旧配置兼容。

构建命令与依赖见[构建说明](../linux-arm64-build.md)。平台打包和验证顺序以[工作流](../../.github/workflows/release.yml)为准。
