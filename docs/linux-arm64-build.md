# mini-remote 构建与发布

**新部署请先看[通用 Linux 构建](linux-x11.md#构建)**。通用 Linux 发布任务以 Ubuntu 22.04 为基线，分别产出 amd64 和 arm64 包。下文的旧交叉工具链继续用于已有的 RK3588 板级 SDK 验证。

[源码导读](development/README.md) · [发布与升级设计](design/15-update.md) · [测试索引](testing/README.md)

Windows 和 Deepin 共用 client/ui 及 client/src 的 Tauri 2 主窗口。Windows x64 用 MSVC 构建，使用 WebView2。Deepin ARM64 用 Linux 交叉工具链构建，运行时依赖 WebKitGTK 4.1、Ayatana AppIndicator、GTK 3 和 Python GI。原生查看器还需要 GStreamer 的 base、good、bad 和 libav 插件，以及用于高分屏显示的 python3-gi-cairo。Docker 在 Debian 12 容器中交叉编译 libdatachannel、DRM/RGA/MPP 采集服务，链接 Rust 静态库后将 Tauri 可执行文件和平台组件一起装进 DEB。目标机无需编译工具。

## 离线手册构建

两端构建机需有 Node.js 22 或 24 和 npm。发布脚本自动安装锁定的构建依赖并生成手册。首次离线编译前先联网执行 `npm ci --prefix build/help --ignore-scripts`。直接运行 Windows Cargo 构建、验证脚本或单独调用 Linux 打包脚本前，先从仓库根目录执行 `node build/help/generate.mjs`。手册输入、测试和版本检查见[构建说明](../build/help/README.md)。

两端在编译时嵌入 HTML，按需写入当前用户的版本缓存目录。便携 ZIP 仍只分发原有程序、库和许可证清单。Deepin 安装路径为 `/usr/share/doc/mini-remote/help.html`。发布前检查 DEB 中的 HTML 与 Windows 构建产出的独立手册逐字节一致。

## GitHub Actions 发布

![发布流水线并行构建 Windows、Linux 和 Android，经版本与产物校验后只在标签或手动触发时发布](diagrams/release.svg)

[CI & Release](https://github.com/whoarei/mini-remote/actions/workflows/release.yml) 在 PR 和主分支推送时测试并构建 Windows x64 安装程序、便携 ZIP、Linux amd64 和 arm64 DEB 与 Android 双 ABI APK。发布前修改 `Cargo.toml`，执行 `python build/version.py --write` 更新桌面配置，同步 `Cargo.lock` 与安装文档并提交。发布正式版有两种方式。

- **标签发布**　推送对应提交和标签，例如 `git tag -a v0.43.0 -m "mini-remote 0.43.0"` 后执行 `git push origin v0.43.0`。
- **手动发布**　在 Actions → CI & Release → Run workflow 选择 master 分支。标签留空时使用工作区版本，也可输入匹配的 `vX.Y.Z`。构建成功后自动补建标签。已有标签须指向同一提交，已发布版本不会被覆盖。

只有发布任务使用内置 `GITHUB_TOKEN` 的仓库内容写权限。三端检查通过后为 APK 单独签名，发布五个客户端包、三个中继包、`mini-remote-help.html`、`ANDROID-CERT-SHA256.txt` 和 `SHA256SUMS`。详见[签名准备](../android/README.md#正式签名)。新版本的文件命名和更新规则见[发布与在线更新设计](updates.md)。

Linux x64 构建机可安装 Rust 1.95.0 和 `aarch64-unknown-linux-gnu` 目标后运行 `bash build/ci-arm64.sh`，需要 Docker、curl 和 unzip。CI 从固定提交下载 MPP 1.1.0 与 librga 1.10.6，按 SHA-256 校验，在容器中交叉编译 MPP 并将用于链接的 librga 副本的 SONAME 设为设备使用的 `librga.so.2`。链接及打包阶段禁用网络。两份板级运行库均由目标系统提供，CI 不读取设备或本地 SDK。交叉编译和动态依赖检查不能替代 RK3588 硬件验收。

## 本机构建发布包
构建 Deepin 包时，Windows 还需 WSL2，默认发行版为 `Ubuntu-24.04`，可用 `-WslDistro` 指定其他发行版。WSL 中安装 Rust、Docker 和交叉工具。首次运行需要在该发行版内访问 Docker 引擎。

```sh
sudo apt-get install build-essential gcc-aarch64-linux-gnu libc6-dev-arm64-cross pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libxdo-dev libsqlite3-dev
rustup target add aarch64-unknown-linux-gnu
# 先在仓库根目录生成离线手册，然后执行
bash build/tauri-arm64.sh
```

在 Linux x64 构建机上执行 `bash build/relay.sh`，可单独生成 Linux x64 和 ARM64 中继包。脚本在构建机上直接链接 ARM64 程序。使用 `--no-install-recommends` 安装交叉工具链时，需显式安装 `libc6-dev-arm64-cross`，它提供 `Scrt1.o` 和 `crti.o`。

[交叉构建脚本](../build/tauri-arm64.sh)通过一次性 Debian 容器解包 arm64 开发库，缓存到 `~/.cache/mini-remote/tauri-bookworm-arm64`。可通过 `TAURI_SYSROOT` 指定缓存目录。构建后 `.cache/tauri-arm64/` 保存 Tauri 程序和链接阶段使用的 ARM64 SQLite 库。DEB 运行时使用系统的 libsqlite3-0。离线构建也要预先缓存 WSL 的 Rust 工具链、crate 和该目录。单独构建 Windows 无需 WSL。

开发环境为 PowerShell 7.4+、稳定版 Rust（实测 1.95）、MSVC 2022 C++ 工具、CMake、Windows SDK、Docker Desktop Linux 引擎、OpenSSH、curl.exe 和 tar。以下命令从 mini-remote 根目录执行。

```powershell
rustup target add aarch64-unknown-linux-gnu
./build/rk3588/build.ps1 -Device root@172.16.0.79 -Target prepare
# 将路径改为上一步输出的已核对 SDK 目录
./build/release.ps1 -Sdk ./build/rk3588/.local/sdk-<快照ID>
./build/verify.ps1
```

- [release.ps1](../build/release.ps1) 默认生成两端发布物。首次需要网络，下载固定版本的官方 libdatachannel 0.25.0 源码与 Windows 动态库并校验 SHA256。Cargo 使用锁文件。后续可用 `-Offline` 复用本机缓存和 `mini-remote-cross:rtc` 镜像。单独构建 Windows 用 `-Target client`，单独构建设备用 `-Target host -Sdk <路径>`。重建前退出 dist 目录下正在使用的客户端。
- Windows 构建自动下载 Tauri 提供的 NSIS 3.13，校验 SHA-256 后从 `.cache/` 运行，无需全局安装。EXE 安装包与 ZIP 使用相同的客户端、DLL 和许可证。CI 在干净账户下运行 `./build/test-installer.ps1`，检查静默安装、文件哈希、占用保护、自启动设置、修复和卸载。测试候选包时加 `-Stage`。
- 退出 Windows 托盘程序后，可用 `./build/test-windows-tray.ps1` 检查隐藏启动、重复启动恢复原窗口、最小化和关闭到托盘。测试候选包时加 `-Stage`。在已解锁且可访问任务栏通知区域的 Windows 桌面上，加 `-Menu` 还可验证双击恢复和右键菜单退出。
- 构建容器通过只读挂载读取源代码和 SDK，最终链接及打包阶段无网络连接。构建 SDK 不随包发布。发行文件在 `dist/`，包含 ARM64 DEB、Windows x64 安装程序、便携 ZIP、独立手册和 SHA256SUMS。Windows 需要保留 DLL 和 EXE 同目录。Windows 中继单独打包。Linux x64 和 ARM64 中继使用 `bash build/relay.sh` 构建，需要安装对应 Rust 目标与 `aarch64-linux-gnu-gcc`，无需图形库。
- 若当前客户端运行中，给 `release.ps1` 传入 `-Stage` 将候选包单独生成到 `.cache/candidate/`。切换版本前在客户端和设备端结束旧会话，成对更新 DEB 和 Windows 程序。
- `./build/verify.ps1` 执行格式检查、共享模块、CLI 与 Windows 应用单元测试，中继服务单元测试和各模块的 Clippy 检查。Linux 模块使用 ARM64 目标。
- 单独开发命令行可执行 `cargo build --locked -p mrctl`。Windows 安装包与 ZIP 在主程序旁放置 `mrctl.exe`。ARM64 交叉构建用 `cargo build --locked --release --target aarch64-unknown-linux-gnu -p mini-host -p mrctl --lib`，由打包脚本链接 `libmrctl.a` 和 `native/cli_main.cpp`，安装到 `/usr/bin/mrctl`。Linux 主程序通过 `client/src/linux/socket.rs` 提供本机接口。
- 在 Visual Studio x64 开发者 PowerShell 执行 `./build/test-display.ps1`，验证 GPU 缩放和锐化、视口裁剪、快捷键、滚轮锚点与输入映射。测试使用本机隐藏窗口，不连接被控电脑。
- 当前已在本机运行 Docker 构建、DEB 安装和跨机验证。基础镜像标签和 APT 包尚未锁定到镜像摘要及快照，不保证不同日期逐字节复现。

## 实机回归

仅在已授权的专用测试网络运行。脚本针对测试机的 linaro X11 会话，使用本机已配置的 SSH 密钥临时启动普通用户会话，经管道传递测试密码。默认检查只接收画面，不在实际桌面注入输入。测试时关闭其他被控监听。

```powershell
python build/smoke.py 172.16.0.79
python build/smoke.py 172.16.0.79 --abrupt
# 逐一验证四档画质及原生并排分辨率。
python build/smoke.py 172.16.0.79 --quality
# 在 72 秒合成画面中唤出 Dock，在比例菜单选择「原始比例」，验证物理像素尺寸。
python build/smoke.py 172.16.0.79 --dock
# 在隔离的 Xvfb 桌面验证托盘启动、重复启动与合成画面远控。
python build/smoke.py 172.16.0.79 --tray
# 36 秒内移动并释放弹出的合成画面窗口，检查移动起止事件及正常结束。
python build/smoke.py 172.16.0.79 --drag
# 模拟视频消费暂停，强制经过丢弃和恢复路径。
$env:MINI_SMOKE_FRAMES='90'
$env:MINI_SMOKE_STALL_MS='1100'
try { python build/smoke.py 172.16.0.79 } finally {
    Remove-Item Env:MINI_SMOKE_STALL_MS,Env:MINI_SMOKE_FRAMES
}
# 隔离键鼠测试仅在调试构建启用。需要测试机上的 xev 和带 libx264 的 FFmpeg。
cargo build --locked -p mini-remote
Copy-Item .cache/libdatachannel-v0.25.0-windows-x64/bin/datachannel.dll target/debug/
python build/smoke.py 172.16.0.79 --virtual
```

虚拟测试只在 Xvfb、640×480 合成帧下发送测试键鼠。若系统未安装 Xvfb，脚本临时下载并解包，退出时回收。常规测试设置环境变量 `MINI_SMOKE_FRAMES=150` 可令每个视图接收 150 帧。详细结果见[验收记录](operations.md)。

## 附录 · 早期 ARM64 原生工具链实验

以下步骤是可选的 ABI 检查及原生工具链预研。正式包走前述交叉编译路径，无需构建大型 ARM64 Tauri 工具链镜像。

### 可执行的编译检查

在项目根目录用 PowerShell 执行。将示例设备地址换成已有 SSH 主机密钥记录、可读取 SDK 的账户。脚本不保存密码。Docker 必须使用可信的本地 Linux 构建器，命名上下文会把所选 SDK 文件传给构建器。

```powershell
# 三个目标可独立运行，各自准备一份 SDK 快照。
cd build/rk3588
./build.ps1 -Device linaro@172.16.0.79 -Target prepare
./build.ps1 -Device linaro@172.16.0.79 -Target probe
./build.ps1 -Device linaro@172.16.0.79 -Target toolchain
```

| 目标 | 产物及边界 |
| --- | --- |
| `prepare` | 只将两组头文件和两份运行库复制到本机 `.local/sdk-*/`，显示库的 SHA256。不调用 Docker |
| `probe` | 通过容器编译并检查 ELF 机器类型和动态依赖，导出 `.local/out/mini-rk-probe`。不在容器中加载硬件驱动 |
| `toolchain` | 构建 `mini-remote-toolchain:bookworm-arm64`，包括 Rust、CMake、Clang、GTK、WebKitGTK、X11 和 DRM 开发依赖，以及链接检查程序。SDK 仅作为编译阶段的只读挂载 |

复用已经准备好的 SDK 时，可在同一目录执行下面的命令，变量使用已核对的快照目录。

```powershell
$sdk = (Get-ChildItem -Directory .local -Filter 'sdk-*' | Sort-Object LastWriteTime -Descending | Select-Object -First 1).FullName
docker buildx build --platform linux/arm64 --build-context "rksdk=$sdk" --target probe --output type=local,dest=.local/out .
```

### 硬件 SDK 与验证

首台设备头文件来自 `/opt/hzhy-vendor/include/{rockchip,rga}`，链接目标为 `/usr/local/ans/lib/librockchip_mpp.so.1` 和 `librga.so.2`。设备上 `/opt/hzhy-vendor/lib` 还有另一套同名库，哈希不同。发布前核对头文件、库和驱动的兼容性，防止在系统中覆盖共享库。快照仅供本地构建，发布前审查第三方库的再分发许可。

已验证两条路径。目标机以普通用户执行 `probe.sh` 可编译并运行。Windows 的 Docker Desktop Buildx 也已构建 ARM64 检查程序，在 RK3588 上核对 SHA256 后以普通用户运行，成功加载 `/usr/local/ans/lib` 的 MPP、RGA 和系统 DRM。MPP 初始化仍提示部分驱动未就绪。检查程序不主动申请编码会话，不能验证真实编码或运行时性能。原生 Rust/Tauri 工具链镜像未用于当前发布。

## 一期只发布独立 DEB

桌面程序和网络进程以普通用户运行。DEB 安装独立的 `mini-capture`，通过 systemd 本机 Unix 套接字按需启动。调用者须具有套接字访问权限，服务另行校验 seat0 活动用户与锁定状态。当前接口传递九个采集参数、动态帧率指令和带长度的 H.264 或 H.265 帧，未协商协议版本。主机程序与采集服务应配套升级。详见[安全设计](security-design.md)。

安装包独立管理桌面程序、应用入口和本机采集服务，不要求安装 AVS Studio 或 Docker。系统库通过包依赖解析，Rockchip 驱动与板级运行库由设备系统提供，安装和卸载均不得替换这些共享组件。升级前停止远控会话并释放编码设备，卸载时仅移除本包管理的组件。

### 其他格式评估

一期不交付压缩包、AppImage 或 Flatpak。下表保留选型依据。

| 形式 | 建议用途 | 前提 |
| --- | --- | --- |
| ARM64 `.deb` | 一期面向已验证设备的主发布包 | 管理桌面入口、运行时依赖、采集服务的安装、更新和卸载。可独立于其他应用安装 |
| ARM64 `.tar.gz` | 内测和已预装采集服务的设备 | 解压后直接启动界面和会话程序。依赖匹配的系统库、采集服务和驱动 |
| ARM64 AppImage | 候选的单文件桌面程序 | 验证 WebKitGTK 打包、FUSE 和图形库兼容性。采集服务及硬件驱动仍由系统提供。当前目标机已有 FUSE 2 和 3 |
| Flatpak | 未来通用 Linux 桌面版本 | 需安装 Flatpak 与匹配的 ARM64 Runtime。优先验证 RemoteDesktop 和 ScreenCast 门户及 PipeWire，或对接已安装的受限本机服务。不能假设 DRI 权限同时提供 MPP、RGA 和 KMS 采集能力 |

当前设备没有安装 Flatpak。DDE 声明提供两种门户接口，但尚未实测 PipeWire 采集、键鼠授权或硬件缓冲区传递。单文件 `.flatpak` 默认不包括依赖，离线交付需另备运行时。参考 [Flatpak 单文件分发](https://docs.flatpak.org/en/latest/single-file-bundles.html)、[沙箱权限](https://docs.flatpak.org/en/latest/sandbox-permissions.html) 和 [远程桌面门户](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html)。
