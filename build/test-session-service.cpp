// Exercise the same pipe framing used for desktop control with synthetic
// data only. No SCM changes, capture or input on this machine.
#define NOMINMAX
#include <winsock2.h>
#include <ws2tcpip.h>
#include <mstcpip.h>
#include <windows.h>
#include <cassert>
#include <cstdio>
#include <thread>
#include <atomic>
#include <algorithm>
#include <vector>
#include "../native/session_client.inc"
#include "../native/desktop_bridge.inc"

// Run the ordinary user side in a second process. Neither endpoint can
// rely on handles or globals from the other process.
static int waitMessage(std::vector<BYTE> &buf) {
    for (int tries = 0; tries < 500; ++tries) {
        const int n = win_bridge_read(buf.data(), DWORD(buf.size()));
        if (n)
            return n;
        Sleep(10);
    }
    return 0;
}
static std::wstring testPipe(DWORD pid) {
    return std::wstring(DesktopBridge) + L".test." + std::to_wstring(pid);
}
static int desktopClient(DWORD server) {
    bridge = bridgeClient(testPipe(server).c_str(), server);
    assert(bridge);
    std::vector<BYTE> payload(MaxMessage, 17), result(MaxMessage);
    assert(win_bridge_write(payload.data(), MaxMessage));
    assert(win_bridge_write(payload.data(), 7));
    assert(waitMessage(result) == int(MaxMessage) && result == payload);
    win_bridge_close();
    return 0;
}
static void desktopBridge() {
    const auto pid = GetCurrentProcessId();
    const auto name = testPipe(pid);
    const auto owner = currentUser();
    assert(!createBridge(name.c_str(), L"invalid", owner));
    wchar_t exe[32768]{};
    assert(GetModuleFileNameW(nullptr, exe, ARRAYSIZE(exe)));
    for (int cycle = 0; cycle < 3; ++cycle) {
        bridge = createBridge(name.c_str(), owner, L"S-1-5-19");
        assert(bridge && !createBridge(name.c_str(), owner, L"S-1-5-19"));
        auto args = L"\"" + std::wstring(exe) + L"\" --desktop-test " + std::to_wstring(pid);
        STARTUPINFOW start{};
        start.cb = sizeof(start);
        PROCESS_INFORMATION child{};
        assert(CreateProcessW(exe, args.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr, nullptr,
                              &start, &child));
        Handle process(child.hProcess), thread(child.hThread);
        for (int tries = 0; tries < 500; ++tries) {
            if (ConnectNamedPipe(bridge.get(), nullptr) || GetLastError() == ERROR_PIPE_CONNECTED)
                break;
            Sleep(10);
        }
        DWORD peer = 0;
        assert(GetNamedPipeClientProcessId(bridge.get(), &peer) && peer == child.dwProcessId);
        std::vector<BYTE> payload(MaxMessage, 17), result(MaxMessage);
        assert(waitMessage(result) == int(MaxMessage) && result == payload);
        assert(waitMessage(result) == 7);
        assert(!win_bridge_write(payload.data(), MaxMessage + 1));
        assert(win_bridge_write(payload.data(), MaxMessage));
        assert(WaitForSingleObject(process.get(), 6000) == WAIT_OBJECT_0);
        DWORD code;
        assert(GetExitCodeProcess(process.get(), &code) && !code);
        assert(win_bridge_read(result.data(), MaxMessage) < 0);
        win_bridge_close();
    }
    bridge = createBridge(name.c_str(), owner, L"S-1-5-19");
    assert(bridge && !bridgeClient(name.c_str(), pid + 1));
    win_bridge_close();
}

