# Linux X11 桌面支持

[使用指南](usage.md) · [平台架构](design/14-platform.md) · [验收记录](testing/linux-x11.md)

## 选包与登录条件

0.41.0 起支持通用 Linux X11 桌面。先在目标电脑执行 `dpkg --print-architecture`。同一份包可控制其他电脑，也可在获得许可后接受控制。每个架构只安装一个包。

| 环境 | 选包 | 可用的被控方式 |
| --- | --- | --- |
| Debian 12 / 13、Ubuntu 22.04 / 24.04，x86-64 | `_amd64.deb` | 已登录的本地 X11 桌面，H.264 软件编码 |
| Debian、Ubuntu，64 位 ARM | `_arm64.deb` | 与 amd64 相同的软件路径，验收范围见下文 |
| Deepin 25，RK3588 | `_arm64.deb` | 板载驱动和运行库可用时使用 DRM、RGA 和 MPP |

在桌面终端查看 `echo "$XDG_SESSION_TYPE"`。要接受控制或只读分享，需登录本机 `seat0` 上的 X11 会话。使用 Wayland 时，请先保存工作，注销后选择 Xorg 或 X11。安装 DEB 不会切换桌面或替换登录管理器。

安装可用 `sudo apt install ./mini-remote_版本_架构.deb`，将文件名替换为实际下载的包。关闭旧托盘后再安装。来自同一版本的不同测试包需要显式加 `--reinstall`。开发包在正式发布前没有配套的在线恢复资产，请保留本地安装包和备用访问方式。

### 访问权限

- **本次协助**　退出锁屏、打开托盘、核对远端身份后批准。无需安装常驻远控服务。
- **长期访问**　在「本机」保存桌面访问设置，再经管理员授权配置服务。未选择后台方式时，桌面锁定、用户切换或退出托盘后停止普通访问。
- **登录前访问**　仅在管理员选择后台凭据且系统确认唯一、活动的 LightDM X11 登录界面时可用。GDM 等其他管理器使用登录后的桌面代理，不接管系统登录画面。
- **硬件采集**　仅 RK3588 路径要求 `video` 组和板载库。普通桌面无需开放 DRM 设备，也不需要安装 MPP、RGA 或 DDE。

## 实机试装

首轮建议用一台可在现场操作的电脑，只对专用测试窗口试用。保留原安装包和备用登录方式。关闭旧托盘，在安装包和同版 `SHA256SUMS` 所在目录执行下列命令。先核对架构和摘要，校验通过后安装。命令中的版本号对应 0.43.1。

```bash
arch=$(dpkg --print-architecture)
deb="mini-remote_0.43.1_${arch}.deb"
awk -v file="$deb" '$2 == file' SHA256SUMS | sha256sum -c - &&
  sudo apt install --reinstall "./$deb"
```

在应用菜单中启动 mini-remote。以下检查从登录用户的桌面终端执行，无需管理员权限。

```bash
dpkg-query -W mini-remote
echo "$XDG_SESSION_TYPE"
mrctl --json host capabilities
```

1. **普通 Debian 或 Ubuntu**　做被控端时会话类型应为 `x11`。通用后端的 `codecs` 应只有 `h264`。如果登录的是 Wayland，保存工作后注销并选择 Xorg 或 X11。无需安装 Deepin 组件，也无需加入 `video` 组。
2. **两机互控**　在已获许可的测试网内发起本次协助，由现场用户确认。先移动鼠标，再点击测试窗口并输入一段文字。切换一次分辨率，核对画面比例和点击位置。控制端运行 `mrctl --json client stats`，检查 `view_ready`、`input_ready`，记录 `codec`、`fps` 和 `frame_age_ms`。只读旁观者的 `input_ready` 应为假。
3. **权限检查**　普通桌面授权在锁屏后应断开。只有明确开启后台授权的身份才可接入同一用户的锁屏。GDM 需要本机先登录。已配置登录前权限的 LightDM 才测试系统登录画面。结束时断开所有测试连接，移除临时授予的访问权限。
4. **RK3588 板级复验**　在有配套驱动、MPP 和 RGA 的 ARM64 板上查看 `systemctl is-active mini-remote.socket`，并用 `id -nG` 核对当前用户的 `video` 组权限。确认硬件通路后，再用支持 H.265 的控制端检查实际协商结果，并核对 H.264 兼容连接。需要无屏使用时，另在支持 HDMI 强制输出的板上验证插拔与恢复。

记录发行版、桌面类型、处理器、安装包摘要和上述结果。出现不可操作、错误授权或重复断线时，请先停止试用并保留现场登录方式。恢复原版本时只使用匹配当前架构的已知安装包，恢复后复查权限和监听状态。

## 架构

```mermaid
flowchart LR
    C[控制端] --> A[认证与会话授权]
    A --> S[按显示视图共享编码器]
    S --> B{本机采集后端}
    B -->|通用 X11| X[用户进程 ximagesrc]
    X --> E[缩放和 x264 编码]
    B -->|RK3588 套接字| R[独立 DRM / RGA / MPP 服务]
    E --> Q[有界视频队列]
    R --> Q
    Q --> W[WebRTC 或中继传输]
    W --> V[控制端解码显示]
```

