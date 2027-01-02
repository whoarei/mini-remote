# mrctl 命令行指南 · 0.45.0

[返回首页](../README.md) · [使用指南](usage.md) · [权限说明](security-design.md)

`mrctl` 管理**运行命令的这台电脑**上的 mini-remote。两台电脑均可作为远控端或被控端。远控端用 `client`，被控端用 `host`。CLI 和图形界面共享会话列表，命令返回后主程序继续运行。

中继连接从界面发起，命令行可管理已连接的会话。中继会话的 JSON 行带有 `relay: true`，IP 字段表示中继设备。多个会话可共用这个地址，请用 `-s` 指定会话编号。状态输出不包含注册码或连接码。

## 准备

1. 先在当前桌面启动 mini-remote，驻留托盘即可。帮助、版本查询和 Skill 查看与导出可以独立运行。
2. 每次启动时「命令行管理」默认开启。当前用户下的程序可发起连接、拒绝请求、断开会话，也能在已授权的远控会话中截图和操作键鼠。两端还可暂停、恢复已有访问策略，暂停或撤销已绑定设备。CLI 不能批准控制、添加信任或设置长期密码。
3. 在「设置」中关闭「命令行管理」后，本次运行期间仍可查询状态和发现设备，已有连接会保留。关闭窗口驻留托盘会保留开关状态，完全退出并重新启动后恢复开启。

**Windows** 安装版和便携版都附带 `mrctl.exe`，安装程序不改 PATH。在安装目录下运行 `.\mrctl.exe`，或在 PowerShell 中设置当前终端别名后使用下面的通用命令。

```powershell
Set-Alias mrctl "$env:LOCALAPPDATA\Programs\mini-remote\mrctl.exe"
mrctl version --json
mrctl status --json
```

**Deepin** 的 DEB 安装到 `/usr/bin/mrctl`。使用图形会话的登录用户运行，保留其 `XDG_RUNTIME_DIR`，无需 sudo。

## 两台电脑完成一次协助

**跨网段连接**　使用长期密码时，可直接向任意可达的 IPv4 地址发起认证，包括 VPN 和公网地址。若被控端限制了来源，需要在被控端添加允许的地址并更新服务。仅凭 IP 请求本次控制仍需双方确认添加。命令行不能代替本地审批。

**被控电脑**在「本机」页配置长期密码或已有可信设备权限。用下面的命令查看可用地址和访问状态。

```sh
mrctl host interfaces --json
mrctl host access status --json
```


**远控电脑**执行 `mrctl devices --json` 查看本轮扫描结果。命令合并同网段公告和已保存地址的直接查询结果，不沿用图形界面的上一轮缓存。只在直连列表保存过的地址若无响应，可能不出现在结果中。

指定 IP 执行 `mrctl client connect IP --trusted` 时，程序会先查询该地址的远控服务。仅当地址属于本地网络或已保存的直连范围、服务支持可信登录且本机有匹配的有效绑定时，才省去整轮设备发现。查询失败或条件不满足时按原流程查找。地址和公告仅用于选择目标，连接仍需核对已保存的设备身份并完成认证。

| 字段 | 如何判断 |
| --- | --- |
| `ip`、`ips` | `ip` 为默认地址，其余状态字段对应此地址。同一主机公钥有多个地址时，`ips` 列出本轮发现的所有地址，默认地址排在第一位。可用 `mrctl client connect <IPv4> --trusted` 指定已绑定设备的任一支持免码的在线地址 |
| `chat_reachable` | TCP 47322 的公开状态查询是否收到有效响应，关联设备会话与仅凭 IP 发起的请求 |
| `control_reachable` | TCP 47321 的公开状态查询是否收到有效响应，关联被控入口 |
| `saved` | 本机保存了出站免码绑定。只添加直连 IP 不会建立绑定 |
| `trusted`、`trust_paused` | 前者结合本机绑定、可信能力或状态查询标志及暂停记录计算。后者表示上次免码登录确认的暂停状态。被控端恢复权限后可再次尝试验证 |
| `offline` | Windows 可返回本轮没有匹配到主机公钥的旧绑定及上次地址。Deepin 只列出本轮发现的设备 |

