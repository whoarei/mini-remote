"""GTK adapter for a single Rust host worker and its connected members."""
import json
import math
import os
import signal
import subprocess
import time

from gi.repository import GLib, Gtk
import access_settings
import clipboard_text
import session_bar


def host_status(app):
    now = time.monotonic()
    peers = []
    for sid, (ip, method, start) in app.members.items():
        peers.append(dict(id=f's{app.session_prefix}-{sid}', ip=ip,
                          auth=method if method in ('code', 'password','watch','request') else 'trusted',
                          state='connected' if start else 'connecting',
                          duration_s=int(now-start) if start else 0))
    requests = [app.request_info] if app.prompt and app.request_info else []
    if app.chat.control_dialog:
        requests.append(dict(id='r-'+app.chat.incoming['sid'], ip=app.chat.incoming['ip']))
    left = max(0, math.ceil((app.until or 0)-now))
    if app.stopping:
        state = 'stopping'
    elif peers:
        state = 'hosting'
    elif requests:
        state = 'pending'
    elif left:
        state = 'inviting'
    elif app.pending_invite or (app.child and not app.standby):
        state = 'starting'
    else:
        state = 'standby' if app.child else 'idle'
    return dict(state=state, paused=bool(app.settings.data.get('paused') or app.cli_stopped),
                ip=app.pending_invite or (app.listen_ip if app.child else None),
                sessions=len(peers), max_sessions=16, peers=peers, requests=requests,
                invitation=dict(active=bool(left), expires_in=left), last_error=app.host_error)


