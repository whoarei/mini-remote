# Windows 登录后等不到桌面，关闭窗口后重连失败

Windows 控制端和被控机服务均为 0.29.1。被控机已有远程桌面会话，登录操作触发 Windows 将该会话接回本地控制台。本次故障出现在桌面切换阶段，与[此前锁屏点击无响应](2026-12-21-windows-login-input.md)分开跟踪。

## 控制端记录

以下为 2026-12-22 控制端本地时间，来自同一份 `client.jsonl`。

| 时间 | 记录 |
| --- | --- |
| 09:33:57.459 | 收到登录桌面首帧。1440 × 900，H.264，切换前约 30 FPS |
| 09:34:03.186 | 收到 `desktop_pending`，画面代次变为 2。之后没有 `desktop_resumed`、新格式或新首帧 |
| 09:34:04.453 至 09:34:18.477 | 连续 15 次统计收到和丢弃的帧数均为 0，往返耗时仍在 7 至 97 毫秒间变化 |
| 09:34:18.765 | 用户关闭窗口，距切换通知 15.579 秒，早于服务端 40 秒等待上限 |
| 09:34:20、09:35:03、09:36:37 | 两次重连及一次可信连接复测，分别耗时 4.441、4.398、4.381 秒。均有会话编号，报 `connection_lost`，均未记录 `sdp_ok` |

复测前设备的远控和聊天状态查询均有响应。查询成功只能说明监听端有响应，无法证明桌面代理正常。

## 被控机记录

以下使用被控机本地时钟。两个时钟相差约 1.3 秒，按各自事件顺序核对。

| 时间 | 记录 |
| --- | --- |
| 09:28:26 | Windows 会话 1 从网络重新连接。该用户的资源管理器进程已运行多天 |
| 09:33:41 至 09:33:56 | 安装服务并启动 0.29.1。登录桌面接入完成，收到首帧确认 |
| 09:34:01.244 至 09:34:02.220 | Windows 本地会话管理器在会话 2 上开始仲裁，会话 1 从远程桌面断开，随后重新连接到本地控制台 |
| 09:34:01.868 至 09:34:01.869 | 服务记录 `encoder_stop` 和 `desktop_pending`，随后没有 `desktop_resumed` |
| 09:34:17.509 | `session_failed`，类别为 `application` |
| 09:34:23、09:35:06、09:36:40、09:51:27 | 均记录 `service_admission_failed`，未进入新会话的 SDP 交换 |
| 09:58 至 10:00 | 活动物理控制台为会话 1。两个服务均为 Running。连续采样中 `DesktopPid` 为 0，`ReadyPid` 为已退出进程的旧值。进程启动事件显示每秒有约一个新的桌面代理，由控制台服务在会话 1 创建，未见稳定运行的代理 |

## 两段故障的共同检查点

1. [查看器](../client/src/viewer.rs)收到新桌面的显示器列表才会记录 `desktop_resumed`。原连接在收到列表之前停住。期间心跳仍正常，未见解码器丢帧证据。
2. [系统服务](../host/src/access/system.rs)的 `rebind` 需要连接控制台代理，确认原物理控制台会话和管理账户，重新检查授权、显示器和浮条，才会允许工作线程发送新列表。[新连接](../core/src/rtc.rs)交换 SDP 前也要经过服务的 `admit`，包括打开代理和读取布局。
3. [信令层](../core/src/signaling.rs)在基础握手后记录会话编号，后面仍有身份关联、服务准入等步骤。三次失败都发生于基础握手后、完成 SDP 交换前。[控制台管道](../native/session_client.inc)首次连接最多尝试 90 次，间隔 40 毫秒。本地模拟 89 次休眠共约 4.15 秒，与现场时长接近。耗时只能作为排查线索。

## 定位与修复建议

被控机的桌面代理未能就绪，既无法返回新桌面的显示器列表，也无法接受新连接。网络服务仍能处理状态查询和认证。另有一条独立的授权限制：即使代理能正常启动，原连接的 `rebind` 也会拒绝控制台编号改变的情况。本次没有记录 `handoff_refused`，不能认定已经执行到该分支。

