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
| [系统服务](../design/14-platform.md) | [Windows 控制台](../../build/test-session-service.cpp) · [Deepin 登录](../../build/test-login.py) | 密码及设备独立授权、配置更新、用户切换、旧代理退出 |
| [更新](../design/15-update.md) | [Windows](../../build/test-windows-update.ps1) · [Deepin](../../build/test-update.py) | 错误包、文件冲突、安装失败 |

[持续集成工作流](../../.github/workflows/release.yml)列出了构建前后的检查顺序与依赖。[运行与验收](../operations.md)另列实际测试环境、操作步骤和已知限制。记录实测结果时注明两端构建、角色、桌面状态及观测日志，便于区分协议不兼容和平台问题。
