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
#define SendInput captureKeys
#define OpenClipboard openTestClipboard
#define GetClipboardData readTestClipboard
#define SetClipboardData writeTestClipboard
#define EmptyClipboard emptyTestClipboard
#define CloseClipboard() TRUE
#include "../native/windows_host.cpp"

int main() {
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
