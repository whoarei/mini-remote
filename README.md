# mini-remote 0.16.0

![Windows 客户端配对示例与 Linux 远控实录。连接成功后，在远端编辑器中拖选、替换文字并保存文件。](docs/demo.gif)

mini-remote 支持 Windows 和 Deepin 电脑在局域网内互相远控，无需云端或中继。最多 16 人可同时操作一台电脑。每人可独立选屏、调节音量，所有人共用鼠标和键盘焦点。

## 设备会话与屏幕分享

两端都使用新版 mini-remote 时，在「设备」里选中对方就能发送内容。文字和图片直接显示，普通文件需对方确认接收。请仅在可信局域网内使用。点「分享屏幕」只邀请对方观看指定屏幕，需要操作键鼠时另点「请求控制」。Windows 在「本机 → 管理权限」设置长期访问，Deepin 在「设置 → 远程访问设置」管理。长期访问默认关闭。

[使用步骤](docs/help/01-start.md) · [功能与测试范围](docs/device-sessions.md)

## 使用帮助

从主窗口左下角的「帮助」或托盘的「使用帮助」打开离线手册。在主窗口按 **F1** 跳到当前页面，点设置项旁的提示图标查看对应说明。手册支持中文搜索、按平台筛选、截图放大和打印。连接失败时还可以点「排查问题」。

手册随 Windows 安装版、便携版及 Deepin DEB 分发。需要单独传阅时，可使用同版本发布附件中的 `mini-remote-help.html`。[从源码生成手册](build/help/README.md)

## 安装

在两台电脑上分别从 [GitHub Releases](https://github.com/whoarei/mini-remote/releases/latest) 下载对应的软件包，同一个程序即可发起和接受远控。

| 平台 | 安装方式 |
| --- | --- |
| Windows x64 | 运行 `mini-remote_0.16.0_windows-x64-setup.exe`，或完整解压便携版 ZIP 后运行 `mini-remote.exe` |
| Deepin 25 ARM64（RK3588、X11） | 在下载目录执行 `sudo apt install ./mini-remote_0.16.0_arm64.deb`。被控时，登录用户需属于 `video` 组 |

**Windows 0.13.0 及更高版本均可在线升级到 0.16.0。** 从 0.13.1 开始，安装版更新会静默运行新版安装程序，便携版按 ZIP 内的文件清单更新。0.11.2 及更早版本请手动升级一次。系统依赖和升级步骤见[安装与更新说明](docs/usage.md#安装)。

## 第一次连接

1. 在**被控端**打开「本机」，选择局域网 IP，点击「生成配对码」。将 8 位一次性码告知信任的人，配对码 120 秒内有效。
2. 在**远控端**打开「连接」，选中待配对设备，输入后 6 位并点击「连接」。找不到设备时，可手动输入对方的 IPv4 地址，再输入完整的 8 位码。
3. 在**被控端**核对请求来源。Windows 的一次性邀请需点击「允许本次控制」，Deepin 按本机访问策略确认。

**仅在可信局域网内使用。** 授权后，对方能查看并操作整个已登录桌面。请勿将配对端口映射到公网。

**关闭主窗口会保留连接。** 结束协助时，请在被控端侧边栏点击「断开连接」。多人连接时，可点击「断开全部」。

## 用命令行管理连接

0.14.0 新增 Unicode 输入、按需双向文本剪贴板、等待画面稳定、JSON 批处理、可选操作记录和实时状态订阅。执行 `mrctl skill` 可查看内置的 AI 操作指南。[批处理与 Skill 示例](docs/cli.md#批处理与操作记录)

**共享文本剪贴板默认关闭。** 如需传输，在被控端连接前打开「设置 → 共享文本剪贴板」。Deepin 接收中文输入时会通过粘贴写入，替换其剪贴板内容。

Windows 和 Deepin 均附带 [mrctl](docs/cli.md)。启动 mini-remote 后，在 Windows 程序目录运行 `.\mrctl.exe status --json`，或在 Deepin 运行 `mrctl status --json`。命令行管理默认开启，可在「设置」中临时关闭。配对码和批准操作保留在被控端窗口。

0.13.0 起支持同时远控多台电脑。用 `mrctl client sessions` 查看会话编号。仅有一条会话时可直接执行 `mrctl screenshot -o screen.png`。多条会话时需指定目标，例如 `mrctl -s c2 screenshot -o screen.png`。CLI 不会根据窗口焦点选择电脑。

命令行权限对同一用户下的所有程序生效。详见[多设备选择](docs/cli.md#同时远控多台电脑)和[截图、坐标换算与输入](docs/cli.md#在已连接的会话中操作桌面)。

## 更多用法

- [多人协助](docs/usage.md#多人共享桌面) · [远程声音](docs/usage.md#远程声音) · [画质与缩放](docs/usage.md#windows-控制端的画质与显示比例) · [Deepin 长期访问](docs/usage.md#deepin-被控端的长期访问)
- [完整使用指南](docs/usage.md) · [安全设计](docs/security-design.md) · [构建](docs/linux-arm64-build.md) · [运行与排障](docs/operations.md) · [项目架构](docs/mini-remote-lan.md)
