# mrctl 命令行指南 · 0.12.0

[返回首页](../README.md) · [使用指南](usage.md) · [权限说明](security-design.md)

`mrctl` 管理**运行命令的这台电脑**上的 mini-remote。两台电脑均可作为远控端或被控端。远控端用 `client`，被控端用 `host`。CLI 和图形界面共享同一个会话，命令返回后主程序继续运行。

## 准备

1. 先在当前桌面启动 mini-remote，驻留托盘即可。只有帮助和版本查询能独立运行。
2. 每次启动时「命令行管理」默认开启。当前用户下的程序可直接发起连接、创建邀请、查看或拒绝请求、断开会话。CLI 不输出配对码，不能批准控制、添加信任或修改长期访问策略。
3. 在「设置」中关闭「命令行管理」后，本次运行期间仍可查询状态和发现设备，已有连接会保留。关闭窗口驻留托盘会保留开关状态，完全退出并重新启动后恢复开启。

**Windows** 安装版和便携版都附带 `mrctl.exe`，安装程序不改 PATH。在安装目录下运行 `.\mrctl.exe`，或在 PowerShell 中设置当前终端别名后使用下面的通用命令。

```powershell
Set-Alias mrctl "$env:LOCALAPPDATA\Programs\mini-remote\mrctl.exe"
mrctl version --json
mrctl status --json
```

**Deepin** 的 DEB 安装到 `/usr/bin/mrctl`。使用图形会话的登录用户运行，保留其 `XDG_RUNTIME_DIR`，无需 sudo。

## 两台电脑完成一次协助

**被控电脑**先列出可用地址，选择与对方同网段的 IPv4。只有一个地址时可省略 `--ip`。

```sh
mrctl host interfaces --json
mrctl host invite --ip 192.168.1.100 --json
mrctl host invite status --json
```

等待 `active` 为 true，在被控端窗口查看并向信任的人提供完整 8 位配对码。一次性码有效期 120 秒。若已有连接，再执行一次 `host invite` 可邀请更多人加入，沿用当前地址。

**远控电脑**执行 `mrctl devices --json` 查看附近设备。设备在线仅表示程序正在运行。用完整 IPv4 和配对码连接，配对码从标准输入读取，保留前导零，去掉显示用的连字符。

PowerShell 7 示例：

```powershell
Read-Host '8 位配对码' -MaskInput | mrctl client connect 192.168.1.100 --code-stdin --json
mrctl client status --json
```

Deepin Bash 示例：

```bash
read -rs -p '8 位配对码 ' code
printf '%s\n' "$code" | mrctl client connect 192.168.1.100 --code-stdin --json
unset code
mrctl client status --json
```

**回到被控电脑**，按本机策略核对请求并在窗口中确认。Windows 每次都要确认，Deepin 依现有访问策略处理。需要确认时，45 秒内未同意会拒绝。确认后，远控电脑的 `client status` 应显示 `connected`。这表示已建连，画面和输入仍需等待首帧与选屏确认。

结束时，远控电脑执行 `mrctl client disconnect`。被控电脑也可以执行 `mrctl host sessions --json`，再用返回的完整编号断开指定会话，例如 `mrctl host disconnect s8a13c401-1`。不要缓存上次运行的编号。

## 命令表

所有命令支持 `--json`。用 `mrctl --help` 查看用法。

| 命令 | 用途 |
| --- | --- |
| `version` | 本机 CLI 的版本 |
| `status` | 主程序版本、平台、本机名、管理开关与两种角色的状态 |
| `devices` | 刷新局域网设备。Windows 也可返回已保存的离线设备，注意 `offline` 字段 |
| `client connect IP --code-stdin` | 从管道读取一行 8 位数字 |
| `client connect IP --password-stdin` | 对方为已启用长期密码的 Deepin 时可用。读取一行 UTF-8 密码，保留首尾空格 |
| `client connect IP --trusted` | 仅 Windows 控制端。要求该地址能唯一匹配在线、已绑定且开启可信访问的设备，连接时仍验证密钥 |
| `client status` | 当前远控状态、对端地址、上一次错误 |
| `client disconnect` | 取消正在建立的连接或结束远控 |
| `host interfaces` | 可用于邀请的本机 IPv4 列表 |
| `host status` | 被控状态、当前地址、邀请、请求和成员 |
| `host invite [--ip IP]` | 创建首次或追加邀请。Deepin 已暂停远控时，先在托盘恢复 |
| `host invite status` | 查看 `active` 和 `expires_in`，单位为秒 |
| `host invite cancel` | 撤销尚未使用的邀请，保留已有成员。已进入审批时改用 `host reject` |
| `host requests` | 当前待确认的请求编号与来源 IP |
| `host review ID` | 展示本机审批窗口，仍需人工核对 |
| `host reject ID` | 拒绝对应请求 |
| `host sessions` | 列出正在连接或已连接的成员，含编号、IP、认证方式、状态和已连接秒数 |
| `host disconnect ID` | 按会话编号断开一人，支持同 IP 多人 |
| `host disconnect --all` | 结束本次被控及附带的邀请，断开所有成员。没有成员时用 `host invite cancel` |

Deepin 断开可信成员时会沿用界面的暂停规则，恢复免码访问请进入「远程访问设置」。已配置的常驻监听在临时邀请结束或远控会话退出后按原策略恢复。断开所有成员不会永久关闭长期访问。

## 供脚本和 AI 使用

`--json` 将成功结果或错误对象作为一行 JSON 写入标准输出。默认成功输出为缩进 JSON，错误说明写入标准错误。不要把密码或配对码作为命令参数，也不要把它们写入脚本、日志或会话记录。

| 退出码 | 含义 |
| --- | --- |
| 0 | 查询成功或操作已受理 |
| 1 | 主程序拒绝或执行失败，如 `disabled`、`busy`、`not_found`、`unsupported`、`failed` |
| 2 | 参数或输入凭据格式不正确，`invalid_args` |
| 3 | 本机通信失败或超时，`ipc`。检查主程序、当前用户和版本 |

写操作返回 `{"accepted":true}` 后，按需每隔 0.5 至 1 秒查询状态，设置总超时。不要依据退出码 0 直接判定已配对，也不要超时后反复提交凭据。

- 远控端关注 `client.state` 的 `connecting`、`connected`、`reconnecting`、`stopping`、`idle`。退回空闲时检查 `last_error` 及主窗口提示。
- 被控端关注 `host.state`、`host.invitation.active`、`host.requests`、`host.peers`。多人共享时可能同时有连接和追加邀请。成员由编号区分，IP 和设备名不代表已验证的身份。
- 收到 `{"error":"disabled","message":"请在设置中开启命令行管理"}` 时，请本机用户决定是否开放。收到 `not_found` 时先重新查询，不要改用断开全部。
- 0.12.0 提供会话管理。截图、远程键鼠命令、事件订阅和长期访问策略编辑留待后续版本。