// Drive the real admission and transition checks with a simulated Windows
// station. Do not touch the developer's input desktop or create a service.
namespace fixture {
DWORD session = 17, currentSession = 17;
USHORT protocol = 0;
BOOL processSession(DWORD, DWORD *id) {
    *id = currentSession;
    return currentSession != 0xffffffff;
}
PCWSTR desktop = L"Default";
bool locked = false, signedIn = true, rejectInput = false;
bool unreadable = false, truncated = false, unknown = false;
WTS_CONNECTSTATE_CLASS connection = WTSActive;
bool owner = true;
int keys = 0;
std::atomic<DWORD> desktopAccess{0};
std::vector<std::wstring> failures;
HANDLE registerLog(PCWSTR server, PCWSTR source) {
    assert(!server && !wcscmp(source, machine::Service));
    return reinterpret_cast<HANDLE>(1);
}
BOOL writeLog(HANDLE source, WORD type, WORD, DWORD id, PSID, WORD count, DWORD bytes,
              PCWSTR *lines, void *) {
    assert(source && type == EVENTLOG_ERROR_TYPE && id == 1001 && count == 1 && !bytes);
    failures.emplace_back(lines[0]);
    return TRUE;
}
bool allowPlayback = true;
HDESK input(DWORD, BOOL, DWORD access) {
    desktopAccess = access;
    if (!allowPlayback && (access & DESKTOP_JOURNALPLAYBACK)) {
        SetLastError(ERROR_ACCESS_DENIED);
        return nullptr;
    }
    return reinterpret_cast<HDESK>(1);
}
BOOL name(HANDLE, int, LPVOID p, DWORD size, LPDWORD) {
    return wcscpy_s(static_cast<wchar_t *>(p), size / 2, desktop) == 0;
}
BOOL info(HANDLE, DWORD id, WTS_INFO_CLASS field, LPWSTR *p, DWORD *size) {
    assert(id == session || id == WTS_CURRENT_SESSION);
    if (unreadable)
        return FALSE;
    if (field == WTSClientProtocolType) {
        *p = reinterpret_cast<LPWSTR>(&protocol);
        *size = truncated ? 1 : sizeof(protocol);
        return TRUE;
    }
    if (field == WTSConnectState) {
        *p = reinterpret_cast<LPWSTR>(&connection);
        *size = sizeof(connection);
        return TRUE;
    }
    if (field == WTSUserName || field == WTSDomainName) {
        *p = const_cast<LPWSTR>(field == WTSDomainName ? L"LAB" : signedIn ? L"test" : L"");
        *size = 2;
        return TRUE;
    }
    assert(field == WTSSessionInfoEx);
    static WTSINFOEXW flags{};
    flags.Level = 1;
    auto &state = flags.Data.WTSInfoExLevel1;
    state.SessionId = session;
    state.SessionState = connection;
    state.SessionFlags = unknown ? -1 : locked ? WTS_SESSIONSTATE_LOCK : WTS_SESSIONSTATE_UNLOCK;
    *p = reinterpret_cast<LPWSTR>(&flags);
    *size = truncated ? sizeof(DWORD) : sizeof(flags);
    return TRUE;
}
BOOL lookup(PCWSTR, PCWSTR account, PSID value, DWORD *size, PWSTR, DWORD *, SID_NAME_USE *type) {
    assert(!wcscmp(account, L"LAB\\test"));
    *type = SidTypeUser;
    return CreateWellKnownSid(WinLocalSystemSid, nullptr, value, size);
}
bool installed(const std::wstring &sid) { return owner && sid == L"S-1-5-18"; }
} // namespace fixture
#define OpenInputDesktop fixture::input
#define GetUserObjectInformationW fixture::name
#define WTSGetActiveConsoleSessionId() fixture::session
#define WTSQuerySessionInformationW fixture::info
#define WTSFreeMemory(p) ((void)(p))
#define LookupAccountNameW fixture::lookup
#define installedOwner fixture::installed
#define SetThreadDesktop(d) TRUE
#define CloseDesktop(d) TRUE
#include "../native/session_lock.hpp"
namespace trayTest {
#define ProcessIdToSessionId fixture::processSession
#include "../native/interactive_desktop.inc"
#undef ProcessIdToSessionId
void test() {
    assert(win_desktop_unlocked());
    fixture::protocol = 2;
    assert(win_session_protocol() == 0); // A console always needs registration.
    fixture::currentSession = 18;
    assert(win_session_protocol() == 2);
    fixture::unreadable = true;
    assert(win_session_protocol() == -1);
    fixture::unreadable = false;
    fixture::truncated = true;
    assert(win_session_protocol() == -1);
    fixture::truncated = false;
    fixture::protocol = 0;
    assert(win_session_protocol() == -1);
    fixture::currentSession = 0xffffffff;
    assert(win_session_protocol() == -1);
    fixture::currentSession = fixture::session;
    puts("Upgrade: physical console, RDP, other sessions and failed WTS queries passed");
    // LockApp can leave WTSActive and Default visible to a restarting tray.
    fixture::locked = true;
    assert(defaultDesktop() && !activeSession() && !win_desktop_unlocked());
    fixture::locked = false;
    fixture::unknown = true;
    assert(!win_desktop_unlocked());
    fixture::unknown = false;
    fixture::unreadable = true;
    assert(!win_desktop_unlocked());
    fixture::unreadable = false;
    fixture::truncated = true;
    assert(!win_desktop_unlocked());
    fixture::truncated = false;
    fixture::connection = WTSDisconnected;
    assert(!win_desktop_unlocked());
    fixture::connection = WTSActive;
    fixture::desktop = L"Winlogon";
    assert(!win_desktop_unlocked());
    fixture::desktop = L"Default";
    assert(win_desktop_unlocked());
    puts("Locked Default, unreadable flags, disconnect, secure desktop and tray recovery passed");
}
} // namespace trayTest
#define RegisterEventSourceW fixture::registerLog
#define ReportEventW fixture::writeLog
#define DeregisterEventSource(source) ((void)0)
#include "../native/agent_diagnostics.inc"
#undef RegisterEventSourceW
#undef ReportEventW
#undef DeregisterEventSource
static bool win_inject(int, unsigned short, bool, int, int) {
    if (fixture::rejectInput)
        return false;
    ++fixture::keys;
    return true;
}
static bool win_available();
#define win_monitors(out, n) 1
static int win_virtual_output(const int *, int *out) {
    out[0]=3;
    return 40;
}
#define win_cursor(x, y) false
#define win_shell_point(x, y) false
namespace frameTest {
bool enabled = false;
DWORD owner = 0;
machine::Handle entered, release;
int calls = 0, stops = 0;
int frame(BYTE *out, DWORD size) {
    if (!enabled)
        return -1;
    assert(owner == GetCurrentThreadId() && size >= 1024);
    ++calls;
    assert(SetEvent(entered.get()));
    assert(WaitForSingleObject(release.get(), 5000) == WAIT_OBJECT_0);
    std::fill_n(out, 1024, BYTE(0x35));
    return 1024;
}
void stop() {
    if (enabled) {
        assert(owner == GetCurrentThreadId());
        ++stops;
    }
}
} // namespace frameTest
static bool allowDuplication;
static bool win_video_start(const int *, unsigned, unsigned, bool duplicate) {
    allowDuplication = duplicate;
    if (frameTest::enabled) {
        frameTest::owner = GetCurrentThreadId();
        return true;
    }
    return false;
}
static unsigned adjusted;
static bool refreshed;
static void win_video_adjust(unsigned percent, bool refresh) {
    adjusted = percent;
    refreshed = refresh;
}
static void win_frame_times(unsigned *out) {
    const unsigned fields[]{87, 28125, 9250, 1, 84, 3, 11, 0};
    std::copy_n(fields, 8, out);
}
#define win_frame(out, size) frameTest::frame(out, size)
#define win_video_stop() frameTest::stop()
#define win_bar_update(i, on) ((void)0)
#define win_bar(i, address, callback, watch, relayed) true
static unsigned layoutGeneration;
static unsigned win_layout_generation() { return layoutGeneration; }
static unsigned win_bar_priority(uint64_t id) { return id ? 1u : 0u; }
static void selectVideo(int) {}
#include "../native/console_agent.inc"
#undef installedOwner
#undef LookupAccountNameW
static bool win_available() { return defaultDesktop(); }