### 采集与显示

1. [查看器](../host/remote_view.py)和[查看进程](../host/src/view.rs)只处理认证、传输、GStreamer 解码与交互。打开远控窗口无需本机采集权限。控制端能解码 H.265 并不代表本机能编码 H.265。
2. [共享会话](../host/src/shared.rs)按视图分配编码器，综合本机和所有观看者的能力决定格式。通用后端只协商 H.264。支持硬件的会话保留既有 H.265 协商和降级策略。`mrctl host capabilities --json` 返回本机编码能力。
3. [采集适配器](../host/src/capture.rs)在本机选择后端。ARM64 包包含板级助手，安装时检查设备树、MPP 和 RGA，仅在符合条件的板上启用 `mini-remote.socket`。连接已有采集套接字被拒绝时，程序不会切换后端绕过拒绝。单独的测试套接字继续供隔离回归使用。
4. [软件采集子进程](../host/x11_capture.py)通过匿名 Unix 套接字对接收本地请求。它继承当前用户的 X11 环境，校验会话、用户、显示和取景范围。它不监听网络、不接收密码，不从远端解析管线文本。XFixes 光标通过现有控制通道同步。
5. X11 采集使用指定矩形、缩放、I420 转换和低延迟 H.264 编码，输出带起始码、按访问单元分帧的视频。每帧上限 8 MiB。支持请求关键帧、动态帧率和码率。最后一名订阅者离开后关闭通道、回收进程。布局变化仍由 RandR 通知和周期复查触发重建。
6. [画面输出](../host/video_output.py)为每个查看窗口创建一个 GLib 事件源。工作进程的管道和解码线程共用该事件源，多次通知合并为一次主线程处理。先清除就绪标记再绘制，保留绘制期间到达的下一次通知。关闭窗口时注销事件源。

画面停滞超过 800 毫秒时，被控端暂停输入并释放按键。超过 2 秒仍无帧时，优先按既有规则降低编码规格。独立读取线程对 X11 采集通道设置 2.5 秒超时，即使主线程阻塞于 X 请求也能回收卡住的子进程。基础规格下，只有本地读取超时且已收到过关键帧，才可在 60 秒内重建一次。所有观看者共享这次重建。重建清空旧画面，新进程重新核验系统会话，控制端确认新首帧后才恢复输入。授权拒绝或采集进程关闭通道时不会触发这次重试。持续停帧时仍执行 4 秒的视频超时检查。

### 桌面与系统服务

[桌面桥](../host/desktop_bridge.py)订阅 logind 的活动状态和锁屏信号。DDE 可用时叠加其锁屏信号。软件采集进程独立复查本机活动会话。Xwayland 上即使存在 `DISPLAY`，也不会获得整个桌面的采集许可。

采集时每隔约 250 毫秒复查会话，每次总线调用最多等待 500 毫秒。仅在查询超时时停止管线，再尝试最多两次重新核验。只有原用户、会话、显示和权限仍然匹配才会重新产生关键帧。明确拒绝、锁屏授权不符或用户切换不会进入重试。

[路由服务](../host/service_router.py)只将已接入的连接转交给活动用户的工作进程。网卡选择和用户授权相互独立。每轮读取本机 IPv4 地址时排除未选择网卡上的同名地址。桌面代理必须通过内核提供的对端 UID 校验。

| 模式 | 服务身份 | 服务取得的信息 |
| --- | --- | --- |
| LightDM | 已有的 `lightdm` 用户 | 经管理员限定的凭据和身份快照，使用前再次检查撤权记录 |
| 仅登录后 | systemd 动态用户 `mini-remote-router` | 仅管理账户 UID、网卡范围和运行模式。通过[本机系统适配器](../host/linux_system.py)核对活动座席，认证留在用户桌面 |

