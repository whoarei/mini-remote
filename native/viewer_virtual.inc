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
    KeepMode
};
struct VirtualPanel {
    int width = 0, height = 0, hz = 0, x = 0, y = 0, rate = 0, edit = 0;
    uint32_t epoch = 0;
    bool page = false, replace = false, failed = false;
    double ratio = 0;
    ULONGLONG deadline = 0;
    bool available() const { return width && inputMode == Owner && count == 1; }
    bool activePage() const { return available() && page && (sideBySide || !displayPage); }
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
            return L"设备未能应用，请尝试其他尺寸或 30 Hz";
        if (!valid())
            return L"请输入偶数宽高，800 × 600 至 3840 × 2160";
        if (uhd())
            return L"无屏 4K 使用 30 Hz";
        if (edit)
            return L"直接输入数字，Tab 切换宽高，回车应用";
        return changed() ? L"应用后需在 15 秒内确认" : L"更改远端桌面的实际尺寸";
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
                emit({15, x, y, rate, int(epoch)});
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
        if (!settingsPanel() || !activePage() || (!edit && !deadline))
            return false;
        if (key == VK_F4 && (GetKeyState(VK_MENU) & 0x8000))
            return false;
        if (key < 256)
            localKeys[key] = down;
        if (!down)
            return true;
        if (deadline) {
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
        visit(Choice{id, left + x, rowY(row), end - x, rowHeight(), s, active, enabled});
    };
    cell(Mode720, 0, 0, 3, L"1280×720", v.x == 1280 && v.y == 720);
    cell(Mode1080, 0, 1, 3, L"1080p", v.x == 1920 && v.y == 1080);
    cell(Mode4K, 0, 2, 3, L"4K", v.uhd());
    int field = (width - 48) / 2;
    auto value = [&](int id, int n) {
        return (n ? std::to_wstring(n) : L"") + std::wstring(v.edit == id && !v.replace ? L"│" : L" px");
    };
    visit(Choice{WidthEdit, left, rowY(1), field, rowHeight(), value(WidthEdit, v.x), v.edit == WidthEdit,
                 true});
    visit(Choice{RatioLock, left + field + 4, rowY(1), 40, rowHeight(), L"", !!v.ratio,
                 v.ratio || v.valid()});
    visit(Choice{HeightEdit, left + field + 48, rowY(1), field, rowHeight(), value(HeightEdit, v.y),
                 v.edit == HeightEdit, true});
    cell(Rate30, 2, 0, 2, L"30 Hz", v.rate == 30);
    cell(Rate60, 2, 1, 2, L"60 Hz", v.rate == 60, !v.uhd());
    visit(Choice{ApplyMode, left + width - 70, rowY(3) + 10, 70, rowHeight(), L"应用", true,
                 v.changed() && v.valid() && allow});
}