// Stall a synthetic frame until both button transitions have made it
// through the same pipe. A serialized implementation would deadlock here.
static void inputDuringCapture(bool transition) {
    using namespace frameTest;
    selected.clear();
    consoleId = fixture::session;
    fixture::desktop = L"Default";
    fixture::rejectInput = false;
    manualEnd = false;
    enabled = true;
    calls = stops = 0;
    entered.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
    release.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
    assert(entered && release);
    const auto name = std::wstring(machine::Channel) + L".capture." + std::to_wstring(GetCurrentProcessId());
    Handle server(CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                                   PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1,
                                   4096, 4096, 100, nullptr));
    assert(server.get() != INVALID_HANDLE_VALUE);
    std::thread peer([pipe = std::move(server)] {
        assert(ConnectNamedPipe(pipe.get(), nullptr) || GetLastError() == ERROR_PIPE_CONNECTED);
        Request begin{};
        assert(machine::read(pipe.get(), begin.data(), sizeof(begin)));
        assert(begin[0] == Begin && bindConsoleThread());
        assert(serveConsole(pipe.get(), begin[2], currentUser()) == 0);
    });
    channel.reset(CreateFileW(name.c_str(), FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE, 0, nullptr,
                              OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr));
    assert(channel.get() != INVALID_HANDLE_VALUE && beginConsole(0x0a000001));
    assert(consoleFeatures == ConsoleFeatures && frameReady);
    const Request start{StartVideo, 0, 0, 1920, 1080, 1920, 1080, 60, 16, 1};
    assert(win_console_call(start.data(), nullptr, 0) == 0);
    std::thread video([transition] {
        const Request frame{Frame, 100, 0, 0, 0, 0, 0, 0, 0, 1};
        BYTE bytes[1024]{};
        const int length = win_console_call(frame.data(), bytes, sizeof(bytes));
        if (transition) {
            assert(length == -1 && !bytes[0] && !bytes[1023]);
        } else {
            assert(length == sizeof(bytes) && bytes[0] == 0x35 && bytes[1023] == 0x35);
        }
    });
    assert(WaitForSingleObject(entered.get(), 5000) == WAIT_OBJECT_0);
    const int before = fixture::keys;
    for (int down : {1, 0}) {
        const Request button{Input, 2, 1, down};
        assert(win_console_live() && win_console_call(button.data(), nullptr, 0) == 0);
    }
    assert(fixture::keys == before + 2 && !downButtons[1]);
    if (transition)
        fixture::desktop = L"Winlogon";
    assert(SetEvent(release.get()));
    video.join();
    if (transition) {
        assert(!win_console_live());
    } else {
        const Request stop{EndVideo, 0, 0, 0, 0, 0, 0, 0, 0, 1};
        assert(win_console_call(stop.data(), nullptr, 0) == 0);
    }
    win_console_close();
    peer.join();
    assert(frameTest::calls == 1 && frameTest::stops == 1);
    fixture::keys = before;
    enabled = false;
    entered.reset();
    release.reset();
    selected.clear();
    fixture::desktop = L"Winlogon";
    selected = fixture::desktop;
    ConsoleVideo legacy;
    assert(!legacy.start(currentUser()));
    assert(legacy.call({PollFrame}) == -1);
    selected.clear();
    fixture::desktop = L"Default";
    manualEnd = false;
    puts(transition ? "Desktop transition rejected the pending frame" :
                      "Console input completed during a blocked frame, with one owner and one stop");
}

