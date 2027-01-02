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
static UINT fakeFormat = 0;
static DWORD fakeSequence = 23;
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
    assert(fmt == CF_UNICODETEXT || fmt == CF_HDROP);
    fakeFormat = fmt;
    fakeClip = (HGLOBAL)data;
    ++fakeSequence;
    return data;
}
static HANDLE readTestClipboard(UINT fmt) {
    assert(fmt == CF_UNICODETEXT || fmt == CF_HDROP);
    return fmt == fakeFormat ? fakeClip : nullptr;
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
#define GetClipboardSequenceNumber() fakeSequence
// Supply both desktop states in-process. The fixture never needs a real
// unlocked console (e.g. when running under a locked CI account).
#define MR_DESKTOP_AGENT
static bool bindIndicatorThread() { return false; }
#include "../native/windows_host.cpp"
namespace {
bool testUnlocked = true;
bool activeSession() { return true; }
bool defaultDesktop() { return testUnlocked; }
}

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
    for (bool paste : {false, true}) {
        assert(win_clip_shortcut(paste) && captured.size() == 4);
        for (size_t i = 0; i < 4; ++i) {
            assert(captured[i].ki.wScan == (i == 0 || i == 3 ? 29 : paste ? 47 : 46));
            assert(captured[i].ki.dwFlags == (KEYEVENTF_SCANCODE | (i >= 2 ? KEYEVENTF_KEYUP : 0)));
        }
    }
    assert(win_clip_sequence() == 23);
    assert(win_clip_write(text.c_str(), text.size()));
    assert(win_clip_sequence() == 24);
    wchar_t out[1537]{};
    assert(win_clip_read(out, 2) == 0);
    assert(win_clip_read(out, 1537) == text.size() && text == out);
    // A newer local copy between the initial check and OpenClipboard wins.
    const uint32_t stale = 23;
    assert(!win_clip_write(L"late", 4, &stale) && win_clip_sequence() == 24);
    assert(win_clip_read(out, 1537) == text.size() && text == out);
    assert(!win_unicode(text.c_str(), 1537));
    assert(!win_clip_write(text.c_str(), 1537));
    const wchar_t files[] = L"C:\\test\\中文 ✓.txt\0C:\\test\\second.bin\0";
    wchar_t paths[256]{};
    assert(!win_file_read(paths, 256));
    assert(!win_file_write(files, std::size(files) - 1, 23, 0));
    assert(win_clip_read(out, 1537) == text.size());
    assert(win_file_write(files, std::size(files) - 1, 24, 0));
    assert(win_file_read(paths, 256) == std::size(files));
    assert(memcmp(paths, files, sizeof(files)) == 0);
    assert(!win_clip_read(out, 1537));
    assert(win_file_read(paths, 1) == SIZE_MAX);
    const uint32_t fresh = 25;
    assert(win_clip_write(L"fresh", 5, &fresh) && win_clip_sequence() == 26);
    assert(win_clip_read(out, 1537) == 5 && std::wstring(out, 5) == L"fresh");
    testUnlocked = false;
    assert(!win_file_read(paths, 256));
    assert(!win_file_write(files, std::size(files) - 1, 25, 0));
    assert(!win_clip_shortcut(false) && !win_clip_shortcut(true));
    assert(!win_clip_write(L"blocked", 7));
    assert(win_clip_read(out, 1537) == 0);
    assert(!win_unicode(text.c_str(), text.size()));
    emptyTestClipboard();
    puts("Unicode packets, surrogate pairs and bounded clipboard roundtrip passed");
}