两个可达性字段中，`true` 表示服务回答过公开查询，`false` 表示已查询但未获得有效回答。字段缺失表示没有检测结果，例如旧版公告、未开启的被控服务或本轮预算已用完。判断免码连接时还要排除离线记录，最终授权以本次认证为准。

输入对方的 IPv4 地址，用标准输入传入一行长期密码。

在 PowerShell 7 中运行以下命令。

```powershell
Read-Host '长期密码' -MaskInput | mrctl client connect 192.168.1.100 --password-stdin --json
mrctl client status --json
```

在 Deepin Bash 中运行以下命令。

```bash
read -rs -p '长期密码 ' password
printf '%s\n' "$password" | mrctl client connect 192.168.1.100 --password-stdin --json
unset password
mrctl client status --json
```

**验证通过后直接连接。** 长期密码、可信登录及重连无需本机再次确认。仅填 IP 发起的控制请求和新增信任由图形界面发起，被控端须在 45 秒内明确同意。连接成功后，远控电脑的 `client status` 应显示 `connected`。这表示已建连，画面和输入仍需等待首帧与选屏确认。

结束时，远控电脑执行 `mrctl client disconnect`。被控电脑也可以执行 `mrctl host sessions --json`，再用返回的完整编号断开指定会话，例如 `mrctl host disconnect s8a13c401-1`。不要缓存上次运行的编号。

## 同时远控多台电脑

Windows 和 Deepin 均可在保持现有远控连接的同时对另一台电脑执行 `client connect`。每条连接独立认证，拥有自己的窗口、选屏、输入状态和会话编号。主窗口底栏可选择需要管理的连接。界面选择和窗口焦点不会改变 CLI 的操作目标。

同一目标已有远控会话时，重复执行 `client connect` 返回 `busy`，包括正在连接、重连和断开的阶段。用 `mrctl client sessions` 查找原会话并通过 `-s` 选中它。需要重新登录时，请等原会话从列表中消失后再连接。

```powershell
mrctl client sessions
mrctl -s c1 client stats --json
mrctl -s c1 screenshot -o first.png
mrctl --session c2 screenshot -o second.png
mrctl -s 172.16.0.79 client display list
mrctl -s c2 client disconnect
```

脚本可读取 `client connect --json` 返回的 `session`，例如 `{"accepted":true,"session":"c1"}`。查询 `mrctl client sessions --json` 可获取所有活动连接的 `id`、`ip` 和 `state`，包括正在连接、重连和断开的会话。编号在本次主程序运行期间不复用。应用重启后请重新查询。Windows 控制端的可信设备自动重连时保留编号，先前的截图编号会失效。

| 情况 | 单会话命令的行为 |
| --- | --- |
| 没有连接 | `client status` 显示 `idle`，截图和输入返回 `not_ready` |
| 只有一条连接 | 省略 `-s` 时自动选择唯一会话 |
| 多条连接 | 省略 `-s` 时返回 `ambiguous_session`，不执行操作 |
| 同一 IPv4 有多条连接 | IP 选择同样返回 `ambiguous_session`，请改用完整会话编号 |
| 指定的会话已结束或地址不存在 | 返回 `not_found`，不会自动改选其他电脑 |

`-s` 和 `--session` 适用于远控状态、统计、显示器、截图、输入、等待、单会话订阅和断开。建议脚本始终使用会话编号。一次命令的后续步骤会沿用最初选中的会话，包括操作后的等待变化与截图。截图的 `frame` 只能用于原会话的原视图。