static void frameRouting() {
    using namespace frameTest;
    selected = L"Default";
    fixture::desktop = L"Default";
    consoleId = fixture::session;
    calls = stops = 0;
    enabled = true;
    entered.reset(CreateEventW(nullptr, TRUE, FALSE, nullptr));
    release.reset(CreateEventW(nullptr, TRUE, TRUE, nullptr));
    const Request start{StartVideo, 0, 0, 1920, 1080, 1920, 1080, 60, 16, 1};
    const Request frame{Frame, 100, 0, 0, 0, 0, 0, 0, 0, 1};
    Request deferred = frame;
    deferred[3] = 1;
    Request poll{PollFrame};
    {
        // An existing notification must never be reused. The synchronous
        // path stays usable and doesn't signal the unrelated object.
        Handle other(CreateEventW(nullptr, TRUE, FALSE, frameEvent(GetCurrentProcessId()).c_str()));
        assert(other && GetLastError() != ERROR_ALREADY_EXISTS);
        ConsoleVideo legacy;
        assert(!legacy.start(currentUser()));
        assert(legacy.call(start) == 0 && legacy.call(frame) == 1024);
        assert(WaitForSingleObject(other.get(), 0) == WAIT_TIMEOUT);
    }
    {
        ConsoleVideo media;
        assert(media.start(currentUser()));
        assert(media.call(start) == 0);
        // The listener can still select synchronous operation if opening
        // the notification failed, even after successful negotiation.
        assert(media.call(frame) == 1024);
        assert(media.call(deferred) == FramePending);
        assert(media.call(deferred) == -1);
        assert(media.call(poll) == -1); // Wrong view.
        poll[9] = 1;
        assert(media.call(poll) == 1024);
        assert(media.call(poll) == -1); // No second delivery.
    }
    assert(calls == 3 && stops == 2);
    enabled = false;
    selected.clear();
    entered.reset();
    release.reset();
    puts("Console synchronous fallback, view checks and single frame delivery passed");
}

