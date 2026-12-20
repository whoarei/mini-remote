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
        return self.settings.enabled() and not self.cli_stopped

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
            self.refresh_access()
            self.maintain()
            return
        if not (self.active_session() and self.unattended()):
            self.retry = None
        self.listener_recovered()
        self.close_auxiliary_dialogs()
        if self.keep_worker():
            # The worker admits only configured unattended credentials once
            # the lock is confirmed. Approvals never carry over.
            self.worker_desktop('LOCKING' if self.lock_pending else 'LOCKED')
            self.pending_grant = self.request_info = None
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            if self.members:
                self.show_members()
        else:
            self.stop()
        self.chat.stop()
        self.clear_access()
        self.close_viewers()
        if not self.child and self.can_listen():
            self.maintain()

    def sync_access(self):
        self.refresh_access()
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
        elif not self.child:
            self.show_info('远程访问', '', '临时协助需你确认，长期访问按下方设置生效。')
            self.tray_state('未开启')
            if self.settings.error:
                self.hint.set_text('读取访问设置失败，常驻访问已关闭。')
            elif self.settings.data.get('blocked'):
                self.hint.set_text('可在「设置 → 远程访问设置」中恢复已暂停的可信设备。')

    def pause_access(self, *_):
        self.clear_access()
        if self.settings.error:
            self.stop()
            self.hint.set_text('无法读取访问设置，请先检查配置。')
            return
        cfg = self.settings.data
        self.retry = None
        try:
            self.settings.save(dict(cfg, paused=not cfg.get('paused')))
            if cfg.get('paused'):
                self.hint.set_text('授权后对方可查看并操作本机的所有显示器')
        except OSError:
            self.settings.error = True
            self.hint.set_text('保存失败，已停止常驻访问。')
        self.stop()
        self.sync_access()
        self.maintain()

    def configure(self, *_):
        if self.exiting or self.locked or self.installing:
            return
        self.show_window(tab=self.host_tab)
        self.refresh_access()
        if self.members or self.prompt:
            self.host_scroll.get_vadjustment().set_value(0)
        else:
            def scroll():
                if self.access_page and self.host_tab.get_active():
                    pos = self.access_header.translate_coordinates(self.host_content, 0, 0)
                    if pos:
                        self.host_scroll.get_vadjustment().set_value(max(0, pos[1] - 16))
                return False
            GLib.idle_add(scroll)

    def clear_access(self):
        if self.access_page is not None:
            self.access_page.destroy()
            self.access_page = None

    def refresh_access(self, addresses=None):
        if (not self.window or not self.window.get_visible() or not self.host_tab.get_active()
                or self.locked or self.exiting):
            return
        try:
            if self.access_page is not None and self.access_page.source is self.settings.data and (
                    addresses is None or self.access_page.addresses == addresses):
                self.access_available()
                return
            self.clear_access()
            self.access_page = access_settings.editor(self, self.interfaces() if addresses is None else addresses)
            self.access_area.add(self.access_page)
            self.access_page.show_all()
            self.access_available()
        except (OSError, ValueError, subprocess.SubprocessError):
            self.hint.set_text('无法读取访问设置，请检查网卡后刷新。')

    def access_available(self):
        if self.access_page is None:
            return
        self.access_page.set_sensitive(not (self.viewer or self.stopping or self.prompt or self.after_stop))
        self.access_page.viewer_note.set_visible(bool(self.viewer))
        self.access_page.sharing(bool(self.child and (self.members or not self.standby)))

    def save_access(self, page, changes, warning, revoke=False):
        # A live grant or suspension can replace the snapshot while the
        # confirmation prompt runs. Never write an older list over it.
        def current():
            return (self.access_page is page and page.source is self.settings.data
                    and not (self.viewer or self.prompt or self.locked or self.exiting or self.editing))

        if not current() or self.stopping or self.after_stop:
            return
        worker = self.child
        live = bool(worker and (self.members or not self.standby))
        if live or revoke:
            detail = '删除当前用户的可信设备和长期密码。登录前远控需单独关闭。' if revoke else ''
            if live:
                detail += '继续将断开当前被控连接或屏幕分享。'
            if not self.confirm_action('撤销桌面访问？' if revoke else '保存远程访问设置？',
                                       detail, '全部撤销' if revoke else '断开并保存'):
                return
        if not current() or self.child is not worker or self.stopping or self.after_stop:
            return

        def commit():
            if current() and not self.child:
                try:
                    self.settings.save(changes)
                    self.listener_recovered()
                    self.sync_access()
                    self.hint.set_text('已撤销桌面访问。' if revoke else '桌面设置已保存。')
                except OSError:
                    warning.set_text('设置未保存，请检查配置目录权限。')
            self.access_available()
            self.maintain()

        self.retry = None
        if worker:
            self.after_stop = commit
            self.stop()
        else:
            commit()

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
        self.close_auxiliary_dialogs()
        kind, ip, key, *names, request = fields
        name = ' '.join(names)
        self.pending_grant = None
        binding = kind == 'bind_password'
        deadline = time.monotonic() + 45
        self.request_info = dict(id=f'r{self.session_prefix}-{request}', ip=ip)
        if self.peer_ip:
            self.show_info('本机确认', '等待确认', ip)
        elif not binding:
            self.show_info('远程访问', '等待确认', ip)
        if binding:
            self.show_info('可信设备申请', '等待确认', ip)
            self.tray_state('等待确认')
            method = '长期密码'
            self.hint.set_text(f'{method}已验证，请核对申请绑定的电脑。')
            title = '允许这台电脑控制本机并成为可信设备？'
            detail = (f'{name}  ·  {ip}  ·  {key[:8]}\n{method}验证通过。对方可查看并操作所有显示器。'
                      '\n允许并信任后，对方可免码控制本机，包括锁屏界面，无需再次确认。')
        else:
            title = '允许对方加入并共同控制本机？' if self.peer_ip else '允许本次远程控制？'
            source = self.settings.data.get('devices', {}).get(key, '远程设备')
            detail = f'{source}  ·  {ip}\n对方可查看并控制所有显示器。'
        dialog = access_settings.ask(self.window, title, detail, '允许并信任' if binding else '允许本次控制')
        if binding:
            dialog.add_button('仅允许本次控制', Gtk.ResponseType.APPLY)
        self.prompt = dialog
        self.access_available()

        def reply(_, response):
            if self.prompt is not dialog:
                return
            self.prompt = None
            self.access_available()
            dialog.destroy()
            if self.child is not child or self.stopping:
                return
            once = binding and response == Gtk.ResponseType.APPLY
            ok = (once or response == Gtk.ResponseType.OK) and time.monotonic() < deadline and self.unlocked()
            try:
                decision = 'NO'
                if ok and binding and not once:
                    self.pending_grant = (request, key, name, time.monotonic() + 5)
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
