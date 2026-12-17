"""GTK access editor lifecycle, desktop state and local consent prompts."""
import subprocess
import math
import time

from gi.repository import GLib, Gtk
import access_settings


class HostAccess:
    @staticmethod
    def session_property(proxy, name):
        if proxy and proxy.get_name_owner():
            value = proxy.get_cached_property(name)
            if value is not None:
                return value.unpack()

    def active_session(self):
        return (self.session_property(self.proxy, 'Active') is True
                and self.session_property(self.proxy, 'LockedHint') is not None)

    def screen_locked(self):
        return (self.session_property(self.proxy, 'LockedHint') is True
                or self.session_property(self.dde_session, 'Locked') is True)

    @property
    def locked(self):
        # A virtual display may have no logind seat. It still cannot enable
        # unattended access, which requires a confirmed active session.
        return (self.lock_pending or self.screen_locked()
                or self.session_property(self.proxy, 'Active') is False)

    def unlocked(self):
        return self.active_session() and not self.locked

    def unattended(self):
        return (self.settings.enabled() and not self.cli_stopped
                and self.settings.data.get('confirm', True) is False)

    def can_listen(self):
        # Never interpret a lock request, a missing seat, or a switch to
        # another user as permission to start an unattended listener.
        return self.unlocked() or (self.active_session() and not self.lock_pending
                                   and self.screen_locked() and self.unattended())

    def session_changed(self, proxy, changes, invalidated=()):
        # Lock/Unlock are requests. In particular, authenticating locally can
        # clear LockedHint without ever emitting an Unlock request.
        if isinstance(changes, GLib.Variant):
            fields = changes.unpack()
            prop = 'LockedHint' if proxy is self.proxy else 'Locked'
            if prop in fields:
                self.lock_pending = False
            elif prop not in invalidated and 'Active' not in fields and 'Active' not in invalidated:
                return
        self.desktop_changed()

    def dde_signal(self, proxy, sender, event, args):
        if event == 'LockedChanged' and (self.lock_pending or
                self.session_property(proxy, 'Locked') != args.unpack()[0]):
            proxy.set_cached_property('Locked', args.get_child_value(0))
            self.lock_pending = False
            self.desktop_changed()

    def lock(self, proxy, sender, event, args):
        if event in ('Lock', 'Unlock'):
            self.lock_pending = event == 'Lock' and not self.screen_locked()
            self.desktop_changed()

    def keep_worker(self):
        return (self.child and not self.stopping and not self.watch
                and self.active_session() and self.locked
                and (self.connected_at is not None or (self.standby and self.unattended())))

    def worker_desktop(self, state):
        try:
            self.child.stdin.write(f'DESKTOP {state}\n'.encode())
        except OSError:
            self.stop()

    def desktop_changed(self):
        if self.unlocked():
            if self.child and not self.stopping and not self.watch:
                self.worker_desktop('OPEN')
            self.chat.start()
            self.maintain()
            return
        if not (self.active_session() and self.unattended()):
            self.retry = None
        self.listener_recovered()
        if self.diagnostics_dialog:
            self.diagnostics_dialog.destroy()
        if self.keep_worker():
            # The worker admits only configured unattended credentials once
            # the lock is confirmed. Invitations and approvals never carry over.
            self.worker_desktop('LOCKING' if self.lock_pending else 'LOCKED')
            self.pending_grant = self.request_info = self.until = None
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            if self.members:
                self.show_members()
        else:
            self.stop()
        self.chat.stop()
        self.finish_access(resume=False)
        self.close_viewers()
        if not self.child and self.can_listen():
            self.maintain()

    def sync_access(self):
        cfg = self.settings.data
        count = len(set(cfg.get('devices', {})).difference(cfg.get('blocked', []))) if cfg.get('trust') else 0
        password = '已开启' if cfg.get('password') else '已关闭'
        self.access_summary.set_text('无法读取访问设置，长期访问已停用' if self.settings.error else
                                     f'长期密码{password} · {count} 台可信设备可用')
        paused = self.settings.data.get('paused', False)
        if paused or not self.settings.enabled():
            self.listener_recovered()
        self.pause_menu.set_label('恢复远控' if paused else '暂停远控')
        if paused and not self.child:
            self.tray_state('已暂停')
            self.show_info('远程访问', '已暂停', '恢复后可接受连接')
            self.hint.set_text('暂停期间不会接受远程连接')
            self.action.set_label('恢复远控')
        elif not self.child:
            self.action.set_label('生成配对码')
            self.show_info('一次性配对码', '', '2 分钟内有效，仅可使用一次')
            self.tray_state('未开启')
            if self.settings.error:
                self.hint.set_text('读取访问设置失败，常驻访问已关闭。')
            elif self.settings.data.get('blocked'):
                self.hint.set_text('可在「设置 → 远程访问设置」中恢复已暂停的可信设备。')

    def pause_access(self, *_):
        self.finish_access(resume=False)
        if self.settings.error:
            self.stop()
            self.hint.set_text('无法读取访问设置，请先检查配置。')
            return
        cfg = self.settings.data
        self.retry = None
        try:
            self.settings.save(dict(cfg, paused=not cfg.get('paused')))
            if cfg.get('paused'):
                self.hint.set_text('配对后对方可查看并操作本机的所有显示器')
        except OSError:
            self.settings.error = True
            self.hint.set_text('保存失败，已停止常驻访问。')
        self.stop()
        self.sync_access()
        self.maintain()

    def configure(self, *_):
        if self.viewer or self.editing or self.stopping or self.exiting or self.after_stop or self.locked:
            return
        if self.child:
            child = self.child
            if not self.standby or self.peer_ip or self.prompt:
                if not self.confirm_action('要打开远程访问设置吗？',
                                           '继续将停止配对、屏幕分享和当前被控连接。', '断开并继续'):
                    return
                if self.child is not child or self.stopping or self.exiting or self.locked:
                    return
            self.after_stop = self.configure
            self.stop()
            return
        self.retry = None
        self.settings_tab.set_active(True)
        self.window.show_all()
        self.window.deiconify()
        self.window.present()
        self.preferences_notice.set_text('')
        try:
            self.access_page = access_settings.editor(self)
        except (OSError, ValueError, subprocess.SubprocessError):
            self.preferences_notice.set_text('无法读取访问设置，请检查网卡和程序版本。')
            self.maintain()
            return
        self.editing = True
        self.pages.add_named(self.access_page, 'access')
        self.access_page.show_all()
        self.pages.set_visible_child_name('access')

    def finish_access(self, resume=True):
        if self.access_page is None:
            return
        self.pages.set_visible_child_name('settings')
        self.access_page.destroy()
        self.access_page = None
        self.editing = False
        self.listener_recovered()
        self.sync_access()
        if resume:
            self.maintain()

    def retry_seconds(self):
        return max(0, math.ceil(self.listen_next-time.monotonic())) if self.listen_failures else 0

    def listener_recovered(self):
        self.listen_failures = self.listen_next = 0
        self.recovery.hide()

    def listener_failed(self):
        if not self.settings.enabled() or self.exiting or self.cli_stopped or not self.can_listen():
            return
        delay = min(30, 3 * 2**min(self.listen_failures, 4))
        self.listen_failures += 1
        self.listen_next = time.monotonic() + delay
        self.refresh_retry_hint()
        self.recovery.show()

    def refresh_retry_hint(self):
        seconds = self.retry_seconds()
        wait = f'{seconds} 秒后自动重试。' if seconds else '等待重试。'
        self.recovery_hint.set_text('常驻访问未启动，请检查网卡和端口。' + wait)
        self.host_retry.set_sensitive(not self.viewer and not self.child and not self.editing)

    def retry_listener(self, *_):
        self.listen_next = 0
        self.maintain()

    def maintain(self):
        if self.recovery.get_visible():
            self.refresh_retry_hint()
        if self.viewer or self.exiting or self.editing or self.stopping or self.cli_stopped:
            return True
        if self.child and not self.standby:
            return True
        if self.settings.error or not self.settings.enabled():
            return True
        if self.retry_seconds():
            return True
        if not self.can_listen():
            if self.child and not self.keep_worker():
                self.stop()
            elif not self.child:
                self.hint.set_text('常驻访问等待本机解锁并确认登录状态。')
            return True
        try:
            ips = self.interfaces()
        except (OSError, ValueError, subprocess.SubprocessError):
            ips = {}
        name = self.settings.data.get('interface')
        ip = next((ip for ip, interface in ips.items() if interface == name), None)
        if self.child:
            if self.listen_ip != ip:
                self.stop()
        elif ip:
            self.update_ips()
            self.addr.set_active_id(ip)
            self.launch(ip, True)
        else:
            self.hint.set_text('等待所选网卡接入局域网。')
            self.listener_failed()
        return True

    def request_access(self, child, fields):
        if self.locked:
            try:
                child.stdin.write(f'NO {fields[-1]}\n'.encode())
            except OSError:
                self.stop()
            return
        if self.diagnostics_dialog:
            self.diagnostics_dialog.destroy()
        kind, ip, key, *names, request = fields
        self.pending_grant = None
        binding = kind in ('bind', 'bind_code', 'bind_password')
        allow_once = kind in ('bind_code', 'bind_password')
        deadline = time.monotonic() + 45
        self.request_info = dict(id=f'r{self.session_prefix}-{request}', ip=ip)
        self.until = None
        self.add_peer.hide()
        if self.peer_ip:
            self.show_info('本机确认', '等待确认', ip)
        elif not binding:
            self.show_info('远程访问', '等待确认', ip)
        if binding:
            self.until = None
            self.show_info('可信设备申请', '等待确认', ip)
            self.tray_state('等待确认')
            method = '长期密码' if kind == 'bind_password' else '一次性配对码'
            self.hint.set_text(f'{method}已验证，请核对申请绑定的电脑。')
            title = '允许这台电脑控制本机并成为可信设备？'
            policy = ('以后每次连接仍需你确认。' if self.settings.data.get('confirm', True) else
                      '以后对方可直接控制已登录的桌面，包括锁屏界面，无需再次确认。')
            detail = (f'{names[0]}  ·  {ip}  ·  {key[:8]}\n{method}验证通过。对方可查看并操作所有显示器。'
                      f'\n允许并信任后，对方无需再输入配对码或密码。{policy}')
        else:
            title = '允许对方加入并共同控制本机？' if self.peer_ip else '允许本次远程控制？'
            source = self.settings.data.get('devices', {}).get(key, '长期密码' if key == 'password' else '一次性配对码')
            detail = f'{source}  ·  {ip}\n对方可查看并控制所有显示器。'
        dialog = access_settings.ask(self.window, title, detail, '允许并信任' if binding else '允许本次控制')
        if allow_once:
            dialog.add_button('仅允许本次控制', Gtk.ResponseType.APPLY)
        self.prompt = dialog

        def reply(_, response):
            if self.prompt is not dialog:
                return
            self.prompt = None
            dialog.destroy()
            if self.child is not child or self.stopping:
                return
            once = allow_once and response == Gtk.ResponseType.APPLY
            ok = (once or response == Gtk.ResponseType.OK) and time.monotonic() < deadline and self.unlocked()
            try:
                decision = 'NO'
                if ok and binding and not once:
                    self.pending_grant = (request, key, names[0], time.monotonic() + 5)
                    decision = 'TRUST'
                elif ok:
                    decision = 'YES'
                child.stdin.write(f'{decision} {request}\n'.encode())
            except OSError:
                self.stop()

        def expire():
            if self.prompt is dialog:
                dialog.response(Gtk.ResponseType.CANCEL)
            return False

        dialog.connect('response', reply)
        GLib.timeout_add_seconds(45, expire)
        dialog.show_all()
        dialog.present()

    def persist_grant(self, child, request, key, name):
        """Only persist a trust decision acknowledged by this worker."""
        expected, self.pending_grant = self.pending_grant, None
        saved = False
        try:
            if (child is self.child and child.poll() is None and self.unlocked() and not self.stopping
                    and expected and time.monotonic() < expected[3]
                    and expected[:3] == (request, access_settings.fingerprint(key), name)):
                interface = self.interfaces()[self.listen_ip]
                self.settings.edit(dict(op='grant', key=key, name=name), interface=interface)
                self.sync_access()
                saved = True
        except (OSError, KeyError, ValueError, subprocess.SubprocessError):
            self.hint.set_text('保存绑定失败，已拒绝请求。')
        try:
            reply = 'SAVED' if saved else 'NO'
            child.stdin.write(f'{reply} {request}\n'.encode())
        except OSError:
            self.stop()

    def pause_trusted(self, members):
        cfg = self.settings.data
        keys = {method for _, method, _ in members if method in cfg.get('devices', {})}
        keys.difference_update(cfg.get('blocked', []))
        if not keys:
            return
        try:
            self.settings.edit(dict(op='suspend', keys=sorted(keys)))
            self.sync_access()
        except (OSError, ValueError, subprocess.SubprocessError):
            self.settings.error = True
            self.hint.set_text('保存暂停状态失败，已停止常驻访问。')
            self.stop()
