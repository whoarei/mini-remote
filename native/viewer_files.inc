// The transfer card is a sibling of the video viewport. Neither rendering
// a new frame nor clicking Cancel should steal focus or inject remote input.
constexpr UINT UpdateFiles = WM_APP + 12;
struct FileCard {
    std::wstring title, detail;
    int percent = 0;
    bool active = false, failed = false;
};
HWND filePanel = nullptr;
std::mutex fileLock;
FileCard pendingFiles, filesShown;
ULONGLONG hideFiles = 0;
std::vector<wchar_t> pendingDrop;
int dropTicket = 0;

void placeFiles() {
    if (!filePanel || filesShown.title.empty() || IsIconic(window))
        return;
    RECT r{};
    GetClientRect(window, &r);
    const int width = std::min<int>(px(364), r.right - px(32)), height = px(102);
    if (width < px(180))
        return;
    SetWindowRgn(filePanel, CreateRoundRectRgn(0, 0, width + 1, height + 1, px(20), px(20)), FALSE);
    SetWindowPos(filePanel, HWND_TOP, r.right - px(16) - width, r.bottom - px(16) - height, width, height,
                 SWP_SHOWWINDOW | SWP_NOACTIVATE);
    InvalidateRect(filePanel, nullptr, FALSE);
}
void dismissFiles() {
    hideFiles = 0;
    filesShown = {};
    ShowWindow(filePanel, SW_HIDE);
}
void drawFiles(Graphics &g, int width) {
    auto &card = filesShown;
    g.Clear(Color(Surface));
    const DWORD color = card.active ? accent : card.failed ? Red : Green;
    label(g, card.title, 16, 9, width - 90, 26, card.failed ? Red : Light, 14, true);
    roundRect(g, Hover, width - 63, 10, 50, 25, 6);
    label(g, card.active ? L"取消" : L"关闭", width - 63, 10, 50, 25, Light, 12, false, true);
    label(g, card.detail, 16, 39, width - 80, 25, Muted, 12);
    if (card.active || card.percent == 100)
        label(g, std::to_wstring(card.percent) + L"%", width - 62, 39, 50, 25, color, 13, true, true);
    roundRect(g, Line, 16, 76, width - 32, 6, 3);
    if (card.percent > 0)
        roundRect(g, color, 16, 76, std::max(6, (width - 32) * card.percent / 100), 6, 3);
}

LRESULT CALLBACK filesProc(HWND hwnd, UINT m, WPARAM wp, LPARAM lp) {
    RECT r{};
    GetClientRect(hwnd, &r);
    if (m == WM_PAINT) {
        paint(hwnd, r.bottom, drawFiles);
        return 0;
    }
    if (m == WM_MOUSEACTIVATE)
        return MA_NOACTIVATE;
    if (m == WM_LBUTTONDOWN) {
        const int x = dip(GET_X_LPARAM(lp)), y = dip(GET_Y_LPARAM(lp));
        if (x >= dip(r.right) - 67 && y >= 6 && y <= 39) {
            if (filesShown.active)
                emit({19});
            else
                dismissFiles();
        }
        return 0;
    }
    if (m == WM_MOUSEMOVE)
        leaveImage();
    return DefWindowProcW(hwnd, m, wp, lp);
}

// area includes the scrolled-out part of a zoomed image; bounds excludes
// borders, the title and scroll bars. Use the same mapping as mouse input.
bool dropPoint(POINT pt, int &x, int &y) {
    RECT bounds;
    GetClientRect(viewport, &bounds);
    OffsetRect(&bounds, 0, top());
    if (!PtInRect(&bounds, pt) || !PtInRect(&area, pt))
        return false;
    x = int((pt.x - area.left) * 65535LL / std::max(1L, area.right - area.left - 1));
    y = int((pt.y - area.top) * 65535LL / std::max(1L, area.bottom - area.top - 1));
    return true;
}

bool draggingOutside(POINT p) {
    RECT client{};
    GetClientRect(window, &client);
    return fileDrags && clipboardKeys && inputMode == Owner && dragCandidate && mouseGate.buttons == 2 &&
           GetCapture() == window && !PtInRect(&client, p) &&
           (abs(p.x - leftPress.x) >= px(5) || abs(p.y - leftPress.y) >= px(5));
}

void dropFiles(HDROP drop) {
    POINT pt{};
    int x, y;
    if (DragQueryPoint(drop, &pt) && dropPoint(pt, x, y)) {
        if (allow && inputMode == Owner && clipboardKeys) {
            auto names = fileNames(drop);
            std::lock_guard guard(fileLock);
            pendingDrop = std::move(names);
            dropTicket = dropTicket == INT_MAX ? 1 : dropTicket + 1;
            emit({18, dropTicket, selected, x, y});
        } else {
            clipboardNotice = L"文件拖放需要控制权和双方开启剪贴板共享";
            clipboardUntil = GetTickCount64() + 2600;
            reveal();
            positionDock();
        }
    }
    DragFinish(drop);
}
