// The remote desktop owns both the display mode and the rollback timer.
// All editor state below belongs to the Win32 UI thread.
enum {
    VirtualTab = 340,
    VirtualReset,
    Mode720,
    Mode1080,
    Mode4K,
    WidthEdit,
    HeightEdit,
    RatioLock,
    Rate30,
    Rate60,
    ApplyMode,
    RestoreMode,
    SlotOne,
    SlotTwo,
    SlotThree,
    CreateVirtual,
    KeepVirtual,
    AutoDestroyVirtual,
    DestroyVirtual,
    CancelDestroy,
    ConfirmDestroy,
    DriverGuide,
    DriverOpen,
    DriverCopy,
    DriverCheck,
    KeepMode
};
struct VirtualPanel {
    enum { Legacy, Available, Headless, Extension };
    int width = 0, height = 0, hz = 0, x = 0, y = 0, rate = 0, edit = 0;
    int kind = Legacy;
    int slot = 0, present = 0, display = 0;
    bool canCreate = false, paced = false;
    bool guide = false;
    int driverNote = 0;
    bool needsDriver() const { return kind == Available && !canCreate; }
    const wchar_t *driverHint() const {
        switch (driverNote) {
        case 1: return L"已请求远端打开下载页。安装后点「重新检测」。";
        case 2: return L"远端浏览器不可用，请复制链接后手动打开。";
        case 3: return L"仍未检测到，请确认被控电脑已启用驱动。";
        case 4: return L"已检测到驱动，正在刷新…";
        case 5: return L"下载链接已复制到本机剪贴板。";
        case 6: return L"无法复制链接，请稍后再试。";
        default: return L"请在被控电脑安装。启用后最多可创建 3 块虚拟屏。";
        }
    }
    bool keep = false, confirming = false;
    uint32_t epoch = 0;
    bool page = false, replace = false, failed = false;
    double ratio = 0;
    ULONGLONG deadline = 0;
    bool available() const {
        return inputMode == Owner && (kind == Available || (slot && display <= count) ||
               (kind == Extension ? count > 1 : count == 1 && width));
    }
    bool activePage() const { return available() && page && (sideBySide || !displayPage); }
    bool editable() const { return width && !confirming; }
    int row(int i) const {
        if (slot)
            return PanelTop + (shortPanel ? 36 + (i + 1) * 23 : 40 + (i + 1) * 27);
        if (kind == Headless)
            return PanelTop + (shortPanel ? 37 + i * 27 : 42 + i * 33);
        return rowY(i);
    }
    int heightDip() const { return slot ? (shortPanel ? 21 : 24) : kind == Headless ? (shortPanel ? 24 : 29) : rowHeight(); }
    int footer() const { return slot || kind == Headless ? row(4) + 1 : rowY(3) + 3; }
    bool uhd() const { return x == 3840 && y == 2160; }
    bool valid() const {
        return x >= 800 && x <= 3840 && y >= 600 && y <= 2160 && !((x | y) & 1) &&
               (rate == 30 || (rate == 60 && !uhd()));
    }
    bool changed() const { return x != width || y != height || rate != hz; }
    std::wstring size() const {
        return std::to_wstring(width) + L" × " + std::to_wstring(height) + L" · " + std::to_wstring(hz) +
               L" Hz";
    }
    std::wstring hint() const {
        if (failed)
            return L"操作未完成，请检查显示器和其他连接";
        if (!valid())
            return L"请输入偶数宽高，800 × 600 至 3840 × 2160";
        if (uhd())
            return L"4K 使用 30 Hz";
        if (edit)
            return L"直接输入数字，Tab 切换宽高，回车应用";
        return changed() ? L"应用后需在 15 秒内确认"
                         : paced ? L"逻辑屏按所选上限采集画面" : L"更改远端桌面的实际尺寸";
    }
    void set(int w, int h, int frequency) {
        x = w;
        y = h;
        rate = uhd() || frequency == 30 ? 30 : 60;
        if (ratio && y)
            ratio = double(x) / y;
    }
    void choose(int id) {
        edit = 0;
        failed = false;
        switch (id) {
        case DriverGuide:
            if (needsDriver()) guide = !guide;
            break;
        case DriverOpen:
        case DriverCopy:
        case DriverCheck:
            if (needsDriver() && allow)
                emit({21, id == DriverOpen ? 7 : id == DriverCheck ? 8 : 9, 0, 0, int(epoch)});
            break;
        case SlotOne:
        case SlotTwo:
        case SlotThree:
            if (allow && (present & (1 << (id - SlotOne))) && slot != id - SlotOne + 1)
                emit({21, 6, id - SlotOne + 1, 0, int(epoch)});
            break;
        case CreateVirtual:
            if (allow && canCreate)
                emit({21, 1, 0, 0, int(epoch)});
            break;
        case KeepVirtual:
        case AutoDestroyVirtual:
            if (allow && (kind == Headless || kind == Extension) && keep != (id == KeepVirtual))
                emit({21, id == KeepVirtual ? 2 : 3, slot, 0, int(epoch)});
            break;
        case DestroyVirtual:
            confirming = allow && (kind == Headless || kind == Extension);
            break;
        case ConfirmDestroy:
            if (confirming && allow)
                emit({21, kind == Headless ? 5 : 4, slot, 0, int(epoch)});
            [[fallthrough]];
        case CancelDestroy:
            confirming = false;
            break;
        case Mode720:
            set(1280, 720, rate);
            break;
        case VirtualReset:
        case Mode1080:
            set(1920, 1080, id == VirtualReset ? 60 : rate);
            break;
        case Mode4K:
            set(3840, 2160, 30);
            break;
        case Rate30:
            rate = 30;
            break;
        case Rate60:
            if (!uhd())
                rate = 60;
            break;
        case RatioLock:
            ratio = ratio || !valid() ? 0 : double(x) / y;
            break;
        case WidthEdit:
        case HeightEdit:
            edit = id;
            replace = true;
            break;
        case ApplyMode:
            if (valid() && changed() && allow)
                emit({15, x, y, rate | (slot << 8), int(epoch)});
            break;
        case RestoreMode:
        case KeepMode:
            if (deadline) {
                emit({16, id == KeepMode && GetTickCount64() < deadline, 0, 0, int(epoch)});
                deadline = 0;
            }
            break;
        }
    }
    bool key(WPARAM key, bool down) {
        if (!settingsPanel() || !activePage() || (!edit && !deadline && !confirming && !guide))
            return false;
        if (key == VK_F4 && (GetKeyState(VK_MENU) & 0x8000))
            return false;
        if (key < 256)
            localKeys[key] = down;
        if (!down)
            return true;
        if (guide) {
            if (key == VK_ESCAPE)
                guide = false;
        } else if (confirming) {
            if (key == VK_ESCAPE)
                choose(CancelDestroy);
        } else if (deadline) {
            if (key == VK_ESCAPE) {
                choose(RestoreMode);
                menu = 0;
            }
        } else if (key == VK_ESCAPE) {
            edit = 0;
            set(width, height, hz);
        } else if (key == VK_TAB) {
            choose(edit == WidthEdit ? HeightEdit : WidthEdit);
        } else if (key == VK_RETURN) {
            choose(ApplyMode);
        } else if (key == 'A' && (GetKeyState(VK_CONTROL) & 0x8000)) {
            replace = true;
        } else {
            int &v = edit == WidthEdit ? x : y;
            if (key >= VK_NUMPAD0 && key <= VK_NUMPAD9)
                key = key - VK_NUMPAD0 + '0';
            if (key == VK_BACK || key == VK_DELETE)
                v = replace || key == VK_DELETE ? 0 : v / 10;
            else if (key >= '0' && key <= '9')
                v = std::min(9999, (replace ? 0 : v) * 10 + int(key - '0'));
            else
                return true;
            replace = failed = false;
            if (ratio) {
                if (edit == WidthEdit)
                    y = 2 * int(std::round(x / ratio / 2));
                else
                    x = 2 * int(std::round(y * ratio / 2));
            }
            if (uhd())
                rate = 30;
        }
        InvalidateRect(dock, nullptr, FALSE);
        return true;
    }
} virtualPanel;

