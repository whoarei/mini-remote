// Exercise the same pipe framing used for desktop control with synthetic
// data only. No SCM changes, capture or input on this machine.
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#pragma comment(lib, "ws2_32.lib")
#include <cassert>
#include <cstdio>
#include <thread>
#include <atomic>
#include <algorithm>
#include <vector>
#include "../native/session_client.inc"
#include "../native/desktop_route.inc"

// Test the production socket handoff on loopback. Only an accepted socket
// crosses the local pipe. The listening socket is retained across sessions.
static void handoff() {
    WSADATA wsa;
    assert(!WSAStartup(MAKEWORD(2, 2), &wsa));
    const auto name = std::wstring(DesktopRoute) + L".test." + std::to_wstring(GetCurrentProcessId());
    router.reset(CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
        PIPE_TYPE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 65536, 4096, 100, nullptr));
    assert(router.get()!=INVALID_HANDLE_VALUE);
    receiver.reset(CreateFileW(name.c_str(), GENERIC_READ|GENERIC_WRITE,0,nullptr,OPEN_EXISTING,0,nullptr));
    assert(receiver.get()!=INVALID_HANDLE_VALUE);
    routePid=GetCurrentProcessId();
    SOCKET server=socket(AF_INET,SOCK_STREAM,IPPROTO_TCP);
    sockaddr_in a{};
    a.sin_family=AF_INET;
    a.sin_addr.s_addr=htonl(INADDR_LOOPBACK);
    int size=sizeof(a);
    assert(!bind(server,reinterpret_cast<sockaddr*>(&a),size));
    assert(!getsockname(server,reinterpret_cast<sockaddr*>(&a),&size));
    assert(!listen(server,4));
    for(int i=0;i<2;++i){
        SOCKET c=socket(AF_INET,SOCK_STREAM,IPPROTO_TCP);
        assert(!connect(c,reinterpret_cast<sockaddr*>(&a),size));
        SOCKET accepted=accept(server,nullptr,nullptr);
        assert(accepted!=INVALID_SOCKET && win_route_send(accepted));
        closesocket(accepted);
        auto routed=SOCKET(win_route_receive());
        assert(routed && routed!=INVALID_SOCKET);
        DWORD limit=1500;
        setsockopt(routed,SOL_SOCKET,SO_RCVTIMEO,reinterpret_cast<char*>(&limit),sizeof(limit));
        char b;
        assert(send(c,"A",1,0)==1 && recv(routed,&b,1,0)==1 && b=='A');
        closesocket(c);
        closesocket(routed);
    }
    closesocket(server);
    receiver.reset();
    assert(!win_route_poll(1,false));
    router.reset();
    WSACleanup();
}

// Drive the real admission and transition checks with a simulated Windows
// station. Do not touch the developer's input desktop or create a service.
namespace fixture {
DWORD session = 17;
PCWSTR desktop = L"Default";
bool locked = false, signedIn = true, rejectInput = false;
int keys = 0;
HDESK input(DWORD, BOOL, DWORD) { return reinterpret_cast<HDESK>(1); }
BOOL name(HANDLE, int, LPVOID p, DWORD size, LPDWORD) {
    return wcscpy_s(static_cast<wchar_t *>(p), size / 2, desktop) == 0;
}
BOOL info(HANDLE, DWORD id, WTS_INFO_CLASS field, LPWSTR *p, DWORD *size) {
    assert(id == session);
    if (field == WTSUserName) {
        *p = const_cast<LPWSTR>(signedIn ? L"test" : L"");
        *size = 2;
        return TRUE;
    }
    assert(field == WTSSessionInfoEx);
    static WTSINFOEXW flags{};
    flags.Level = 1;
    flags.Data.WTSInfoExLevel1.SessionFlags = locked ? WTS_SESSIONSTATE_LOCK : WTS_SESSIONSTATE_UNLOCK;
    *p = reinterpret_cast<LPWSTR>(&flags);
    *size = sizeof(flags);
    return TRUE;
}
} // namespace fixture
#define OpenInputDesktop fixture::input
#define GetUserObjectInformationW fixture::name
#define WTSGetActiveConsoleSessionId() fixture::session
#define WTSQuerySessionInformationW fixture::info
#define WTSFreeMemory(p) ((void)(p))
#define SetThreadDesktop(d) TRUE
#define CloseDesktop(d) TRUE
static bool bindConsoleThread();
static bool win_inject(int, unsigned short, bool, int, int) {
    if (fixture::rejectInput)
        return false;
    ++fixture::keys;
    return true;
}
static bool win_available();
#define win_monitors(out, n) 1
#define win_cursor(x, y) false
#define win_video_start(rect, fps, bps) false
#define win_frame(out, size) -1
#define win_video_stop() ((void)0)
#define win_bar_update(i, on) ((void)0)
#define win_bar(i, address, callback, watch) true
static void selectVideo(int) {}
#include "../native/console_agent.inc"
static bool win_available() { return defaultDesktop(); }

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
    assert(bindConsoleThread()); // pre-login console
    for (int i = 1; i <= 16; ++i)
        assert(handleRequest({AddPeer, i, 1}, nullptr, encoding) == 0);
    assert(handleRequest({AddPeer, 17, 1}, nullptr, encoding) == -1);
    assert(handleRequest({AddPeer, 2, 1}, nullptr, encoding) == -1);
    endByUser(4);
    unsigned id = 0;
    assert(handleRequest({PollDisconnect}, reinterpret_cast<BYTE*>(&id), encoding) == 4 && id == 4);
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
    fixture::locked = true;
    fixture::desktop = L"Winlogon";
    assert(!defaultDesktop());
    selected.clear();
    assert(bindConsoleThread());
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
        for (int op : {Begin, Monitors, Input, Frame, EndVideo}) {
            assert(machine::read(pipe.get(), request.data(), sizeof(request)));
            assert(request[0] == op);
            int n = op == Monitors ? 20 : op == Frame ? 128 * 1024 : op == EndVideo ? -2 : 0;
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
    assert(exchangeConsole({Begin, 0x0a000001}, nullptr, 0) == 0);
    assert(win_console_live());
    std::vector<BYTE> out(128 * 1024);
    assert(exchangeConsole({Monitors}, out.data(), 20) == 20);
    assert(exchangeConsole({Input, 2, 1, 1}, nullptr, 0) == InputRejected);
    assert(win_console_live() && !win_console_stopped());
    assert(exchangeConsole({Frame}, out.data(), DWORD(out.size())) == int(out.size()));
    assert(out.front() == 0x67 && out.back() == 0x67);
    assert(exchangeConsole({EndVideo}, nullptr, 0) < 0);
    assert(win_console_stopped());
    assert(!win_console_live());
    peer.join();
}
// Exercise the elevated reconfiguration sequence with no SCM or registry
// side effects. Both the broker and listener command lines must match.
namespace configTest {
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

int main() {
    _set_error_mode(_OUT_TO_STDERR);
    if (!agentToken())
        return 1;
    Request stream = {StartVideo, -1920, 0, 3840, 1080, 3840, 1080, 30, 16};
    assert(validVideo(stream));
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
    handoff();
    pairPipe();
    transitions();
    puts("Socket handoff, 16-member console, service reconfiguration, machine input bounds, local-only channel, frame transfer and manual stop passed");
}