动态用户通过 [sd_seat_get_active](https://manpages.debian.org/bookworm/libsystemd-dev/sd_seat_get_active.3.en.html) 确认 `seat0` 的活动用户和会话，再用 [sd_session_get_type 等接口](https://manpages.debian.org/bookworm/libsystemd-dev/sd_session_get_type.3.en.html)检查会话是否为本地 X11 用户桌面。普通授权在锁屏时终止。已获后台授权的成员可以保留连接，软件采集进程会在锁屏和解锁时重新校验权限，切换期间不沿用上一幅画面的输入坐标。

未配置服务时不会启用常驻远控端口。仅登录后模式由配置助手写入固定的 systemd 覆盖配置。管理员移除服务时清理该配置。程序不读取或复制 GDM 登录凭据。

### 可信设备的连接耗时

命令行已指定被控端地址时，[目标查询](../core/src/signaling/direct.rs)只向该地址的远控端口发送已有的公开能力请求。已选地址、在线服务和本地有效绑定都匹配，才省去 1.8 秒的多播发现。任一条件不满足时回到完整发现。目标身份提示由本机记录提供，实际连接仍验证身份与授权。普通设备列表继续列出多个地址，且不会把某个 IP 的文件传输能力套用到另一个地址。

### 安装包与在线更新

[安装脚本](../build/package.sh)按构建目标写入 DEB 架构。通用主程序和工作进程都不链接板级库，仅 arm64 的 `mini-capture` 连接 MPP、RGA。发布工作流核对两份 DEB 的版本、架构、手册和摘要。

[更新模块](../host/updates.py)只查找匹配当前架构的正式包和恢复包。[前端授权助手](../client/src/linux/update.rs)从本地暂存区打开对应的文件。[提权助手](../host/install-update)再次独立核对包、架构、版本和摘要。通用桌面检查软件采集文件，已启用硬件采集时检查套接字，已启用常驻服务时还需确认监听恢复。

## 构建

在 x86-64 Linux 上准备 Docker、rustup、Node.js 22 或 24、npm、curl 和 unzip。在项目根目录执行。首次需联网。两种架构使用 Ubuntu 22.04 用户空间进行最终链接，避免引入较新系统独有的 glibc 符号。原有 [Windows 板级构建流程](linux-arm64-build.md)仍可使用 Debian 12 的工具链和已核对的本地 SDK。

```bash
rustup target add aarch64-unknown-linux-gnu
bash build/linux/prepare.sh
bash build/linux/build.sh amd64
bash build/ci-arm64.sh
```

ARM64 的 CI 入口还会运行原生单元测试，并准备仅用于链接的公开板级 SDK。已有 SDK 时可改用 `RK_SDK=/绝对路径 bash build/linux/build.sh arm64`。开发机可通过 `UBUNTU_MIRROR`、`UBUNTU_PORTS` 分别指定 amd64 和 arm64 的 Ubuntu 镜像根地址。保留 APT 签名验证。

默认产物写入 `dist/`，缓存位于 `~/.cache/mini-remote/linux`。可通过 `LINUX_OUT`、`LINUX_BUILD_CACHE` 指定绝对路径。在准备好依赖、帮助文件、Rust 工具链和构建镜像后，可设置 `CARGO_NET_OFFLINE=true` 重复构建。容器执行最终编译时禁用网络，源代码、Rust 工具链和依赖注册表均只读挂载。

## 测试

先运行 `python3 build/test-update.py`。随后用新的容器安装实际 DEB，先检查运行库和 GStreamer 元素，再引入 Xvfb 做实时取景、颜色、缩放、帧率、关键帧和 GTK 跨线程通知测试。已安装 PyGObject 和 GdkPixbuf 的开发环境还可运行 `python3 -IB build/linux/test-dispatch.py`，在两个独立进程中比较旧版和新版通知方式的常驻内存增量。

```bash
for base in debian:bookworm-slim debian:trixie-slim ubuntu:22.04 ubuntu:24.04; do
  docker run --rm -v "$PWD:/src:ro" "$base" bash /src/build/linux/test-deb.sh
done
```

有 ARM64 用户态模拟器的 Docker 构建机可加 `--platform linux/arm64` 重跑。该测试不运行真实显示管理器，也不估计硬件帧率。

完整桌面测试需要 Linux Docker 引擎能访问 `/dev/kvm`。下面的[实验环境](../build/linux/lab/run.sh)从发行版基础镜像创建可重复使用的磁盘，每次通过临时覆盖层启动两台虚拟机。测试账户具有虚拟机内的管理权限。虚拟机只在无外网路由的容器中互联，管理端口仅绑定该容器的回环地址。请始终使用入口脚本，勿在日常工作机上直接执行镜像初始化脚本。

```bash
bash build/linux/lab/run.sh d12 u24 --switches 20 --rounds 100 --group --lock --stall --greeter --measure --soak 28800
bash build/linux/lab/run.sh d13 u22 --switches 20 --rounds 100 --group --lock --stall --greeter --measure
bash build/linux/lab/run.sh u22 d13 --switches 2 --rounds 2 --soak 7200
```

脚本核对实际安装、设备发现、双向认证、解码画面、点击和输入结果、切换分辨率、断开、重连及卸载。并发测试为每名观看者创建独立的测试身份，验证首帧解码、后续收帧和进程数量。长测核对两端会话编号，记录持续时间、帧率、画面年龄和两个工作进程的常驻内存，期间不自动重连。测试机缓存保存在 `~/.cache/mini-remote/x11-lab`，可通过 `MINI_VM_CACHE` 另选目录。

`--stall` 在隔离虚拟机内暂停测试用户的采集进程，再由测试窗口占用 X 服务器 2.9 秒。前两次分别验证降帧和基础规格重建，每次核对新画面、原会话编号和实际点击结果。第三次暂停采集，验证恢复次数受限，连接和采集进程都退出。另开一次连接，主动关闭采集通道，确认不会自动恢复。这些用例在连续连接计时前单独运行。

可选参数 `--lock` 在第二台 GNOME 桌面核对普通授权和后台授权的差别。`--greeter` 在第一台 Debian 测试机退出桌面后检查 LightDM。将 `LINUX_PREVIOUS_DEB` 指向较早的通用 amd64 包，可加测取消安装、安装缺失采集文件的临时测试包后自动回滚、监听恢复和再次升级。故障包只在离线测试机内生成。