template <typename Callback> void visitVirtual(Callback visit, int left, int width) {
    auto &v = virtualPanel;
    auto cell = [&](int id, int row, int col, int count, const std::wstring &s, bool active,
                    bool enabled = true) {
        int x = col * (width + 4) / count, end = (col + 1) * (width + 4) / count - 4;
        visit(Choice{id, left + x, v.row(row), end - x, v.heightDip(), s, active, enabled});
    };
    if (v.confirming) {
        cell(CancelDestroy, 2, 0, 2, L"取消", false);
        cell(ConfirmDestroy, 2, 1, 2, v.kind == v.Headless ? L"销毁并断开" : L"确认销毁", false, allow);
        return;
    }
    if (v.needsDriver()) {
        visit(Choice{DriverOpen,left,rowY(2),width-102,rowHeight(),L"在远端打开下载页 ↗",true,allow});
        visit(Choice{DriverCopy,left+width-96,rowY(2),96,rowHeight(),L"复制链接",false,allow});
        visit(Choice{DriverGuide,left,rowY(3)+7,88,rowHeight(),v.guide?L"← 返回":L"安装说明",false,true});
        visit(Choice{DriverCheck,left+width-96,rowY(3)+7,96,rowHeight(),L"↻ 重新检测",false,allow});
        return;
    }
    if (v.kind == v.Available) {
        cell(CreateVirtual, 2, 0, 1, L"创建虚拟屏", true, allow);
        return;
    }
    if (v.slot) {
        for (int i=0; i<3; ++i)
            cell(SlotOne+i, -1, i, 4, L"虚拟 " + std::to_wstring(i+1), v.slot == i+1,
                 allow && (v.present & (1<<i)));
        cell(CreateVirtual, -1, 3, 4, v.present == 7 ? L"已满" : L"＋ 新建", false, allow && v.canCreate);
    }
    if (v.kind == v.Headless || v.kind == v.Extension) {
        int row = v.editable() ? 3 : 1;
        cell(AutoDestroyVirtual, row, 0, 3, L"自动销毁", !v.keep, allow);
        cell(KeepVirtual, row, 1, 3, L"保留", v.keep, allow);
        cell(DestroyVirtual, row, 2, 3, L"立即销毁", false, allow && (v.editable() || !v.slot));
    }
    if (!v.editable()) return;
    cell(Mode720, 0, 0, 3, L"1280×720", v.x == 1280 && v.y == 720);
    cell(Mode1080, 0, 1, 3, L"1080p", v.x == 1920 && v.y == 1080);
    cell(Mode4K, 0, 2, 3, L"4K", v.uhd());
    int field = (width - 48) / 2;
    auto value = [&](int id, int n) {
        return (n ? std::to_wstring(n) : L"") + std::wstring(v.edit == id && !v.replace ? L"│" : L" px");
    };
    visit(Choice{WidthEdit, left, v.row(1), field, v.heightDip(), value(WidthEdit, v.x), v.edit == WidthEdit,
                 true});
    visit(Choice{RatioLock, left + field + 4, v.row(1), 40, v.heightDip(), L"", !!v.ratio,
                 v.ratio || v.valid()});
    visit(Choice{HeightEdit, left + field + 48, v.row(1), field, v.heightDip(), value(HeightEdit, v.y),
                 v.edit == HeightEdit, true});
    cell(Rate30, 2, 0, 2, L"30 Hz", v.rate == 30);
    cell(Rate60, 2, 1, 2, L"60 Hz", v.rate == 60, !v.uhd());
    visit(Choice{ApplyMode, left + width - 70, v.footer() + 7, 70, rowHeight(), L"应用", true,
                 v.changed() && v.valid() && allow});
}
