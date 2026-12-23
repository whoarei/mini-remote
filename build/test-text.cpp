// Validate the Win32 input and clipboard adapter without emitting any live
// input, reading the system clipboard, or modifying its contents.
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#include <cassert>
#include <vector>
#include <string>
static std::vector<INPUT> captured;
static HGLOBAL fakeClip;
static UINT captureKeys(UINT count, INPUT *events, int size) {
    assert(size == sizeof(INPUT));
    captured.assign(events, events + count);
    return count;
}
static BOOL openTestClipboard(HWND) { return TRUE; }
static BOOL emptyTestClipboard() {
    if (fakeClip)
        GlobalFree(fakeClip);
    fakeClip = nullptr;
    return TRUE;
}
static HANDLE writeTestClipboard(UINT fmt, HANDLE data) {
    assert(fmt == CF_UNICODETEXT);
    fakeClip = (HGLOBAL)data;
    return data;
}
static HANDLE readTestClipboard(UINT fmt) {
    assert(fmt == CF_UNICODETEXT);
    return fakeClip;
}
static DWORD testCursorFlags = CURSOR_SUPPRESSED;
static BOOL readTestCursor(CURSORINFO *info) {
    assert(info->cbSize == sizeof(*info));
    info->flags = testCursorFlags;
    info->hCursor = nullptr;
    return TRUE;
}
static POINT testPosition{};
static BOOL setTestPosition(int x, int y) {
    testPosition = {x,y};
    return TRUE;
}
#define GetCursorInfo readTestCursor
#define SetCursorPos setTestPosition
#define SendInput captureKeys
#define OpenClipboard openTestClipboard
#define GetClipboardData readTestClipboard
#define SetClipboardData writeTestClipboard
#define EmptyClipboard emptyTestClipboard
#define CloseClipboard() TRUE
#include "../native/windows_host.cpp"

int main() {
    BYTE sample[24+128*128*4]{};
    assert(cursor_capture::sample(sample,~0ULL) >= 20);
    int kind = 0;
    memcpy(&kind,sample+8,4);
    assert(kind == 32512);
    int left = GetSystemMetrics(SM_XVIRTUALSCREEN), top = GetSystemMetrics(SM_YVIRTUALSCREEN);
    int width = GetSystemMetrics(SM_CXVIRTUALSCREEN), height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    assert(win_inject(0,0,false,left,top+height-1));
    assert(captured.size()==1 && captured[0].type==INPUT_MOUSE);
    const auto &move = captured[0].mi;
    assert(move.dwFlags == (MOUSEEVENTF_MOVE|MOUSEEVENTF_ABSOLUTE|MOUSEEVENTF_VIRTUALDESK));
    assert(move.dx*static_cast<long long>(width)/65536 == 0);
    assert(move.dy*static_cast<long long>(height)/65536 == height-1);
    testCursorFlags = 0;
    assert(cursor_capture::sample(sample,~0ULL)==20);
    memcpy(&kind,sample+8,4);
    assert(kind == 0);
    captured.clear();
    assert(win_inject(0,0,false,13,21));
    assert(captured.empty() && testPosition.x==13 && testPosition.y==21);
    std::wstring text = L"中文 ✓ \U0001F30D";
    assert(win_unicode(text.c_str(), text.size()));
    assert(captured.size() == 2 * text.size());
    for (size_t i = 0; i < captured.size(); ++i) {
        auto &ev = captured[i];
        assert(ev.type == INPUT_KEYBOARD && ev.ki.wVk == 0);
        assert(ev.ki.wScan == text[i / 2]);
        assert(ev.ki.dwFlags == (KEYEVENTF_UNICODE | (i % 2 ? KEYEVENTF_KEYUP : 0)));
    }
    assert(win_clip_write(text.c_str(), text.size()));
    wchar_t out[1537]{};
    assert(win_clip_read(out, 2) == 0);
    assert(win_clip_read(out, 1537) == text.size() && text == out);
    assert(!win_unicode(text.c_str(), 1537));
    assert(!win_clip_write(text.c_str(), 1537));
    emptyTestClipboard();
    puts("Unicode packets, surrogate pairs and bounded clipboard roundtrip passed");
}