`mrctl status --json` 始终可以查询整体状态，`clients` 包含所有远控会话。多条连接时 `client.state` 为 `multiple`。`mrctl client watch --json` 观察所有远控会话，`mrctl -s c1 client watch --json` 仅跟踪选中的会话，断开后输出 `client.disconnected` 并结束。`client disconnect --all` 明确结束全部远控连接，不能与 `-s` 混用。管理本机被控成员请使用 `host sessions` 返回的编号。

## 命令表

所有命令支持 `--json`。用 `mrctl --help` 查看用法。

| 命令 | 用途 |
| --- | --- |
| `version` | 本机 CLI 的版本 |
| `status` | 主程序版本、平台、本机名、管理开关与两种角色的状态 |
| `devices` | 刷新局域网设备。`saved` 指本机保存的绑定，`trust_paused` 为上次确认的暂停状态，`trusted` 按本机绑定显示，不代表已通过本次验证。Windows 还可返回 `offline` 离线记录 |
| `client connect IP --password-stdin` | 对方已启用长期密码时可用。读取一行 UTF-8 密码，保留首尾空格 |
| `client connect IP --trusted` | 按地址唯一匹配已绑定的在线设备。核实被控端已移除授权后清理本机对应绑定，暂停时保留绑定 |
| `client sessions` | 列出远控会话，默认以表格显示，支持 `--json` |
| `client status` | 指定会话的状态和对端地址，空闲时可查询最后一次错误 |
| `client disconnect` | 取消指定会话的连接或重连，或结束该远控 |
| `client disconnect --all` | 结束全部远控会话 |
| `host interfaces` | 可用于连接的本机 IPv4 列表 |
| `host status` | 被控状态、当前地址、请求和成员 |
| `host requests` | 待处理的远控或绑定审批编号与来源 IP。直连添加弹窗不进入此列表，不能用 `host review` 或 `host reject` 处理 |
| `host review ID` | 展示本机审批窗口，仍需人工核对 |
| `host reject ID` | 拒绝对应请求 |
| `host sessions` | 列出正在连接或已连接的成员，含编号、IP、认证方式、状态和已连接秒数 |
| `host disconnect ID` | 按会话编号断开一人，支持同 IP 多人 |
| `host disconnect --all` | 结束本次被控，断开所有成员 |

本机被控时可以用 `client connect` 控制其他设备。不能反向控制正在控制本机的设备。直连地址已知冲突时返回 `busy`。连接受理后还会核对设备身份，请用 `client status` 确认结果。`client disconnect --all` 仅关闭本机发起的会话，`host disconnect --all` 仅断开控制本机的人。

被控端断开可信成员时会沿用界面的暂停规则，恢复免码访问请进入「远程访问设置」。普通远控保留已配置的常驻监听。断开所有成员不会永久关闭长期访问。

## 在已连接的会话中操作桌面

先用 `mrctl client stats --json` 检查状态。`view_ready` 表示画面和选屏就绪，`input_ready` 还要求本连接持有控制权。旁观期间仍可选屏和截图。已取得控制权的命令行操作立即执行，不受鼠标移入延时影响。

`input_control` 表示对端是否支持交接。`control.mode` 为 `owner` 时可以操作，`free` 和 `idle` 时可申请，`busy` 时可显式接管，`held` 需等待松开键鼠，`local` 或 `paused` 时请等待现场用户。`control.owner` 是被控端的连接编号。交接命令返回 `requested: true` 只表示已发出请求，请重新查询状态确认结果。

Windows 和 Deepin 的 `quality` 返回实际档位，`automatic_quality` 表示本机是否选择了自动画质。`target_fps` 和 `target_mbps` 是协商目标，`fps` 和 `kbps` 是接收端测量值。目标为 60 fps 时，如果实际帧率明显较低，可对照被控端日志里的 `video_stats` 和 Windows 的 `video_pipeline` 或 Deepin 的 `capture_stats`、`video_queue`。

