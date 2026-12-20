import subprocess

UNIT = 'mini-remote-login.service'


def status():
    try:
        out = subprocess.check_output(
            ['/usr/bin/systemctl', 'show', UNIT, '-p', 'UnitFileState', '-p', 'ActiveState'],
            stderr=subprocess.DEVNULL, timeout=2, text=True)
    except (OSError, subprocess.SubprocessError):
        return '无法读取服务状态'
    if 'UnitFileState=enabled' in out.splitlines():
        return '已开启' if 'ActiveState=active' in out.splitlines() else '已启用，服务未运行'
    if 'ActiveState=active' in out.splitlines():
        return '正在运行，未启用自启动'
    return '已关闭' if 'UnitFileState=disabled' in out.splitlines() else '未安装服务'
