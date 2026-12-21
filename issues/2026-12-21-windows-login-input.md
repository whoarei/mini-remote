# Windows 登录前能移动鼠标，点击和按键无响应

## 现场记录

2026-12-21 18:43 至 18:48（控制端本地时间），Windows 控制端 0.29.0 已连接到尚未登录的 Windows 被控机。控制端日志依次记录了 `rtc_connected`、`first_frame` 和持续的 `render_stats`。锁屏画面为 1440 × 900，约 30 FPS。未取得被控机服务版本和本地日志。

- 控制端报告 `input_ready=true`，点击锁屏空白处和键盘操作均未显示系统登录框。
- 将鼠标移到被控端浮条后，浮条展开，移开后收起。悬停展开后点击收起箭头，约 370 毫秒后浮条仍展开。正常情况下点击会收起浮条，并延迟至少一秒才允许悬停再次展开。
- 命令返回的 `accepted` 只确认控制端受理操作。仅凭这些现象无法确定 Windows 的输入接口返回值。

## 代码与修复

[Windows 输入后端](../native/windows_host.cpp)用 `SetCursorPos` 移动指针，用 `SendInput` 发送按钮、滚轮和键盘事件。[桌面代理](../native/console_agent.inc)绑定输入桌面时原先没有请求 `DESKTOP_JOURNALPLAYBACK`。[微软工程师记录的 Winlogon 案例](https://www.sysadmins.lv/retired-msft-blogs/alejacma/sendinput-doesnt-work-but-it-doesnt-return-an-error.aspx)说明，缺少该权限时，即使接口返回成功，输入也可能没有效果。参见[桌面对象访问权限](https://learn.microsoft.com/zh-cn/windows/win32/winstation/desktop-security-and-access-rights)。

代理的控制线程绑定当前输入桌面时补充这一项权限。浮条线程沿用原访问范围，周期检查只请求读取权限。如果桌面拒绝授权，代理停止建立会话。现有的控制台、锁定状态和桌面切换检查仍然生效。

## 验证

[模拟桌面测试](../build/test-session-service.cpp)在旧代码上因缺少该权限而失败。修复后通过 `build/test-display.ps1`，覆盖登录前、已登录后锁屏、权限不足、浮条与只读检查、非锁屏 UAC 桌面拒绝以及切换后不重放输入。

实机复测需保留其他登录方式，按[升级说明](../docs/usage.md#登录前远控)在被控机安装修复版并重装服务。分别在重启未登录和登录后锁屏时检查浮条收起、点击调出登录框和键盘导航。由使用者自行完成系统验证，再确认桌面接续和输入正常。