Deepin 在旧端未提供目标时将 `target_fps` 和 `target_mbps` 返回为 `null`。`convert_ms` 是上一统计窗口已提交画面的平均裁剪、缩放与色彩转换时间，单位为毫秒，没有新画面时为 `null`。`skipped_output` 是本次视频格式生效后，解码完成但被更新画面替代的累计帧数。截图与变化检测基于原始解码帧，不受本地缩放、平移和锐化影响。

以下 PowerShell 7 示例先获取截图，再将该截图上的坐标传回 CLI。请先查看生成的图片，并按实际目标修改示例坐标。输出文件必须是新文件。

```powershell
mrctl client display list --json
mrctl client stats --json
$shot = mrctl client screenshot --width 960 -o before.png --json | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw $shot.message }
mrctl client click 420 280 --frame $shot.frame --after 500 -o after.png --json
```

鼠标、键盘、截图、选屏和等待命令都可省略 `client` 前缀。

| 命令 | 用途 |
| --- | --- |
| `client display list` | 列出远端显示器、是否支持双屏、当前视图 `view` 和接收输入的屏幕 `selected` |
| `client display select ID` | 切换视图。仅在支持双屏时可用 0 表示并排。等待 `stats` 返回目标视图且 `view_ready` 为 true |
| `client control claim` | 无人持有或当前操作者空闲满 5 秒时申请控制，不移动或点击鼠标 |
| `client control take` | 主动接管。有人按住键鼠、本机优先或暂停时不可用 |
| `client control release` | 释放当前连接的控制权，继续观看画面 |
| `screenshot -o screen.png` | 保存解码画面，不含本机桌面、工具栏和本地叠加的光标 |
| `screenshot --region 40,20,320,240 --width 160 -o crop.png` | 先按左上角 X、Y、宽、高裁剪，再等比缩小到 160×120，不放大 |
| `click X Y`、`double-click X Y`、`right-click X Y` | 单击、双击、右击 |
| `move X Y`、`drag X1 Y1 X2 Y2` | 移动与左键拖动 |
| `scroll -3 [X Y]` | 负数向下、正数向上，最多 24 步。省略位置时使用画面中心 |
| `key ctrl+shift+s` | 组合键按顺序按下，反序释放。支持字母、数字、常见标点、方向键、功能键和修饰键 |
| `type "Hello 123"` | 短 ASCII 文本沿用美式键盘扫描码。输入法、布局和大写锁定可能影响结果 |
| `type "你好，世界"`、`type --stdin` | 支持 Unicode。标准输入为 UTF-8，去掉末尾一个换行，单次上限 1536 字节 |
| `clipboard push`、`clipboard pull` | 将本机纯文本复制到被控端，或将被控端纯文本复制到本机。命令不打印正文 |
| `wait change --timeout 5000 -o changed.png` | 对比画面采样，变化后可选保存截图。默认超时 5 秒，最大 60 秒 |
| `wait stable --stable-ms 600 --timeout 5000` | 等待画面采样持续不变，默认 600 毫秒，最短 120 毫秒 |

**坐标与截图。** 坐标从左上角的 (0,0) 起算。不带 `--frame` 时使用解码画面原始像素，与本机窗口的缩放比例无关。传入截图返回的 `frame` 后，使用这张图的像素坐标，裁剪偏移和缩放会自动换算。切屏、重连、画面格式切换或控制权版本变化后，旧编号会返回 `stale_frame`。编号校验视图、控制权版本和坐标范围，不保证界面内容没变化。双屏并排时，只允许操作 `selected` 所在的半屏。要操作另一侧，请先单独选中该屏并重新截图。

**操作后核对。** 输入命令可附加 `--after 毫秒 -o 文件`，也可用 `--wait-change --timeout 毫秒 -o 文件`。两种等待方式互斥。变化检测使用 64×36 网格。等待首次变化时，采样间隔从 20 毫秒逐步增加到 120 毫秒。等待稳定仍间隔约 120 毫秒。小区域变化可能漏检，动画也可能提前触发。超时或保存失败时，若 `accepted` 为 true，输入已发出。长文本返回 `partial` 表示部分按键已发出。先核对画面再决定是否重试。