[控制台服务](../native/session_service.cpp)在整个服务生命周期内复用同一个 Windows 作业对象。根据[微软对 AssignProcessToJobObject 的说明](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-assignprocesstojobobject)，同一作业中的进程必须处于同一会话。此次跨会话重建代理时复用旧作业，很可能导致分配失败。进程创建后、主线程恢复前的失败会清零 `DesktopPid`，并在约一秒后重试，与现场相符。当前没有该接口的错误码，尚不能排除发布进程号或恢复线程失败。

## 代码修复与回归入口

- [代理启动](../native/session_launch.inc)每次新建作业并随代理释放。运行 `build/test-display.ps1 -SessionOnly`，使用真实的 Windows 作业对象、模拟的进程和控制台，检查 2 → 1 切换、重复启动、单进程限制、失败清理和错误日志。测试不会创建系统服务或向真实桌面输入。
- [系统服务](../host/src/access/system.rs)区分暂时无控制台与已确认换号。运行 `build/verify.ps1`，检查旧连接退出、可信设备重新握手、无重试资格时拒绝接入，以及密码和临时连接不会自动重放凭据。
- [托盘恢复](../client/ui/access.js)在服务恢复就绪后重读访问配置。运行 `build/verify-interactions.ps1 -WindowsOnly`，模拟服务重启、无人操作时恢复登记，以及重启期间保存暂停后禁止自动恢复。
- [启动诊断](../native/agent_diagnostics.inc)写入 Windows 应用程序事件日志。来源为 `MiniRemoteSession`，事件 ID 为 1001。查看事件详细信息中的 `agent_start_failed`，核对 `stage`、`win32` 和 `session`。同一启动线程在一分钟内合并连续相同的失败。日志不记录账户、凭据或输入内容。

实机复测仍需分别覆盖同会话解锁、已有 RDP 会话切回本地控制台，以及不操作托盘直接重启两个服务的场景。确认可信连接重新认证、密码连接提示重新登录、登录后可收到新首帧，且未重放旧输入。

## 恢复验证

10:01:42 在被控机重启 MiniRemoteSession 和 MiniRemoteAccess，未重启 Windows 或注销用户。新代理在会话 1 就绪，两个进程编号字段一致。此时网络服务已监听，但托盘仍报告 `idle / host_failed`，控制端无法选择可信连接。确认访问未暂停且无活动成员后，执行 `mrctl host resume` 让托盘重新登记，恢复到 `standby`，授权配置保持不变。

10:03:38 新的可信连接收到 `first_frame_ack`，随后两个 5 秒窗口约为 29.5 和 29.2 FPS，控制端输入就绪。该结果确认可以恢复新连接，未验证原连接跨会话接续，也未确认具体失败的系统调用。

## 被控机只读核查

在重启服务或注销前，分别在空闲时和连接过程中记录以下结果。

```powershell
Get-Service -Name MiniRemoteSession,MiniRemoteAccess
Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Services\MiniRemoteSession' |
    Select-Object DesktopPid,ReadyPid
Get-Process -Name MiniRemoteSession | Select-Object Id,SessionId
```

- `DesktopPid` 持续为 0 且只有会话 0 的服务进程时，先查[代理启动与退出](../native/session_service.cpp)。`ReadyPid` 可以保留上一次就绪进程的编号。
- 两个编号不同或反复变化时，核查进程是否反复退出，是否完成管道创建。两个编号相同且非零时，继续核对进程是否存活、桌面绑定及会话归属。就绪标记写在实际绑定桌面之前。
- 在被控机 LocalService 的 `AppData\Local\mini-remote\logs\service.jsonl` 中按时间核对 `desktop_pending`、`handoff_refused`、`service_auth_refused`、`service_admission_failed`、`layout_unavailable` 和 `admitted`。当前服务没有记录每次代理启动和绑定失败的具体阶段，日志缺失不能判定为某个特定系统错误。
