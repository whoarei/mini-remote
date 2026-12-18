"""Storage operations are local. Never send backup passwords on the command line."""
from pathlib import Path
import threading
from gi.repository import GLib, Gtk
from chat_transfers import receive_directory, size, bitmap
from datetime import datetime
import user_store


def button(text, fn):
    b = Gtk.Button(label=text)
    b.connect('clicked', lambda _: fn())
    return b


def row(parent, *items):
    bar = Gtk.Box(spacing=8)
    for item in items:
        bar.pack_start(item, isinstance(item, (Gtk.Entry, Gtk.ComboBox)), True, 0)
    parent.add(bar)


def page(book, title):
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, margin=16)
    book.append_page(box, Gtk.Label(label=title))
    return box


def open_panel(app, show_history=False, peer=""):
    dialog = Gtk.Dialog(title='数据与存储', transient_for=app.window, modal=True)
    dialog.set_default_size(540, 440)
    dialog.add_button('关闭', Gtk.ResponseType.CLOSE)
    book = Gtk.Notebook(margin=10)
    message = Gtk.Label(xalign=0, wrap=True, selectable=True, margin=10, max_width_chars=54)
    dialog.get_content_area().pack_start(book, True, True, 0)
    dialog.get_content_area().add(message)
    state = {}
    closed = False

    def run(op, done=None, **data):
        book.set_sensitive(False)
        message.set_text('正在处理…')

        def finish(reply):
            if closed:
                return
            book.set_sensitive(True)
            if reply is None:
                message.set_text('处理失败，请检查路径、密码和目录权限。导出不会覆盖已有文件。')
                return
            message.set_text('')
            if done:
                done(reply)

        def worker():
            GLib.idle_add(finish, user_store.optional(op, **data))
        threading.Thread(target=worker, daemon=True).start()

    def refresh(note=''):
        def loaded(result):
            state.update(result)
            local_id.set_text((state.get('identity') or {}).get('id') or '身份不可用，请检查用户配置')
            rotate.set_label('取消下次启动时重建' if (state.get('identity') or {}).get('rotate') else '重建设备身份…')
            rotate.set_sensitive(bool(state.get('identity')))
            usage.set_text('    '.join(k+' '+size(state[v]) for k,v in
                [('数据库','database'), ('图片','media'), ('日志','logs'), ('缓存','cache'), ('备份','backups')]))
            folder.set_text(state['folder'] or '')
            snapshots.remove_all()
            for name in state['snapshots']:
                snapshots.append(name, datetime.fromtimestamp(int(name.split('-')[1])/1000).strftime('%Y-%m-%d %H:%M:%S'))
            snapshots.set_active(0)
            restore.set_sensitive(bool(state['snapshots']))
            app.chat.transfers.folder = receive_directory()
            app.chat.profiles = {d['id']:d for d in state['devices']}
            app.chat.list_devices()
            selected = devices.get_active_id()
            devices.remove_all()
            for d in state['devices']:
                devices.append(d['id'], ('★ ' if d['favorite'] else '') +
                    (d['group']+' / ' if d['group'] else '') + (d['alias'] or '未备注')+' · '+d['id'][:16])
            if not devices.set_active_id(selected or ''):
                devices.set_active(0)
            save.set_sensitive(bool(state['devices']))
            message.set_text(note or ('部分旧设置有冲突或损坏，已保留原始配置' if state['issues'] else ''))
        run('status', loaded)

    def clear(kind):
        if app.confirm_action('确认清理？', '将清理运行日志或可重建的缓存，保留接收文件及绑定。', '清理'):
            run('clean', lambda _: refresh('已清理'), kind=kind)

    general = page(book, '存储空间')
    usage = Gtk.Label(xalign=0, wrap=True, max_width_chars=48)
    general.add(usage)
    row(general, button('打开数据目录', lambda: app.chat.transfers.open_directory(Path(state['root']))),
        button('清理缓存', lambda: clear('cache')), button('清理日志', lambda: clear('logs')))
    general.add(Gtk.Label(label='默认接收目录', xalign=0))
    folder = Gtk.Entry(placeholder_text='留空使用系统文档目录')
    general.add(folder)
    row(general, button('保存路径', lambda: run('folder', lambda _:refresh('已保存'), path=folder.get_text().strip() or None)),
        button('恢复默认位置', lambda: run('folder', lambda _:refresh('已恢复默认目录'), path=None)))
    general.add(Gtk.Label(label='仅影响新接收的文件，不移动原有文件。', xalign=0))

    def purge():
        if app.confirm_action('卸载前清理历史和快照？', '永久清除会话历史、加密图片、本机快照、日志和图标缓存。保留接收文件、设置、导出的备份及授权。', '清理'):
            run('purge_history', lambda _:refresh('清理完成'))
    general.add(button('卸载前清理历史和快照…', purge))

    history = page(book, '历史记录')
    flags = {k: Gtk.CheckButton(label=title) for k,title in
             [('chat','聊天和图片'), ('transfer','文件传输'), ('connection','远控连接')]}
    keep = Gtk.ComboBoxText()
    for days in (0,7,30,90,365):
        keep.append(str(days), f'{days} 天' if days else '永久保留')
    filters = Gtk.ComboBoxText()
    for key,title in [('all','全部记录'), ('chat','聊天'), ('transfer','文件传输'), ('connection','远控连接')]:
        filters.append(key, title)
    filters.set_active(0)
    query = Gtk.SearchEntry(placeholder_text='搜索文字、文件名或 IP')
    query.set_text(peer)
    scroll = Gtk.ScrolledWindow(min_content_height=160, hscrollbar_policy=Gtk.PolicyType.NEVER)
    items = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
    scroll.add(items)
    offset = retention = 0

    def records(start=0):
        def loaded(rows):
            nonlocal offset
            offset = start
            for child in items.get_children():
                child.destroy()
            for record in rows:
                d = record['data']
                when = datetime.fromtimestamp(record['stamp']/1000).strftime('%Y-%m-%d %H:%M')
                title = when + (' · 发出 · ' if d['out'] else ' · 收到 · ') + d['ip']
                if d.get('peer'):
                    title += ' · '+d['peer'][:16]+(' · 导入记录' if d.get('imported') else ' · 当时已验证' if d.get('verified') else ' · 当时未核验')
                elif d.get('session'):
                    title += ' · 会话 '+d['session'][:8]
                items.add(Gtk.Label(label=title, name='detail', xalign=0,wrap=True,max_width_chars=48))
                if record['kind']=='connection':
                    text = ('远控对方' if d['out'] else '接受控制') + f" · {(d['end']-d['start'])//1000} 秒"
                else:
                    prefix = '图片' if record['media'] else '传输完成' if d.get('t')=='done' else '未完成'
                    text = d.get('text') or prefix+' · '+d['name']+(' · '+d['path'] if d.get('path') else '')
                items.add(Gtk.Label(label=text, xalign=0, selectable=True, wrap=True, wrap_mode=2, max_width_chars=48))
                if record['media']:
                    def preview(id=record['id']):
                        def display(data):
                            box = Gtk.Dialog(title='图片预览', transient_for=dialog, modal=True)
                            box.get_content_area().add(Gtk.Image.new_from_pixbuf(bitmap(data, True)))
                            box.add_button('关闭', Gtk.ResponseType.CLOSE)
                            box.show_all()
                            box.run()
                            box.destroy()
                        run('history_image', display, id=id)
                    def save_original(id=record['id']):
                        try:
                            folder = receive_directory()
                            folder.mkdir(parents=True, exist_ok=True)
                        except OSError:
                            message.set_text('无法创建接收目录')
                            return
                        run('history_save', lambda r: message.set_text('已保存 '+r['path']), id=id, dir=str(folder))
                    row(items, button('查看图片', preview), button('保存原图',save_original))
            if not rows:
                items.add(Gtk.Label(label='没有匹配的历史记录'))
            items.show_all()
            scroll.get_vadjustment().set_value(0)
            previous.set_sensitive(offset>0)
            next_page.set_sensitive(len(rows)==50)
        term=query.get_text().strip()
        key='peer' if term.startswith('mr1-') and len(term)==68 else 'search'
        run('history_list', loaded, kind=filters.get_active_id(), offset=start, **{key:term})

    def load_history():
        def loaded(policy):
            nonlocal retention
            for k,check in flags.items():
                check.set_active(policy[k])
            retention = policy['days']
            keep.set_active_id(str(retention))
            records()
        run('history_policy', loaded)

    def save_policy():
        days = int(keep.get_active_id())
        if days and (not retention or days<retention) and not app.confirm_action(
                '更改保留时间？', f'立即删除超过 {days} 天的记录和会话图片。', '继续'):
            return
        policy = {k:check.get_active() for k,check in flags.items()}
        run('history_set', lambda _:load_history(), policy=dict(policy,days=days))

    def erase():
        if app.confirm_action('清除'+filters.get_active_text()+'？', '包括未匹配搜索的同类记录。已接收的文件和备份会保留。', '清除'):
            run('history_clear', lambda _:records(), kind=filters.get_active_id())

    row(history, *flags.values())
    row(history, keep, button('保存设置', save_policy))
    history.add(Gtk.Label(label='聊天和图片默认加密保存在本机。新版按设备 ID 归档，旧版按会话显示。', xalign=0))
    row(history, filters, query, button('搜索', records))
    history.pack_start(scroll, True, True, 0)
    previous = button('上一页', lambda:records(max(0,offset-50)))
    next_page = button('下一页', lambda:records(offset+50))
    row(history, previous, next_page, button('清除该类记录',erase))
    filters.connect('changed', lambda _:records())
    query.connect('activate', lambda _:records())

    def choose(_):
        d = app.chat.profiles.get(devices.get_active_id(), {})
        ident = d.get('id','')
        source = (state.get('identity') or {}).get('verified',{}).get(ident)
        caption = ('原绑定已验证' if source=='binding' else '验证码已核验' if source else '未核验') if ident.startswith('mr1-') else '原有远控绑定编号'
        unverify.set_sensitive(bool(source))
        peer_id.set_text(caption+' · '+ident if ident else '')
        alias.set_text(d.get('alias',''))
        group.set_text(d.get('group',''))
        star.set_active(d.get('favorite',False))

    def organize():
        item = dict(id=devices.get_active_id(), alias=alias.get_text().strip(),
                    group=group.get_text().strip(), favorite=star.get_active())
        run('organize', lambda _:refresh('已保存设备资料'), device=item)

    manage = page(book, '设备管理')
    local_id = Gtk.Entry(editable=False)
    row(manage,Gtk.Label(label='本机设备 ID'),local_id)
    peer_id = Gtk.Label(xalign=0, selectable=True, wrap=True, wrap_mode=2, max_width_chars=46)
    def rotate_owner():
        change=not state['identity']['rotate']
        if change and not (app.confirm_action('下次启动更换身份？','旧身份私钥将被替换，保留历史，关联的远控需要重新核验或配对。','继续')
                           and app.confirm_action('确认重建？','其他电脑会将本机视为新设备。','确认重建')):
            return
        run('identity_rotate',lambda _:refresh('已安排下次启动时重建' if change else '已取消重建'),owner=state['identity']['id'],rotate=change)

    def revoke():
        ident=devices.get_active_id()
        if app.confirm_action('取消身份核验？','关联的可信远控需重新核验。现有连接不会断开，访问授权需另行撤销。','取消核验'):
            def done(_):
                for room in app.chat.rooms.values():
                    if room.get('peer')==ident:
                        room['verified']=False
                app.chat.draw()
                refresh('已取消核验')
            run('unverify',done,peer=ident)

    rotate=button('重建设备身份…',rotate_owner)
    unverify=button('取消对端核验…',revoke)
    unverify.set_sensitive(False)
    def qr():
        def display(data):
            popup=Gtk.Dialog(title='本机身份公钥，不授予访问权限',transient_for=dialog,modal=True)
            popup.get_content_area().add(Gtk.Image.new_from_pixbuf(bitmap(data)))
            popup.add_button('关闭', Gtk.ResponseType.CLOSE)
            popup.show_all()
            popup.run()
            popup.destroy()
        run('identity_qr',display)
    row(manage,button('本机二维码',qr),rotate,unverify)
    devices = Gtk.ComboBoxText()
    manage.add(devices)
    manage.add(peer_id)
    alias = Gtk.Entry(placeholder_text='本地备注', max_length=64)
    group = Gtk.Entry(placeholder_text='分组，例如办公室', max_length=64)
    star = Gtk.CheckButton(label='收藏设备')
    save = button('保存设备', organize)
    devices.connect('changed', choose)
    manage.add(alias)
    manage.add(group)
    row(manage, star, save)
    manage.add(Gtk.Label(label='设备备注、收藏和分组不授予访问权限。', xalign=0))

    def archive(op):
        if op == 'restore' and not app.confirm_action('恢复备份？','先备份当前数据库，再合并设置及设备资料。勾选包含历史后才恢复聊天和图片。','恢复'):
            return
        def done(_):
            password.set_text('')
            refresh('加密导出成功' if op=='export' else '恢复完成，请退出托盘后重新启动')
        run(op, done, full=full.get_active(), path=filename.get_text().strip(), password=password.get_text())

    backup = page(book, '备份恢复')
    row(backup, button('立即备份', lambda: run('backup', lambda r:refresh('已备份到 '+r['path']))),
        Gtk.Label(label='保留最近三份本机数据库快照'))
    def recover():
        if app.confirm_action('恢复快照？', '合并普通设置及设备资料，保留现有权限和历史记录。', '恢复'):
            run('restore_snapshot', lambda _:refresh('已恢复，退出托盘后重新启动'), name=snapshots.get_active_id())
    snapshots = Gtk.ComboBoxText()
    restore = button('恢复设置', recover)
    restore.set_sensitive(False)
    row(backup, snapshots, restore)
    filename = Gtk.Entry(placeholder_text='备份文件完整路径，扩展名 .mrbak')
    password = Gtk.Entry(placeholder_text='备份密码，至少 8 个字符', visibility=False)
    backup.add(filename)
    backup.add(password)
    full = Gtk.CheckButton(label='包含历史记录和会话图片（备份上限 256 MiB）')
    backup.add(full)
    row(backup, button('加密导出', lambda: archive('export')), button('恢复备份', lambda: archive('restore')))
    backup.add(Gtk.Label(label='合并普通设置、设备及所选历史。保留现有授权、音源及接收目录。', xalign=0))
    dialog.show_all()
    if show_history:
        book.set_current_page(1)
        load_history()
    else:
        refresh()
    book.connect('switch-page', lambda _, __, i: load_history() if i==1 else refresh())
    dialog.run()
    closed = True
    dialog.destroy()