### 文字输入与剪贴板

新文本传输需要两端均为 0.14.0 或更高版本。`client stats --json` 的 `text_supported` 表示对端支持文本协议，不代表已经共享剪贴板。短 ASCII 输入（最多 256 个可打印字符）仍使用原有按键通道，旧版被控端也可接收。

Windows 被控使用系统 Unicode 键盘事件。Linux 被控使用剪贴板和 Ctrl+V，需要勾选「共享剪贴板」。**粘贴会覆盖被控端的剪贴板，不自动恢复。** 目标程序必须支持对应输入方式。终端等程序可能使用不同的粘贴快捷键，需先确认焦点和实际效果。命令行剪贴板操作只传文字。

「共享剪贴板」默认开启，重启后保留选择。CLI 只能查询该设置。执行 `clipboard push` 或 `clipboard pull` 需要命令行管理权限、当前会话的控制权和双方的共享许可。控制端已知任一端关闭时直接返回 `disabled`，不会提交剪贴板文字。旧版若不提供共享状态，由被控端在收到请求时核验。

桌面窗口根据最近的剪切、复制和本机剪贴板变化决定粘贴来源。脚本可以直接指定操作。`clipboard push` 只把本机文字写入远端剪贴板，`clipboard pull` 只取回远端已有文字。`key ctrl+v` 只发送组合键，让远端应用使用远端当前内容。

两条 `clipboard` 命令都只处理非空纯文本，每次最多 1536 个 UTF-8 字节，支持换行和制表符。取回期间本机剪贴板有变化时会保留新内容，命令返回 `clipboard_changed`。请核对目标会话和发送内容，切勿将口令写在命令行或批处理文件中。

```powershell
# PowerShell 7，先确认输入焦点
"你好，世界" | mrctl -s c1 type --stdin --wait-stable --json
mrctl -s c1 clipboard push --json
mrctl -s c1 clipboard pull --json
```

## 批处理与操作记录

将下列内容保存为 UTF-8 文件 `steps.json`。每一步是一个字符串参数数组，不经过命令解释器。示例仅适用于已确认布局的测试窗口。坐标需根据实际画面调整。

```json
[
  ["wait", "stable", "--stable-ms", "600"],
  ["screenshot", "--width", "960", "-o", "before.png"],
  ["click", "420", "280", "--frame", "@last"],
  ["type", "你好", "--wait-stable", "-o", "after.png"]
]
```

```sh
mrctl -s c1 run steps.json --record activity.jsonl --json
```

- `run -` 可从管道读取 JSON。一个批次支持 1 至 64 步，文件不超过 64 KiB。每步使用表中的桌面操作短命令，不加 `client`。不支持嵌套批次、单步读取标准输入、临时改选会话、切换屏幕或改变访问策略。
- 开始前检查命令格式和截图路径。执行时绑定同一个会话和视图，`--frame @last` 使用此前最近一次成功截图的编号。遇到错误立即停止，`failed_step` 从 1 起算，`completed` 表示已完成的步数。已执行的操作不会自动撤销。不要盲目重跑。
- 可单独使用 `--wait-stable`，也可以同时指定 `--wait-change --wait-stable`，依次等待变化和稳定，共用 `--timeout` 总时限。固定延时 `--after` 不能与这些选项混用。采样稳定不能保证应用已完成业务处理。
- 单条桌面操作或批处理可加 `--record 文件`。默认不记录，启用后向本机文件追加 JSON Lines，包含时间戳、步骤号、操作类型、会话、耗时、结果和错误码，不记录输入正文、组合键、截图内容、文件路径或剪贴板正文。记录文件也要妥善保管。

### AI Skill

