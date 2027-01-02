# 测试与验收索引

[文档中心](../README.md) · [设计目录](../design/README.md) · [运行与验收记录](../operations.md)

先按修改范围定位自动化测试，再选择对应的双机或实机验证。下表列出可重复核对的行为，测试脚本的位置不代表本次已经执行。

| 设计 | 测试入口 | 重点核对 |
| --- | --- | --- |
| [自建中继](../relay.md) | [配对](../../relay/src/server/tests.rs) · [记录校验](../../core/src/signaling/tunnel.rs) · [隔离网络](../../build/test-relay.py) · [跨平台](../../build/test-relay-native.py) | 凭据分离、拒绝重放和错身份、首帧、键鼠、并发撤权和中继重启 |
| [Android 控制端](../design/16-android.md) | [模拟器与 Windows 测试](../../android/test.ps1) · [ARM64 隔离测试](../../android/test-phone.ps1) · [真机远控记录与构建](../../android/README.md) | 原生发现、二维码解析、审批取消、虚拟鼠标、快捷切屏、原样输入、草稿回执、H.264 与 H.265、弱网与撤权、批量文件与只读分享 |
| [发现](../design/04-discovery.md) | [地址与探测单测](../../core/src/signaling/direct.rs) · [直连联调](../../build/test-direct.py) | 旧版探测跳过、取消添加、回执丢失后重试 |
| [身份与授权](../design/06-authentication.md) | [身份测试](../../core/src/identity/tests.rs) · [权限测试](../../build/test-access.py) | 换地址、身份冲突、暂停和撤销 |
| [会话与输入](../design/07-session.md) | [持键测试](../../host/src/input.rs) · [会话测试](../../build/test-session.py) · [文本测试](../../build/test-text.py) | 切屏、丢失首帧、按键释放 |
| [鼠标激活和控制权](../design/10-input.md) | [仲裁测试](../../host/src/control.rs) · [Windows 查看器](../../build/test-viewer.cpp) · [双控制端](../../build/test-linux-view.py) · [Android](../../android/app/src/androidTest/java/org/miniremote/ProtocolTest.kt) | 连续移动、接管首击、长按保护、旧输入丢弃与本机优先 |
| [Windows 键鼠输入](../design/10-input.md) | [输入拒绝测试](../../host/src/windows/input/tests.rs) · [代理管道测试](../../build/test-session-service.cpp) | 定位失败、清理按键、继续传帧、桌面切换 |
| [视频](../design/08-video.md)与[声音](../design/09-audio.md) | [媒体传输](../../build/test-audio.cpp) · [帧率策略](../../host/src/shared.rs) · [播放缓冲](../../core/src/audio/player.rs) · [声音界面](../../build/test-audio-ui.py) | H.264 和 H.265 分片丢失、乱序与关键帧恢复，慢订阅者、音源切换和授权撤销 |
| [文件](../design/11-transfer.md)与[存储](../design/12-storage.md) | [双机测速](file-transfer.md) · [聊天文件流](../../core/src/chat/tests/stream.rs) · [远控文件流](../../core/src/chat/transfer/desktop/tests.rs) · [存储测试](../../core/src/storage/tests.rs) | 窗口推进、通道协商、取消、异常中止、历史迁移与恢复 |
| 双平台主窗口 | [页面交互](../../build/test-conversations.cjs) · [Linux WebKitGTK](../../build/test-tauri-linux.sh) · [原生会话](../../build/test-tauri-viewer.py) | 访问配置、锁屏、长期密码、首帧和退出 |
| [系统服务](../design/14-platform.md) | [Windows 控制台](../../build/test-session-service.cpp) · [Deepin 登录](../../build/test-login.py) | 密码及设备独立授权、配置更新、用户切换、旧代理退出 |
| [Windows 用户桌面代理](../design/14-platform.md#同一桌面代理重启后的剪贴板恢复) | [授权与队列回归](../../host/src/access/system/bridge_tests.rs) · [隔离复测](../../issues/2026-12-31-windows-clipboard-recovery.md) | 代理退出、心跳超时、原会话恢复双向文字和文件、撤权与跨桌面拒绝 |
| [更新](../design/15-update.md) | [Windows](../../build/test-windows-update.ps1) · [Deepin](../../build/test-update.py) | 错误包、文件冲突、安装失败 |

[持续集成工作流](../../.github/workflows/release.yml)列出了构建前后的检查顺序与依赖。[运行与验收](../operations.md)另列实际测试环境、操作步骤和已知限制。记录实测结果时注明两端构建、角色、桌面状态及观测日志，便于区分协议不兼容和平台问题。

## 通用 Linux X11

[测试范围与执行步骤](../linux-x11.md#测试)覆盖 amd64、arm64 的干净安装、[X11 实时采集](../../build/linux/test-x11.py)和[两台完整虚拟机](../../build/linux/lab/run.sh)。测试中的桌面、账号和输入均限于隔离环境。验收时分开记录模拟环境、完整桌面与板级实机的结果。

## 自建中继

运行 `cargo test --locked -p mini-relay -p mini-core` 和 `./build/verify.ps1`。桌面界面用 `./build/verify-interactions.ps1 -WindowsOnly` 检查。Linux 联调需与下文相同的本机架构 mini-host、带 GTK 和 H.264 解码器的 GStreamer、Xvfb、xev、iproute2、dbus-run-session 和一帧 640 × 480 的 H.264 IDR。所有目录和凭据均使用临时测试数据。

```sh
cargo build --locked -p mini-relay
export LAB_RELAY="${CARGO_TARGET_DIR:-$PWD/target}/debug/mini-relay"
# LAB_BIN 和 LAB_FRAME 分别为 mini-host 与测试帧的绝对路径
timeout 70 unshare -Urn /usr/bin/python3 build/test-relay.py
LAB_RELAY_WAN=1 timeout 70 unshare -Urn /usr/bin/python3 build/test-relay.py
```

脚本将中继、被控机和控制端放在三个独立网络命名空间，验证两台端点互无直达路由。第二条测试还用 netem 对四个方向分别加 20 ms 延迟、3 ms 抖动和 0.2% 丢包。测试包括错误密码、错误设备 ID、实际解码、虚拟桌面键鼠、两种凭据并发、撤销其中一台、断线和重新登记。

Windows 设置相同的三个环境变量，取 WSL 中的绝对路径。先编译调试版 Windows 程序，准备同目录的 `datachannel.dll`，然后运行 `python build/test-relay-native.py`。执行 `android/test.ps1` 安装实验 APK 后，可运行 `python build/test-relay-native.py emulator-5556`（替换模拟器编号）。测试只在 WSL 虚拟网卡上临时开放一次中继转发，凭据经匿名管道或实验应用私有文件传递，桌面采集和输入均在隔离 Xvfb 内完成。

设置 `MINI_EXE` 指向解压后的 Windows 便携程序后，运行 `python build/test-relay-native.py --package` 可验证发布版原生解码和首帧确认。只有调试版会向 Xvfb 发送测试输入。用 Android 模拟器运行时，实验应用会先解析桌面端生成的二维码，再用解析出的连接码完成认证。

## 视频传输

用 C++20 将 [test-audio.cpp](../../build/test-audio.cpp) 链接到项目使用的 libdatachannel。默认模式覆盖音频和控制通道、视频乱序、序号回绕、不可恢复的中间分片与尾包丢失、请求关键帧和恢复。用参数 `127.0.0.1 --paced` 额外检查接近 28 Mbps 的持续发送。分片边界用例还验证恰好 8 MiB、超限 1 字节、4096 包重排距离和超限后的关键帧恢复。集中缺包用例检查跨批次请求、独立过期及跨越 16 位序号边界的重传。

在 x64 开发者 PowerShell 中运行 `build/test-display.ps1`，其中 [test-nv12.cpp](../../build/test-nv12.cpp) 以逐像素结果对照向量化转换，覆盖非对齐起始地址、短行、尾部不足 8 个像素和 4K 宽度。另用 [test-encoder.cpp](../../build/test-encoder.cpp) 验证 1080p60、双屏并排、4K30 与 4K60，检查动态码率和关键帧请求。

[采集状态测试](../../build/test-desktop-capture.cpp)用模拟帧覆盖多屏坐标、首帧超时、静止补帧、关键帧、丢失设备与回退，不访问真实桌面。[显卡色彩测试](../../build/test-capture-gpu.cpp)用生成的色块检查缩小画面和 NV12 两个平面的偏移，在缺少硬件视频处理能力时报告跳过。`-SessionOnly` 只运行无需显卡的部分。

在已解锁的 Windows 机器上可运行 `./build/verify.ps1 -DesktopCapture`。这个可选的[本机测试](../../host/src/windows/capture_tests.rs)读取主屏，依次建立原画 60、1080p 60、原画 30、原画 15 和原画 60 的采集，验证第二名订阅者加入、帧就绪通知、主动刷新和释放后重建。画面仅在本进程中编码，不落盘或发往网络。通过 `video_pipeline` 核对实际后端、空闲轮询、补帧和耗时。双机对照时需另外核对发送与显示帧率，参见[原画帧率分析](../../issues/2026-12-27-windows-desktop-capture.md)。

Windows 隐藏查看器可在测试进程设置 `MINI_SMOKE_NATIVE=1` 请求单屏原画和极清档，设置 `MINI_SMOKE_60=1` 请求最高 60 fps。两项可分别或同时设置。使用支持新选项的 3840 × 2160 测试源时，检查 `format` 的实际宽高和帧率上限，4K 极清的 `target_mbps` 应为 60。设置 `MINI_SMOKE_AUTO=1` 可验证自动选档，单独设置 `MINI_SMOKE_15=1` 验证独立 15 fps。模拟高规格不可用时，自动画质从 4K 极清 60 Mbps 回落至 1080p 高清 16 Mbps，手动极清在 1080p 保持 30 Mbps。0.33.0 对端只收到原有两个布尔选项，更早的对端仍能以 1080p30 接入。合成关键帧可以验证协商、解码和回退，持续实际帧率需要带帧号的真实动态画面另测。

Linux 安装 iproute2 并支持非特权网络命名空间时，以下命令在独立回环网络模拟传输中丢包。两条轨都要实际收到补包，并对解码前的整帧做逐字节核对。

```sh
g++ -std=c++20 -O2 -I"$RTC_PREFIX/include" build/test-audio.cpp -L"$RTC_PREFIX/lib" \
  -Wl,-rpath,"$RTC_PREFIX/lib" -ldatachannel -pthread -o .cache/test-media
unshare -Urn sh -ec 'ip link set lo up
  tc qdisc add dev lo root netem delay 3ms loss 1%
  .cache/test-media 127.0.0.1 --netem'
```

## Windows 远控服务安装回归

在 Visual Studio x64 开发者 PowerShell 中运行 `./build/test-display.ps1 -SessionOnly`。[控制台测试](../../build/test-session-service.cpp)调用服务实际使用的 `createAgentToken`，在当前进程的令牌副本上设置会话 ID。缺少 `TOKEN_ADJUST_DEFAULT` 时，Windows 返回错误 5，测试失败。普通账户通过句柄权限检查后会因缺少 `SeTcbPrivilege` 返回 1314，测试允许这一结果。若令牌创建成功，测试还会核对会话 ID。

运行 `./build/verify-interactions.ps1 -WindowsOnly` 可检查界面。[页面测试](../../build/test-conversations.cjs)模拟仅授权长期密码并安装成功，切到其他页面再返回「本机」，检查「服务运行中」「更新服务配置」和密码授权勾选状态。两项测试都不安装服务，真实控制台就绪和远控连接仍需[实机验收](../operations.md#windows-无人值守验收)。

运行 `./build/verify.ps1` 时，[Windows 服务测试](../../host/src/access/system/bridge_tests.rs)使用回环连接验证托盘反复接入与退出、审批期间探测、授权有效期、密码注册版本和审批回执。实机验收时请分别勾选和取消后台授权。退出托盘后，已获后台授权的连接应保持，桌面专用连接应结束，重新打开托盘应能断开仍在运行的成员。

## Linux 主窗口和原生会话回归

`sh build/verify-gtk.sh --ui-only` 包含[显示管线回归](../../build/test-linux-display.py)。需要 Xvfb、GTK 3、Python GI、GStreamer GI、基础和 good 插件。测试使用合成像素，检查首帧预滚、红蓝逐帧配对、原始比例、四档锐化、缩放锚点、裁剪、HiDPI、截图与探测网格。下方的双控制端测试另覆盖本地菜单按键隔离、Ctrl 快捷键及协商目标。

### 远控窗口快捷键

在 Windows 运行 `build/test-display.ps1`，在 Linux 运行 `sh build/verify-gtk.sh --ui-only`。[原生窗口测试](../../build/test-viewer.cpp)和 [GTK 按键测试](../../build/test-viewer-keyboard.py)覆盖菜单和全屏下的 Esc、F11 长按、左右 Ctrl、连续组合键、缩放开关、接管前持键及切屏后的点击。双控制端用例还在隔离的 Xvfb 中检查同屏改画质后 Ctrl+F11 和输入菜单的 Alt+F4 均到达被控端。

[GTK 剪贴板测试](../../build/test-clipboard.py)、[Windows 粘贴来源测试](../../client/src/viewer_cli.rs)和 [OLE 虚拟文件测试](../../build/test-clipboard-files.cpp)检查按键重叠、取回失败后再次粘贴、旧回执、控制权交接、按需读取与撤销。Android 在 [InteractionTest](../../android/app/src/test/java/org/miniremote/InteractionTest.kt) 验证相同的按键和来源选择。

准备下方双端环境和 `LAB_CLI`，运行 `LAB_TEXT=1 unshare -Urn sh build/test-dual.sh`。两个 Xvfb 桌面检查独立 GTK 进程改写、1536 与 1539 字节边界、关闭共享后的命令行、取回时本机变化、文件手动和自动下载。支持 FUSE 时运行 `LAB_TEXT=1 LAB_REQUIRE_FUSE=1 unshare -Urnm sh build/test-dual.sh`，另建挂载命名空间，验证读取文件尾、重复粘贴和未保存副本。

### 被控期间控制其他设备

将 `LAB_BIN` 和 `LAB_FRAME` 分别设为本机架构的 mini-host 和一帧 640 × 480 H.264 测试图的绝对路径。运行 `LAB_DEVICES=1 unshare -Urn sh build/test-dual.sh`。[三台设备的测试](../../build/test-device-flow.py)使用独立的身份目录和 Xvfb 桌面，检查 A → B 与 B → C 都能确认首帧和取得控制权，B → A 会被拒绝，关掉 C 后 A 仍保持连接，结束 A → B 后可以换向。

运行 `cargo test --locked -p mini-core control::direction` 检查直连与中继换路、共用地址、旧协议和同时发起连接。运行 `./build/verify-interactions.ps1 -WindowsOnly` 检查界面、命令行及两个方向分别断开。

### 控制权交接与本机优先

准备本机架构的 `LAB_BIN`、`LAB_CLI` 和一帧 640 × 480 的 H.264 `LAB_FRAME`，均填写绝对路径。下列测试只在 Xvfb 投递合成输入。

```sh
cargo test --locked -p mini-host --lib control::tests
xvfb-run -a env MINI_XVFB_TEST=1 cargo test --locked -p mini-host --lib physical::tests::xtest_does_not_reclaim -- --ignored
GDK_BACKEND=x11 LAB_CONTROL=1 LAB_LOCAL_EDIT=1 LAB_CURSOR=1 unshare -Urn sh build/test-dual.sh
```

可选设置 `LAB_OLD_BIN` 为同架构 0.37.3 的 `mini-host` 绝对路径。测试会在第一人操作期间用旧版查看器进程接入，检查只显示 960 × 540 的升级提示、点击未到达桌面、窗口自动关闭，原操作者的控制权版本不变。

两名使用同一 IP 的控制者分别取得画面。验证旁观者能截图但不能直接点击，按住 Shift 时不能抢占，松手 5 秒后左击只接管，主动接管后旧版本按键被拒绝。再检查暂停、本机保护期、恢复后重新申请及操作者断开。登录接续使用 `LAB_TAURI=1 LAB_HANDOFF=1`，验证新桌面只分配一份控制权。布局变化使用 `LAB_TAURI=1 LAB_LAYOUT=1`，该用例的 `LAB_FRAME` 需要换成 **1920 × 1080**。

Windows 使用 `build/test-display.ps1` 验证激活阈值、同位置重绘、按键清理和侧栏。Android 使用 `externalMouseIgnoresPassThroughAndRestartsAfterExit` 和 `releasingAndReclaimingConsumesTheFirstTap` 验证外接鼠标和接管手势。实体设备验收时，分别检查本机键鼠、触控板、切换登录桌面和长时间拖拽。核对本机移动能收回控制，远端注入不能触发本机保护，停止现场操作 3 秒后才能重新申请。

先按[构建说明](../linux-arm64-build.md)安装开发依赖并生成离线手册。运行 `bash build/test-tauri-linux.sh` 在独立网络、Xvfb 和会话总线上加载真实 WebKitGTK，检查旧设置、访问页面和 mrctl。安装 xdotool 后还会点击标题栏的最小化按钮，并通过本机命令恢复窗口。工作目录需允许创建非特权用户和网络命名空间。

有本机架构的 mini-host 和一帧 640 × 480 H.264 测试图时，可以同时测试发起和接受连接。将 `LAB_BIN` 和 `LAB_FRAME` 指向这两个文件的绝对路径。先运行上面的主窗口测试生成调试程序，随后从仓库根目录执行以下命令。

```sh
export LAB_APP="${CARGO_TARGET_DIR:-$PWD/target}/debug/mini-remote"
export LAB_CLI="${CARGO_TARGET_DIR:-$PWD/target}/debug/mrctl"
LAB_TAURI=1 unshare -Urn sh build/test-dual.sh
```

设置 `LAB_TAURI=1 LAB_ROUTED=1` 可在 `100.64.10.20/32` 与 `203.0.113.7/32` 之间建立双向主机路由，验证跨网段密码认证和 WebRTC 首帧。测试使用两个隔离的网络和显示器。测试总线提供模拟登录会话，主程序以托盘模式启动，从临时用户目录读取长期访问策略。查看器收到合成画面后核对分辨率、查询状态并结束连接。真实 DDE 托盘、锁屏和 RK3588 硬件采集需另在目标板验收。

### 验证服务端口和登录前多人控制

先用本机架构的调试版 `mini-host` 设置上面的 `LAB_BIN`。托盘测试通过真实的 Unix 套接字转交连接。加入以下环境变量后，测试改用隔离的模拟登录界面，验证两名独立控制者通过认证、收到首帧、单人退出后另一人继续接收画面、第三人接入，以及停止续期后的代理退出。

```sh
LAB_TAURI=1 LAB_LOGIN_GROUP=1 unshare -Urn sh build/test-dual.sh
```

该测试需要 `xrandr`。在隔离的 Xvfb 上，[登录代理测试](../../build/test-login-group.py)等到服务报告 `host_ready` 后再指定主屏，模拟开机设置显示器的顺序。两名控制者同时在线时取消主屏标志，检查两条 `layout_changed` 记录和旧会话退出，再用同一控制端身份连接原进程，验证首帧和输入就绪。Windows 的 `./build/test-display.ps1` 通过隐藏窗口和模拟控制台检查显示通知、旧调用兼容和现场断开优先级。

**普通桌面恢复**　把 `LAB_FRAME` 换成 1920 × 1080 的单帧 H.264 IDR，若设置了 `LAB_HEVC` 也要换成同尺寸。运行 `LAB_TAURI=1 LAB_LAYOUT=1 unshare -Urn sh build/test-dual.sh`。两名控制者同时查看右侧主屏，左侧从 1920 × 1080 切到 4096 × 2160，再切到 3840 × 2160。第二次提前 340 毫秒中断模拟采集。检查两条原连接均恢复，键鼠等待新首帧，旧画面凭据失效。该用例使用真实 XRandR 和 WebRTC，视频由合成帧提供。

实机上分别验证空闲期间与远控期间的双屏主屏切换、插拔和分辨率变化。布局稳定后重新接入，核对屏幕列表、首帧和鼠标位置。Deepin 还需验证冷启动后停在登录界面，Windows 需覆盖普通桌面和锁屏。整个过程无需重启远控服务。

### 验证登录后保留原连接

使用同一套调试版和合成视频，运行 `LAB_TAURI=1 LAB_HANDOFF=1 unshare -Urn sh build/test-dual.sh`。[模拟登录服务](../../build/test-handoff.py)运行真实的路由、认证、WebRTC、Unix 描述符交接和查看器，使用模拟的 seat0 状态。三名控制者接入后，桌面代理延迟 9 秒启动。一人在等待时关闭窗口，剩下的长期密码和可信设备连接必须沿用原会话标识、新的首帧版本及原查看器进程。撤销密码后，可信设备应能继续接收画面。随后撤销全部后台授权，确认剩余会话退出。

Windows 运行 `./build/test-display.ps1` 检查模拟控制台的登录、账户不匹配、锁定、UAC、控制台变化和原窗口隐藏旧画面的行为。实机测试需同时更新两端和被控服务。在登录界面接入后登录管理账户，检查原窗口恢复、旧坐标失效、心跳连续和新首帧确认。另测登录其他账户、等待时取消、后台撤权与旧版本组合。

另设 `LAB_CLI` 为调试版 mrctl 的绝对路径，运行 `LAB_TEXT=1 LAB_HANDOFF=1 unshare -Urn sh build/test-dual.sh`。两个 Xvfb 桌面验证登录前拒绝访问、接续后双向文字、文件粘贴和取回、按位置拖入和拖出、取消、关闭共享、锁屏和解锁。测试逐字节核对跨越传输窗口的文件，并确认原连接只协商一次。加上 `LAB_RESIDENT=1` 可检查后台代理先接手时的默认设置和用户关闭共享后的行为。

在 Windows 上可用 `python build/test-handoff-windows.py` 验证原生查看器。先编译 Windows 调试版并准备配套的 `datachannel.dll`，将 `LAB_BIN` 和 `LAB_FRAME` 设为 WSL 内调试程序和测试帧的绝对路径。测试使用 WSL 的私网地址、临时配置和 Xvfb，不访问真实桌面。核对切换前后的会话标识一致且第二次首帧的视图版本更高。

`build/test-access.sh` 还验证跨网段来源未保存时使用密码认证、开启限制后拒绝、加入例外后恢复，以及设备会话审批不受影响。Windows 在 Visual Studio 开发者 PowerShell 中运行 `./build/test-display.ps1`，通过本机消息管道和模拟控制台验证消息边界、桌面会话检查、16 名成员上限及按编号断开。上述测试未安装服务。正式部署前还需测试真实管理员授权、冷启动、锁屏、切换用户、退出托盘和卸载。
