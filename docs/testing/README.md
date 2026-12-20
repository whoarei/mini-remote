# 测试与验收索引

[文档中心](../README.md) · [设计目录](../design/README.md) · [运行与验收记录](../operations.md)

先按修改范围定位自动化测试，再选择对应的双机或实机验证。下表列出可重复核对的行为，测试脚本的位置不代表本次已经执行。

| 设计 | 测试入口 | 重点核对 |
| --- | --- | --- |
| [发现](../design/04-discovery.md) | [地址与探测单测](../../core/src/signaling/direct.rs) · [直连联调](../../build/test-direct.py) | 旧版探测跳过、取消添加、回执丢失后重试 |
| [身份与授权](../design/06-authentication.md) | [身份测试](../../core/src/identity/tests.rs) · [权限测试](../../build/test-access.py) | 换地址、身份冲突、暂停和撤销 |
| [会话与输入](../design/07-session.md) | [持键测试](../../host/src/input.rs) · [会话测试](../../build/test-session.py) · [文本测试](../../build/test-text.py) | 切屏、丢失首帧、共享按键释放 |
| [视频](../design/08-video.md)与[声音](../design/09-audio.md) | [帧率策略](../../host/src/shared.rs) · [播放缓冲](../../core/src/audio/player.rs) · [声音界面](../../build/test-audio-ui.py) | 慢订阅者、音源切换和授权撤销 |
| [文件](../design/11-transfer.md)与[存储](../design/12-storage.md) | [文件流测试](../../core/src/chat/tests/stream.rs) · [存储测试](../../core/src/storage/tests.rs) | 窗口推进、异常中止、历史迁移与恢复 |
| 双平台主窗口 | [页面交互](../../build/test-conversations.cjs) · [Linux WebKitGTK](../../build/test-tauri-linux.sh) · [原生会话](../../build/test-tauri-viewer.py) | 访问配置、锁屏、长期密码、首帧和退出 |
| [系统服务](../design/14-platform.md) | [Windows 控制台](../../build/test-session-service.cpp) · [Deepin 登录](../../build/test-login.py) | 密码及设备独立授权、配置更新、用户切换、旧代理退出 |
| [更新](../design/15-update.md) | [Windows](../../build/test-windows-update.ps1) · [Deepin](../../build/test-update.py) | 错误包、文件冲突、安装失败 |

[持续集成工作流](../../.github/workflows/release.yml)列出了构建前后的检查顺序与依赖。[运行与验收](../operations.md)另列实际测试环境、操作步骤和已知限制。记录实测结果时注明两端构建、角色、桌面状态及观测日志，便于区分协议不兼容和平台问题。

## Linux 主窗口和原生会话回归

先按[构建说明](../linux-arm64-build.md)安装开发依赖并生成离线手册。运行 `bash build/test-tauri-linux.sh` 在独立网络、Xvfb 和会话总线上加载真实 WebKitGTK，检查旧设置、访问页面和 mrctl。安装 xdotool 后还会点击标题栏的最小化按钮，并通过本机命令恢复窗口。工作目录需允许创建非特权用户和网络命名空间。

有本机架构的 mini-host 和一帧 640 × 480 H.264 测试图时，可以同时测试发起和接受连接。将 `LAB_BIN` 和 `LAB_FRAME` 指向这两个文件的绝对路径。先运行上面的主窗口测试生成调试程序，随后从仓库根目录执行以下命令。

```sh
export LAB_APP="${CARGO_TARGET_DIR:-$PWD/target}/debug/mini-remote"
export LAB_CLI="${CARGO_TARGET_DIR:-$PWD/target}/debug/mrctl"
LAB_TAURI=1 unshare -Urn sh build/test-dual.sh
```

测试使用两个隔离的网络和显示器。测试总线提供模拟登录会话，主程序以托盘模式启动，从临时用户目录读取长期访问策略。查看器收到合成画面后核对分辨率、查询状态并结束连接。真实 DDE 托盘、锁屏和 RK3588 硬件采集需另在目标板验收。
