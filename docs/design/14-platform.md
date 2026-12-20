# 14　Windows 与 Deepin 平台适配

两端共用消息、访问策略和会话逻辑，操作系统决定如何找到当前桌面、读取像素和执行按键。以切屏为例，双方都交换 `View`、`Ready` 和 `Ack`，但 Windows 创建原生视频窗口，Deepin 通过 GTK 和 GStreamer 呈现画面。

## 平台代码入口

| 职责 | Windows x64 | Deepin ARM64 / X11 |
| --- | --- | --- |
| 主窗口 | [同一套 Tauri 主程序](../../client/src/main.rs)与[界面](../../client/ui)，使用 WebView2 | 相同主程序和界面，使用 WebKitGTK 4.1 |
| 被控进程管理 | [共享会话管理](../../client/src/host_session.rs)启动本机工作进程 | 相同会话管理通过[系统适配器](../../host/desktop_bridge.py)启动 mini-host |
| 桌面操作 | [Windows 后端](../../host/src/windows.rs)和[原生采集输入](../../native/windows_host.cpp) | [X11 桌面](../../host/src/desktop.rs)和[本机采集客户端](../../host/src/capture.rs) |
| 控制端 | [Rust 会话](../../client/src/viewer.rs)和 [Win32 窗口](../../native/viewer.cpp) | [Rust 查看进程](../../host/src/view.rs)和 [GTK 查看器](../../host/remote_view.py) |

## 主窗口共用范围

两端都从 [index.html](../../client/ui/index.html) 加载设备、连接、本机、设置四页，使用同一套样式、主题、缩放、键盘导航、密码显隐和审批操作。修改主窗口只需维护 client/ui。系统差别集中在[本机设置](../../client/ui/access.js)中的服务区域和 [Linux 平台模块](../../client/src/linux)。Windows 无人值守使用管理员授权的桌面凭据。Deepin 登录前远控使用独立密码，服务的开启和关闭仍由 pkexec 授权。

Deepin 从 /usr/lib/mini-remote/mini-remote 启动。旧自启项的 mini-remote.py 仅转交启动参数。托盘、单实例、命令行套接字、长期访问策略和设备会话由 Tauri 主进程管理。系统适配器通过私有管道传递 logind 和 DDE 锁屏状态、调用文件选择器、处理剪贴板和系统更新。查看器、被控提示条和采集服务独立运行，视频帧不经过 WebView。

升级沿用 access.json 的网卡名、密码注册记录、授权和暂停状态。首次启动会读取旧版主窗口位置、页面、缩放、主题和配色，已有 WebView 偏好优先。关闭主窗口隐藏到托盘，退出程序才会结束后台工作。

普通桌面优先使用当前用户的权限。Windows 原生窗口用 Media Foundation 和 D3D11 处理视频。Deepin 查看器在启动时查找可用解码元素，再决定可以声明哪些能力。当前 Deepin 被控路径依赖 RK3588 的 DRM、RGA 与 MPP，不能从支持 Linux 查看推断其他显卡也能被控。

## Windows 无人值守

登录界面出现时还没有用户启动主窗口。管理员明确授权长期密码或可信设备后，认证和桌面代理由不同组件负责。图中从网络入口到物理控制台的先后顺序很重要，代理仅在远端通过认证后才交给本次连接使用。

![MiniRemoteAccess 验证凭据，MiniRemoteSession 在活动物理控制台中启动受限桌面代理](../diagrams/windows-service.svg)

1. [服务配置](../../client/src/session_service.rs)维护管理员批准的凭据和当前许可。可以只启用长期密码。密码变更、关闭或暂停时，原密码不能继续接入。新密码和新增设备需通过「更新服务配置」明确授权。
2. [网络服务](../../host/src/access/system.rs)接受密码、可信登录和可信重试。认证前后和会话运行期间都检查当前许可。系统服务不批准绑定，临时接收绑定申请时由普通桌面处理。
3. [会话服务](../../native/session_service.cpp)定位活动物理控制台，启动[桌面代理](../../native/console_agent.inc)。切换会话后结束旧代理，下一次连接重新枚举显示器。登录或解锁仍由 Windows 校验。

该模式限单人，覆盖登录界面和用户切换后的桌面。启用前需要确认整机授权范围。普通桌面的共享音频和剪贴板在此模式中不可用。

## Deepin 登录界面与锁屏

[LightDM 登录服务](../../host/login_service.py)单独配置网卡和登录前访问密码。配置入口调用现有密码注册逻辑，保存验证记录。运行时确认当前活动会话是登录界面，使用 LightDM 的 X11 授权启动 `mini-host --greeter`，向工作进程传入登录会话标识。

登录前服务只负责进入登录界面的远控。用户登录后的普通桌面由用户进程接管，沿用自己的授权策略。已有 Deepin 桌面连接可以跨锁屏保留，锁屏时的新连接还要检查同网段与无人值守许可。切换用户导致原会话不再活动时，应停止旧会话。

## 修改平台代码后的验证

修改共享消息时，两种控制端和两种被控端都要核对字段及回退行为。修改平台适配时，优先验证高风险的状态变化，包括显示器布局变更、锁屏与解锁、切换用户及关闭最后一个窗口。可对照[平台验收](../operations.md)和[构建说明](../linux-arm64-build.md)。

---

[上一篇 · 安全架构与威胁模型](13-security.md) · [设计目录](README.md) · [下一篇 · 构建、发布与在线升级](15-update.md)