`mrctl skill` 显示内置指南。`mrctl skill export DIR` 会在指定目录中新建 `mini-remote` 文件夹，包含 `SKILL.md` 和界面元数据，已有同名目录不会覆盖。例如在 PowerShell 中执行 `mrctl skill export "$HOME\.codex\skills"`。也可直接使用仓库中的 [Skill](../skills/mini-remote/SKILL.md)。导出不会授予新的访问权限。

## 访问管理和诊断

| 命令 | 行为 |
| --- | --- |
| `host access status`、`host password status` | 查询访问类型和密码是否启用，不返回凭据。兼容字段 `confirm` 固定为 `false` |
| `host pause`、`host resume` | 暂停被控、结束当前被控连接，或恢复已有策略。两端都保存暂停状态，重启后仍有效 |
| `host stop` | 结束当前被控。还会暂时阻止常驻监听自动重启，可执行 `host resume` 恢复 |
| `host access settings` | 显示「本机」页的远程访问设置。查看时保留监听和已有会话，修改权限需人工操作 |
| `host trust list` | 列出被控端保存的可信设备名称、脱敏编号及暂停状态 |
| `host trust suspend ID`、`host trust revoke ID` | 暂停或撤销指定设备的免码访问，需无活动会话。撤销后需重新绑定，原有长期密码仍有效 |
| `host displays`、`host audio devices`、`host capabilities` | 查看本机显示器、音频设备、平台支持的编码格式和共享状态，不启动采集 |
| `doctor [client或host]` | 查询版本、管理开关、地址、角色状态和诊断。两端都返回 `diagnostics`，Deepin 还检查 X11、助手程序和登录会话 |
| `client stats` | 当前视图、解码尺寸、格式、帧率、往返时延、码率、画面年龄和输入状态 |
| `host stats` | 按连接列出发送帧率、码率、编码和心跳年龄。每 5 秒采样一次，首个样本前为 null |
| `watch`、`client watch`、`host watch` | 先输出状态快照，再逐行输出 JSON 变化事件。按 Ctrl+C 结束 |

从 0.14.0 起，`watch` 通过本机 IPC 订阅主程序推送的状态变化，忽略连接时长变化。可观察 `host.approval_required`、`host.connected`、`host.disconnected`、`client.state` 等事件。最多 8 路订阅，慢消费者队列满后会被断开。订阅中断后重新运行命令获取新快照，不提供历史回放。环境检查仅描述当前状态，无法替代真实的网络和编解码测试。

## 供脚本和 AI 使用

`--json` 将成功结果或错误对象作为一行 JSON 写入标准输出。默认成功输出为缩进 JSON 或会话表格，错误说明写入标准错误。不要把密码作为命令参数，也不要把它们写入脚本、日志或会话记录。

| 退出码 | 含义 |
| --- | --- |
| 0 | 查询成功或操作已受理 |
| 1 | 主程序拒绝或执行失败，如 `disabled`、`busy`、`not_found`、`unsupported`、`failed` |
| 2 | 参数或输入凭据格式不正确，`invalid_args` |
| 3 | 本机通信失败或超时，`ipc`。检查主程序、当前用户和版本 |

写操作返回 `{"accepted":true}` 后，按需每隔 0.5 至 1 秒查询状态，设置总超时。不要依据退出码 0 直接判定已连接，也不要超时后反复提交凭据。

- 远控端关注 `client.state` 的 `connecting`、`connected`、`reconnecting`、`stopping`、`idle`。退回空闲时检查 `last_error` 及主窗口提示。
- 被控端关注 `host.state`、`host.requests`、`host.peers`。多人共享时可能同时有连接和待审批请求。成员由编号区分，IP 和设备名不代表已验证的身份。
- 收到 `{"error":"disabled","message":"请在设置中开启命令行管理"}` 时，请本机用户决定是否开放。收到 `not_found` 时先重新查询，不要改用断开全部。
- 收到 `not_ready` 时检查会话、等待首帧或重新查询选屏状态。收到 `stale_frame` 时重新获取画面并重新确认目标位置。