// Run the real launch sequence with private kernel jobs and inert events
// instead of agent processes. No service, registry or session is modified.
namespace launchTest {
DWORD published = 0;
int terminated = 0, resumed = 0;
enum class Fail { None, Token, Create, Assign, Publish, Resume };
Fail fail = Fail::None;
std::wstring imageDir() { return L"C:\\fixture"; }
DWORD createAgentToken(DWORD session, Handle &) {
    assert(session == fixture::session);
    return fail == Fail::Token ? ERROR_PRIVILEGE_NOT_HELD : ERROR_SUCCESS;
}
bool lockedOrSigningIn(DWORD session) { return session == 2; }
BOOL create(HANDLE, PCWSTR, PWSTR, void *, void *, BOOL inherit, DWORD flags, void *, PCWSTR,
            STARTUPINFOW *si, PROCESS_INFORMATION *pi) {
    assert(!inherit && (flags & CREATE_SUSPENDED));
    assert(!wcscmp(si->lpDesktop, fixture::session == 2 ? L"WinSta0\\Winlogon" : L"WinSta0\\Default"));
    if (fail == Fail::Create) {
        SetLastError(ERROR_FILE_NOT_FOUND);
        return FALSE;
    }
    pi->hProcess = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    pi->hThread = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    pi->dwProcessId = 101;
    return TRUE;
}
BOOL assign(HANDLE job, HANDLE) {
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION info{};
    assert(QueryInformationJobObject(job, JobObjectExtendedLimitInformation, &info, sizeof(info), nullptr));
    const auto &limits = info.BasicLimitInformation;
    assert(limits.ActiveProcessLimit == 1);
    assert(limits.LimitFlags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS);
    assert(limits.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
    if (fail == Fail::Assign) {
        SetLastError(ERROR_ACCESS_DENIED);
        return FALSE;
    }
    return TRUE;
}
LSTATUS advertiseAgent(DWORD value) {
    SetLastError(ERROR_GEN_FAILURE); // must not overwrite a saved failure
    if (value && fail == Fail::Publish)
        return ERROR_WRITE_FAULT;
    published = value;
    return ERROR_SUCCESS;
}
DWORD resume(HANDLE) {
    assert(published == 101);
    if (fail == Fail::Resume) {
        SetLastError(ERROR_INVALID_HANDLE);
        return DWORD(-1);
    }
    ++resumed;
    return 1;
}
#define CreateProcessAsUserW create
#define AssignProcessToJobObject assign
#define ResumeThread resume
#define TerminateProcess(process, code) (++terminated)
#include "../native/session_launch.inc"
#undef TerminateProcess
#undef ResumeThread
#undef AssignProcessToJobObject
#undef CreateProcessAsUserW
void test() {
    fixture::session = 2;
    auto login = launchAgent(2);
    assert(login.process && login.job && published == 101);
    fixture::session = 1;
    assert(!launchAgent(2).process);
    auto user = launchAgent(1);
    assert(user.process && user.job && user.job.get() != login.job.get());
    auto next = launchAgent(1);
    assert(next.process && next.job && next.job.get() != user.job.get());
    published = 0;
    auto check = [](Fail which, PCWSTR stage, DWORD error, int kills) {
        fail = which;
        const auto before = fixture::failures.size();
        auto child = launchAgent(1);
        assert(!child.process && !child.job && !published && resumed == 3 && terminated == kills);
        assert(fixture::failures.size() == before + 1);
        assert(fixture::failures.back() == std::wstring(L"agent_start_failed stage=") + stage +
            L" win32=" + std::to_wstring(error) + L" session=1");
    };
    check(Fail::Token, L"agent_token", ERROR_PRIVILEGE_NOT_HELD, 0);
    check(Fail::Create, L"create_process", ERROR_FILE_NOT_FOUND, 0);
    check(Fail::Assign, L"assign_job", ERROR_ACCESS_DENIED, 1);
    check(Fail::Publish, L"publish_pid", ERROR_WRITE_FAULT, 2);
    check(Fail::Resume, L"resume_thread", ERROR_INVALID_HANDLE, 3);
    const auto reports = fixture::failures.size();
    assert(!launchAgent(1).process && terminated == 4 && fixture::failures.size() == reports);
    puts("Fresh jobs across console 2 -> 1, job limits, launch cleanup and error reporting passed");
}
} // namespace launchTest

// Exercise the real Windows access check on a private copy of this process's
// token. Missing TOKEN_ADJUST_DEFAULT fails with ERROR_ACCESS_DENIED (5)
// before Windows checks whether the caller holds the system service privilege.
static bool agentToken() {
    DWORD session;
    if (!ProcessIdToSessionId(GetCurrentProcessId(), &session))
        return false;
    Handle token;
    const DWORD error = createAgentToken(session, token);
    if (error == ERROR_PRIVILEGE_NOT_HELD) {
        puts("Agent token handle passed access checks (ordinary account, no SeTcbPrivilege)");
        return !token;
    }
    if (error != ERROR_SUCCESS) {
        fprintf(stderr, "Console agent token creation failed: Win32 error %lu\n", error);
        return false;
    }
    DWORD actual, size;
    return token && GetTokenInformation(token.get(), TokenSessionId, &actual, sizeof(actual), &size) &&
           actual == session;
}

static void transitions() {
    consoleId = fixture::session;
    bool encoding = false;
    Request input = {Input, 1, 28, 1};
    fixture::desktop = L"Winlogon";
    assert(!bindConsoleThread()); // UAC on an unlocked desktop
    fixture::signedIn = false;
    fixture::allowPlayback = false;
    assert(!bindConsoleThread() && selected.empty()); // no unusable control session
    assert(fixture::failures.back() == L"agent_start_failed stage=open_desktop win32=5 session=17");
    fixture::allowPlayback = true;
    assert(bindConsoleThread()); // pre-login console
    assert(fixture::desktopAccess & DESKTOP_JOURNALPLAYBACK);
    assert(bindIndicatorThread() && !(fixture::desktopAccess & DESKTOP_JOURNALPLAYBACK));
    assert(defaultDesktop() && fixture::desktopAccess == DESKTOP_READOBJECTS);
    DWORD station[2]{};
    auto checkStation = [&](DWORD expected) {
        assert(handleRequest({InteractiveSession,1}, reinterpret_cast<BYTE*>(station), encoding)==8);
        assert(station[0]==consoleId && station[1]==expected);
    };
    auto checkCapture = [&](bool expected, int view = 1) {
        allowDuplication = !expected;
        Request start{StartVideo, 0, 0, 1920, 1080, 1920, 1080, 30, 16, view};
        assert(handleRequest(start, nullptr, encoding) == -1);
        assert(allowDuplication == expected && !encoding);
    };
    checkStation(1);
    int screenState[10]{};
    auto virtualScreen = [&] {
        return handleRequest({VirtualOutput}, reinterpret_cast<BYTE *>(screenState), encoding);
    };
    assert(virtualScreen() == 0);
    checkCapture(false);
    bool streaming = true;
    handleRequest({Frame, 60, 1}, nullptr, streaming);
    assert(adjusted == 60 && refreshed);
    assert(handleRequest({Frame, 24, 0}, nullptr, streaming) == -1);
    assert(handleRequest({Frame, 101, 0}, nullptr, streaming) == -1);
    assert(handleRequest({Frame, 50, 2}, nullptr, streaming) == -1);
    assert(adjusted == 60 && refreshed);
    BYTE session[4]{};
    assert(handleRequest({InteractiveSession}, session, encoding) == 0);
    for (int i = 1; i <= 16; ++i)
        assert(handleRequest({AddPeer, i, 1}, nullptr, encoding) == 0);
    unsigned times[3]{};
    bool measuring = false;
    assert(handleRequest({FrameTimes}, reinterpret_cast<BYTE *>(times), measuring) == 0);
    measuring = true;
    assert(handleRequest({FrameTimes}, reinterpret_cast<BYTE *>(times), measuring) == sizeof(times));
    assert(times[0] == 87 && times[1] == 28125 && times[2] == 9250);
    unsigned extended[8]{};
    assert(handleRequest({FrameTimes, 1}, reinterpret_cast<BYTE *>(extended), measuring) == sizeof(extended));
    assert(extended[0] == 87 && extended[3] == 1 && extended[4] == 84 && extended[5] == 3 &&
           extended[6] == 11 && !extended[7]);
    assert(handleRequest({AddPeer, 17, 1}, nullptr, encoding) == -1);
    assert(handleRequest({AddPeer, 2, 1}, nullptr, encoding) == -1);
    layoutGeneration += 2;
    assert(handleRequest({PollDisconnect}, nullptr, encoding) == 0);
    endByUser(4);
    unsigned id = 0;
    assert(handleRequest({PollDisconnect, 1}, reinterpret_cast<BYTE*>(&id), encoding) == 4 && id == 4);
    assert(handleRequest({PollDisconnect, 1}, reinterpret_cast<BYTE*>(&id), encoding) == 4 && id == 0);
    assert(handleRequest({PollDisconnect, 1}, nullptr, encoding) == 0);
    unsigned priority[2]{};
    assert(handleRequest({PollDisconnect, 1, 1, 2}, reinterpret_cast<BYTE*>(priority), encoding) == 8);
    assert(priority[0] == 1 && priority[1] == 0);
    assert(handleRequest({PollDisconnect, 1}, nullptr, encoding) == 0);
    assert(handleRequest({RemovePeer, 4}, nullptr, encoding) == 0);
    assert(handleRequest({AddPeer, 17, 1}, nullptr, encoding) == 0);
    assert(handleRequest({Connected, 3}, nullptr, encoding) == 0);
    fixture::rejectInput = true;
    assert(handleRequest({Input, 1, 0xffff, 1}, nullptr, encoding) == -1);
    assert(handleRequest(input, nullptr, encoding) == InputRejected);
    assert(!downKeys[28]);
    assert(handleRequest({Input, 2, 1, 1}, nullptr, encoding) == InputRejected);
    assert(!downButtons[1]);
    fixture::rejectInput = false;
    assert(handleRequest(input, nullptr, encoding) == 0);
    assert(downKeys[28]);
    fixture::rejectInput = true;
    assert(handleRequest({Input, 1, 28, 0}, nullptr, encoding) == InputRejected);
    assert(downKeys[28]); // failed release is still owned
    fixture::signedIn = true;
    fixture::desktop = L"Default";
    assert(handleRequest(input, nullptr, encoding) == -1);
    fixture::rejectInput = false;
    releaseInput();
    assert(fixture::keys == 1); // no late input after login
    selected.clear();
    assert(bindConsoleThread());
    assert(handleRequest({InteractiveSession}, session, encoding) == 4);
    DWORD actual = 0;
    memcpy(&actual, session, 4);
    assert(actual == consoleId);
    checkStation(2);
    assert(virtualScreen() == 40 && screenState[0] == 3);
    checkCapture(true);
    checkCapture(false, 0);
    fixture::owner = false;
    checkStation(3);
    assert(virtualScreen() == 0);
    checkCapture(false);
    assert(handleRequest({InteractiveSession}, session, encoding) == 0);
    fixture::owner = true;
    fixture::unknown = true;
    checkStation(0);
    checkCapture(false);
    assert(handleRequest({InteractiveSession}, session, encoding) == 0);
    fixture::unknown = false;
    fixture::locked = true;
    checkStation(4); // Default, locked owner, no interactive admission
    assert(virtualScreen() == 0);
    checkCapture(false);
    assert(handleRequest({InteractiveSession}, session, encoding) == 0);
    fixture::desktop = L"Winlogon";
    assert(!defaultDesktop());
    selected.clear();
    assert(bindConsoleThread());
    assert(fixture::desktopAccess & DESKTOP_JOURNALPLAYBACK);
    checkStation(5); // same owner's credential prompt
    checkCapture(false);
    assert(handleRequest({InteractiveSession}, session, encoding) == 0);
    fixture::owner = false;
    checkStation(3);
    fixture::owner = true;
    ++fixture::session;
    assert(!defaultDesktop() && !bindConsoleThread());
    assert(handleRequest(input, nullptr, encoding) < 0 && fixture::keys == 1);
}

static void pairPipe() {
    auto name = std::wstring(machine::Channel) + L".tests." + std::to_wstring(GetCurrentProcessId());
    Handle server(
        CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                         PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1,
                         4096, 4096, 100, nullptr));
    assert(server.get() != INVALID_HANDLE_VALUE);
    std::thread peer([pipe = std::move(server)] {
        assert(ConnectNamedPipe(pipe.get(), nullptr) || GetLastError() == ERROR_PIPE_CONNECTED);
        Request request{};
        int timingCalls = 0;
        for (int op : {Begin, Monitors, Input, Frame, FrameTimes, FrameTimes, FrameTimes, EndVideo}) {
            assert(machine::read(pipe.get(), request.data(), sizeof(request)));
            assert(request[0] == op);
            int n = op == Monitors ? 20 : op == Frame ? 128 * 1024 : op == EndVideo ? -2 : 0;
            if (op == Begin)
                assert(request[2] == ConsoleFeatures);
            if (op == FrameTimes) {
                // Old reader, new reader with old agent, then a fully updated pair.
                assert(request[1] == (timingCalls ? 1 : 0));
                n = timingCalls++ == 2 ? 32 : 12;
            }
            if (op == Input)
                n = InputRejected;
            assert(machine::write(pipe.get(), &n, sizeof(n)));
            if (n > 0) {
                std::vector<BYTE> response(n, 0x67);
                assert(machine::write(pipe.get(), response.data(), n));
            }
        }
        FlushFileBuffers(pipe.get());
    });
    channel.reset(CreateFileW(name.c_str(), FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE, 0, nullptr,
                              OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr));
    assert(channel.get() != INVALID_HANDLE_VALUE);
    consoleFeatures = TimingFeature;
    assert(beginConsole(0x0a000001));
    assert(!consoleFeatures); // Older agents return an empty reply to Begin.
    Request timing{FrameTimes};
    BYTE durations[12]{};
    assert(win_console_call(timing.data(), durations, sizeof(durations)) == 0);
    assert(win_console_live());
    std::vector<BYTE> out(128 * 1024);
    assert(exchangeConsole({Monitors}, out.data(), 20) == 20);
    assert(exchangeConsole({Input, 2, 1, 1}, nullptr, 0) == InputRejected);
    assert(win_console_live() && !win_console_stopped());
    assert(exchangeConsole({Frame}, out.data(), DWORD(out.size())) == int(out.size()));
    assert(out.front() == 0x67 && out.back() == 0x67);
    consoleFeatures = TimingFeature;
    assert(win_console_call(timing.data(), durations, sizeof(durations)) == 12);
    assert(durations[0] == 0x67 && durations[11] == 0x67);
    timing[1] = 1;
    BYTE metadata[32]{};
    assert(win_console_call(timing.data(), metadata, sizeof(metadata)) == 12);
    assert(metadata[11] == 0x67 && !metadata[12]);
    assert(win_console_call(timing.data(), metadata, sizeof(metadata)) == 32);
    assert(metadata[12] == 0x67 && metadata[31] == 0x67);
    assert(exchangeConsole({EndVideo}, nullptr, 0) < 0);
    assert(win_console_stopped());
    assert(!win_console_live());
    peer.join();
}
// Exercise the elevated reconfiguration sequence with no SCM or registry
// side effects. Both the broker and listener command lines must match.
namespace configTest {
#include "../native/session_sources.inc"
constexpr auto Program = L"\\MiniRemoteSession.exe";
constexpr auto Worker = L"\\MiniRemoteAccess.exe";
constexpr auto Access = L"MiniRemoteAccess";
constexpr auto Service = L"MiniRemoteSession";
const std::wstring hash(64, L'a');
std::wstring owner, events;
bool stopped, written, started;
std::wstring self() { return L"C:\\staging\\setup.exe"; }
std::wstring imageDir() { return L"C:\\fixture"; }
std::wstring currentUser() { return owner; }
bool payload(const std::wstring &path, std::vector<BYTE> &, DWORD) {
    return path == L"C:\\staging\\policy.bin";
}
bool digestOk(const std::vector<BYTE> &, const std::wstring &digest) { return digest == hash; }
namespace machine {
struct ServiceHandle {
    PCWSTR name;
    PCWSTR get() const { return name; }
    explicit operator bool() const { return true; }
};
ServiceHandle open(PCWSTR name, DWORD rights) {
    assert(!(rights & (SERVICE_CHANGE_CONFIG | DELETE)));
    if (name == Service)
        assert(!(rights & SERVICE_STOP));
    return {name};
}
} // namespace machine
DWORD pid(PCWSTR) { return 12; }
std::wstring command(PCWSTR name) {
    return name == Service ? L"\"C:\\fixture\\MiniRemoteSession.exe\" --service owner " + hash
                           : L"\"C:\\fixture\\MiniRemoteAccess.exe\" --access-service";
}
bool stopService(PCWSTR name) {
    assert(name == Access);
    events += L"S";
    return stopped;
}
bool storePolicy(std::vector<BYTE> &, const std::wstring &account, bool replace) {
    assert(account == L"owner" && replace);
    events += L"W";
    return written;
}
bool start(PCWSTR name) {
    assert(name == Access);
    events += L"R";
    return started;
}
bool firewall(const std::wstring &, bool) {return true;}
#include "../native/session_configure.inc"
void test() {
    assert(selectSources(L"ipv4") && permittedSources == L"0.0.0.0-255.255.255.255");
    assert(selectSources(L"local") && permittedSources == L"LocalSubnet");
    assert(selectSources(L"local,100.64.10.20,203.0.113.7"));
    assert(permittedSources == L"LocalSubnet,100.64.10.20,203.0.113.7");
    for (auto bad : {L"*", L"ipv4,10.0.0.1", L"local,*", L"local,10.0.0.0/8", L"local,0.0.0.0",
                     L"local,127.0.0.1", L"local,224.0.0.1", L"local,255.255.255.255"})
        assert(!selectSources(bad));
    owner = L"other";
    assert(configure(hash, hash) == 6 && events.empty());
    owner = L"owner";
    assert(configure(hash, L"bad digest") == 4 && events.empty());
    assert(configure(std::wstring(64, L'b'), hash) == 6 && events.empty());
    assert(configure(hash, hash) == 12 && events == L"S");
    events.clear();
    stopped = true;
    assert(configure(hash, hash) == 13 && events == L"SWR");
    events.clear();
    written = true;
    assert(configure(hash, hash) == 14 && events == L"SWR");
    events.clear();
    started = true;
    assert(configure(hash, hash) == 0 && events == L"SWR");
}
} // namespace configTest
#include "test-session-upgrade.inc"