class HostSession:
    def refresh_members(self):
        self.details.set_visible_child_name('clients' if self.members else 'help')
        for sid in self.member_rows.keys() - self.members.keys():
            self.member_rows.pop(sid)[0].destroy()
        for sid, (ip, _, start) in self.members.items():
            if sid not in self.member_rows:
                row = Gtk.Box(name='member', spacing=16)
                row.pack_start(Gtk.Label(label='●  ' + ip, name='online', xalign=0), True, True, 0)
                elapsed = Gtk.Label(name='elapsed')
                row.add(elapsed)
                stop = Gtk.Button(label='断开', name='danger')
                stop.connect('clicked', self.disconnect_peer, sid)
                row.add(stop)
                self.connections.add(row)
                row.show_all()
                self.member_rows[sid] = row, elapsed, stop
            self.member_rows[sid][1].set_text(session_bar.duration(start) if start else '连接中')

    def show_info(self, label, value, detail='', mode=None):
        style = self.info.get_style_context()
        style.remove_class('invite')
        style.remove_class('peer')
        if mode:
            style.add_class(mode)
        self.copy_code.set_visible(mode == 'invite')
        self.progress.set_visible(mode == 'invite')
        if mode == 'invite':
            self.progress.set_fraction(1)
        self.digits.set_visible(bool(value))
        self.info_label.set_text(label)
        self.code.set_text(value)
        self.detail.set_text(detail)

    def disconnect_peer(self, button, session):
        if self.stopping or session not in self.members or not self.child:
            return
        try:
            self.child.stdin.write(f'DISCONNECT {session}\n'.encode())
            self.pause_trusted([self.members[session]])
            for rows in (self.member_rows, self.bar.rows):
                if session in rows:
                    rows[session][2].set_sensitive(False)
                    rows[session][2].set_label('正在断开')
        except OSError:
            self.bar.status.set_text('断开失败，请重试')

    def disconnect(self, *_):
        self.stop(disconnect=True)

    def stop(self, *_, disconnect=False):
        if not self.child or self.stopping or self.child.poll() is not None:
            return
        self.stopping = True
        self.pending_grant = None
        if self.prompt:
            self.prompt.destroy()
            self.prompt = None
        self.until=None
        try:
            self.child.stdin.write(b'DISCONNECT_ALL\n' if disconnect else b'STOP\n')
        except OSError:
            self.child.terminate()
        if disconnect:
            # Save known suspensions even if a blocked media backend later
            # needs the forced shutdown fallback.
            self.pause_trusted(self.members.values())
        # Pairing and ICE can block until their own network timeouts.
        GLib.timeout_add(1500, self.force_stop, self.child)
        self.action.set_sensitive(False)
        self.bar.set_sensitive(False)
        self.connections.set_sensitive(False)
        self.copy_code.hide()
        self.progress.hide()
        if self.peer_ip:
            self.bar.status.set_text('正在断开连接…')
            self.detail.set_text('正在断开连接…')
        else:
            self.show_info('远程访问', '正在停止')
        self.hint.set_text('正在结束远程控制…')
        self.tray_state('正在断开' if self.peer_ip else '正在停止')

    def force_stop(self, child):
        if self.child is child and child.poll() is None:
            child.kill()
        return False

    def toggle(self, *_):
        if self.viewer or self.editing or self.stopping or self.peer_ip or self.prompt:
            return
        self.cli_stopped = False
        if self.settings.data.get('paused'):
            self.pause_access()
            return
        if self.child:
            if self.standby:
                self.after_stop = self.toggle
                self.stop()
            return
        ip = self.addr.get_active_id()
        if not ip:
            self.hint.set_text('未找到局域网地址，请检查网络。')
            return
        if self.locked:
            self.hint.set_text('请先解锁本机。')
            return
        self.launch(ip, False)

    def clipboard_changed(self, *_):
        enabled = self.clipboard_enabled.get_active()
        if enabled and (self.members or self.prompt):
            self.clipboard_enabled.set_active(False)
            return
        self.clipboard_enabled.set_sensitive(enabled or not (self.members or self.prompt))
        if self.child and not self.stopping:
            try:
                self.child.stdin.write(b'CLIPBOARD ON\n' if enabled else b'CLIPBOARD OFF\n')
            except OSError:
                self.stop()

    def launch(self, ip, standby, watch=None, request=None):
        if self.child or self.exiting or self.stopping:
            return
        if (standby and not self.can_listen()) or (self.locked and (not standby or watch)):
            return
        if self.settings.error or self.settings.data.get('paused') or self.cli_stopped:
            self.hint.set_text('请先检查远程访问设置或恢复被控。')
            return
        self.watch=watch
        self.recovery.hide()
        self.session_prefix = os.urandom(4).hex()
        self.host_error = None
        self.listen_ip = ip
        self.standby = standby
        self.method = None
        self.addr.set_sensitive(False)
        self.stopping = False
        try:
            if not request and not self.settings.data.get('keys') and access_settings.HOST.is_file():
                self.settings.save(dict(self.settings.data, keys=access_settings.helper('--keys')))
            policy = self.settings.policy(standby)
            if standby:
                # Pass this with the initial policy, before the first accept.
                policy['locked'] = self.locked
                if self.unattended():
                    policy['login_session'] = self.session_property(self.proxy, 'Id')
            if standby and self.retry:
                key, expires = self.retry
                remaining = int((expires - time.monotonic()) * 1000)
                if remaining > 0:
                    policy.update(retry=key, retry_ms=remaining)
            self.retry = None
            if watch:
                policy=dict(remote=watch['room']['ip'],screen=watch['screen'])
                peer=watch['room'].get('peer')
                if peer:
                    policy['source']=dict(expected=peer,binding=watch['room']['binding'],invite=watch['id'],display=watch['screen']['id'])
            if request:
                policy = dict(remote=request['ip'], expected=request['peer'])
            mode = '--request' if request else '--watch' if watch else '--access' if standby else '--invite'
            self.child = subprocess.Popen([access_settings.HOST, ip, mode],
                                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            if request:
                request['worker'] = self.child
            self.child.stdin.write(json.dumps(policy).encode()+b'\n')
            if not watch and self.clipboard_enabled.get_active():
                self.child.stdin.write(b'CLIPBOARD ON\n')
        except (OSError, ValueError, subprocess.SubprocessError):
            self.watch=None
            self.host_error = 'host_failed'
            if self.child:
                self.child.kill()
                self.child.wait()
                self.child = None
            self.addr.set_sensitive(True)
            self.standby = False
            if standby:
                self.listener_failed()
            self.hint.set_text('无法启动远控，请检查安装和配置权限。')
            return
        self.show_info('远程访问', '正在启动')
        self.hint.set_text('')
        self.tray_state('正在启动')
        GLib.io_add_watch(self.child.stdout,GLib.IO_IN|GLib.IO_HUP,self.read,self.child)
        GLib.timeout_add(250,self.tick)

    def invite_again(self, *_):
        if self.watch or self.locked:
            return
        if not self.child or not 0 < len(self.members) < 16 or self.stopping or self.until or self.prompt:
            return
        self.add_peer.hide()
        try:
            self.child.stdin.write(b'INVITE\n')
        except OSError:
            self.hint.set_text('无法发出邀请，请检查连接。')

    def show_members(self):
        self.peer_ip = '、'.join(ip for ip, _, _ in self.members.values())
        self.method = next(iter(self.members.values()))[1]
        self.connected_at = min((t for _, _, t in self.members.values() if t), default=None)
        self.refresh_members()
        label = f'{len(self.members)} 台设备'
        pending = any(not t for _, _, t in self.members.values())
        state = '正在连接' if pending else '仅观看' if self.watch else '远程控制中'
        if not self.until and not self.prompt:
            self.show_info('共享桌面', label,
                           '正在建立连接…' if pending else '', 'peer')
            self.hint.set_text('')
        if not self.watch and not self.bar.is_visible():
            self.window.hide()
        self.bar.update(self.members)
        self.tray_state(state)
        if self.connected_at:
            self.update_elapsed()

    def read(self,stream,cond,child):
        if self.child is not child:
            return False
        try:
            return self.process_event(stream, child)
        except (IndexError, KeyError, TypeError, ValueError, OSError):
            self.host_error = 'invalid_worker_event'
            self.stop()
            return False

    def process_event(self, stream, child):
        raw = stream.readline().decode('utf8')
        if raw.startswith('CLIP '):
            clipboard_text.host_request(self, child, raw)
            return True
        line=raw.split()
        if not raw:
            if not self.stopping and child.poll() is None:
                GLib.timeout_add(500, self.check_closed_pipe, child)
            return False
        if not line:
            raise ValueError('empty worker event')
        if line[0] == 'SUSPEND':
            self.pause_trusted([(None, line[1], None)])
        elif self.stopping:
            return True
        elif line[0] == 'PERSIST':
            self.persist_grant(child, *raw.rstrip('\r\n').split(' ', 3)[1:])
        elif line[0] == 'RETRY_ALLOWED':
            if self.standby and self.can_listen():
                self.retry = (line[1], time.monotonic() + 30)
        elif line[0] == 'CLOSING':
            self.stop()
        elif line[0]=='WATCH_READY' and self.watch:
            self.chat.send('ticket',self.watch['room'],id=self.watch['id'],key=line[1])
            self.show_info('仅观看','等待连接','等待对方打开画面')
        elif line[0] == 'REQUEST_READY':
            if not self.chat.permit_control(child, line[1]):
                self.stop()
            else:
                self.show_info('本次控制', '等待连接', '已允许本次控制，等待对方连接…')
        elif line[0] == 'STATS':
            _, sid, view, fps, kbps, age, codec = line
            if sid in self.members:
                self.stream_stats[sid] = dict(view=int(view), fps=int(fps), kbps=int(kbps),
                                              heartbeat_age_ms=int(age), codec=codec)
        elif line[0] == 'READY':
            self.listener_recovered()
            self.show_info('常驻访问', '等待连接', '关闭窗口后仍可连接')
            text = ''
            if self.settings.data.get('blocked'):
                text = '部分设备已暂停，可在「设置 → 远程访问设置」中恢复。'
            self.hint.set_text(text)
            self.tray_state('等待连接')
        elif line[0] == 'APPROVE':
            self.chat.dismiss_control()
            self.request_access(child, line[1:])
        elif line[0]=='PAIR':
            self.until=time.monotonic()+120
            self.show_info('追加一次性配对码' if self.peer_ip else '一次性配对码',
                           line[1][:2]+'-'+line[1][2:], '剩余 02:00', 'invite')
            self.hint.set_text('' if not self.peer_ip else '仅向信任的人提供配对码。')
            self.tray_state('正在被控 · 等待配对' if self.peer_ip else '等待配对')
        elif line[0] == 'PAIRED':
            self.chat.dismiss_control()
            self.until = None
            _, ip, session, method = line
            self.members[session] = (ip, method, None)
            self.show_members()
        elif line[0] == 'CONNECTED':
            ip, method, _ = self.members[line[1]]
            self.members[line[1]] = (ip, method, time.monotonic())
            self.show_members()
        elif line[0] == 'LEFT':
            self.stream_stats.pop(line[1], None)
            self.members.pop(line[1])
            self.show_members()
        elif line[0] in ('REJECTED', 'EXPIRED', 'INVITE_CANCELLED', 'INVITE_FAILED'):
            self.until = None
            self.pending_grant = self.request_info = None
            if self.chat.incoming and self.chat.incoming.get('worker') is self.child:
                self.chat.dismiss_control()
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            if self.members:
                self.show_members()
                if line[0] == 'INVITE_FAILED':
                    self.host_error = 'invite_failed'
                    self.hint.set_text('邀请失败，请检查本机网卡和端口。')
            elif self.standby:
                self.show_info('常驻访问', '等待连接', '关闭窗口后仍可连接')
                self.tray_state('等待连接')
        if self.cli and line[0]!='STATS':
            self.cli.publish()
        return True

    def check_closed_pipe(self, child):
        if child is self.child and not self.stopping and child.poll() is None:
            self.host_error = 'invalid_worker_event'
            self.stop()
        return False

    def update_elapsed(self):
        duration = session_bar.duration(self.connected_at)
        self.bar.update_elapsed(self.members)
        for sid, (_, _, start) in self.members.items():
            if start:
                self.member_rows[sid][1].set_text(session_bar.duration(start))
        if not self.until and not self.prompt:
            status = '正在连接' if any(not t for _, _, t in self.members.values()) else '远程控制中'
            self.client_status.set_label(f'{status} · {duration}')
            self.detail.set_text('对方可操作本机所有显示器' if status == '远程控制中' else '正在建立连接…')
            if self.watch:
                self.client_status.set_label('仅观看 · '+duration)
                self.detail.set_text('仅分享显示器 '+str(self.watch['screen']['id']))

    def tick(self):
        if self.child and self.child.poll() is not None:
            standby = self.standby
            failed=not self.stopping and self.child.returncode not in (0,-signal.SIGTERM)
            if failed:
                self.host_error = 'host_failed'
            # A terminal RETRY_ALLOWED or SUSPEND may be buffered when poll()
            # first observes exit. Drain before dropping this worker's handle.
            while self.read(self.child.stdout, None, self.child):
                pass
            if self.host_error == 'invalid_worker_event':
                failed = True
            failed_listener = failed and standby and not self.members and not self.after_stop
            self.pending_grant = self.request_info = None
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            self.child.stdin.close()
            self.child.stdout.close()
            self.child=None
            self.watch=None
            self.standby=False
            self.bar.clear()
            self.members.clear()
            self.stream_stats.clear()
            self.refresh_members()
            self.connections.set_sensitive(True)
            self.peer_ip=None
            self.connected_at=None
            self.until=None
            self.addr.set_sensitive(True)
            self.action.set_sensitive(True)
            self.hint.set_text('连接失败，请检查日志。' if failed else '远程控制已结束。')
            self.stopping=False
            self.sync_access()
            if failed_listener:
                self.listener_failed()
            if self.exiting:
                self.exit_app()
            elif self.after_stop:
                action, self.after_stop = self.after_stop, None
                action()
            elif not failed or self.retry:
                self.maintain()
            return False
        if self.connected_at is not None and not self.stopping:
            self.update_elapsed()
        if self.until:
            left=max(0,int(self.until-time.monotonic()+0.99))
            self.progress.set_fraction(min(1, left / 120))
            if not left:
                self.copy_code.hide()
                self.code.set_text('已过期')
            self.detail.set_text(f'剩余 {left//60:02d}:{left%60:02d}')
            self.session_info.set_text('' if self.host_tab.get_active() else self.detail.get_text())
            if not left and not self.members:
                self.stop()
        return True