int main(int argc, char **argv) {
    _set_error_mode(_OUT_TO_STDERR);
    if (argc == 3 && std::string(argv[1]) == "--desktop-test")
        return desktopClient(std::stoul(argv[2]));
    if (!agentToken())
        return 1;
    Request stream = {StartVideo, -1920, 0, 3840, 1080, 3840, 1080, 30, 16};
    assert(validVideo(stream));
    assert(validVideo({StartVideo,0,0,3840,2160,3840,2160,60,60,1}));
    assert(validVideo({StartVideo,0,0,3840,2160,3840,2160,30,60,1}));
    assert(!validVideo({StartVideo,0,0,3840,2160,3840,2160,60,60,0}));
    assert(!validVideo({StartVideo,0,0,1920,1080,1920,1080,60,60,1}));
    assert(!validVideo({StartVideo,0,0,3840,2160,3840,2160,61,60,1}));
    assert(!validVideo({StartVideo,0,0,3840,2160,3840,2160,60,61,1}));
    for (auto bad : {-1, 1, 3841, 65536, INT_MAX}) {
        stream[5] = bad;
        assert(!validVideo(stream));
    }
    assert(validInput({Input, 1, 0x1c, 1}));
    assert(validInput({Input, 0, 0, 0, -1920, 1024}));
    assert(!validInput({Input, 1, 0xffff, 1}));
    assert(!validInput({Input, 2, 4, 1}));
    assert(!validInput({Input, 1, 1, 9}));
    assert(!validInput({Input, 4, 0, 0}));
    assert(!win_console_open(0x0a000001)); // SCM has not authorized this test process.
    configTest::test();
    upgradeTest::test();
    desktopBridge();
    pairPipe();
    inputDuringCapture(false);
    inputDuringCapture(true);
    frameRouting();
    trayTest::test();
    transitions();
    launchTest::test();
    puts("Local IPC, 16-member console, service reconfiguration, machine input bounds, local-only channel, frame transfer and manual stop passed");
}
