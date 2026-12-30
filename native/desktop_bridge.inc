// One optional interactive client. Only bounded local messages cross this pipe.
// TCP connections and the listener stay in MiniRemoteAccess for their lifetime.
namespace {
using namespace machine;
constexpr auto DesktopBridge = L"\\\\.\\pipe\\MiniRemote.Desktop.v2";
constexpr DWORD MaxMessage = 128 * 1024;
Handle bridge;
DWORD bridgeSession;
bool bridgeAttached;

Handle createBridge(PCWSTR path, const std::wstring &owner, const std::wstring &service) {
    if (!owner.starts_with(L"S-1-") || owner.find_first_not_of(L"S-0123456789") != std::wstring::npos ||
        service.empty())
        return {};
    auto sd = security(L"D:P(A;;GA;;;SY)(A;;GA;;;" + service + L")(A;;0x00120183;;;" + owner + L")");
    if (!sd)
        return {};
    SECURITY_ATTRIBUTES sa{sizeof(sa), sd.get(), FALSE};
    Handle h(CreateNamedPipeW(path, PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                              PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_NOWAIT |
                                  PIPE_REJECT_REMOTE_CLIENTS,
                              1, 24 * MaxMessage, 24 * MaxMessage, 100, &sa));
    if (h.get() == INVALID_HANDLE_VALUE)
        return {};
    return h;
}
Handle bridgeClient(PCWSTR path, DWORD expected) {
    Handle h(CreateFileW(path, FILE_READ_DATA | FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE, 0,
                         nullptr, OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr));
    DWORD pid = 0, mode = PIPE_READMODE_MESSAGE | PIPE_NOWAIT;
    if (!expected || h.get() == INVALID_HANDLE_VALUE ||
        !GetNamedPipeServerProcessId(h.get(), &pid) || pid != expected ||
        !SetNamedPipeHandleState(h.get(), &mode, nullptr, nullptr))
        return {};
    return h;
}
}
extern "C" void win_bridge_close() {
    bridge.reset();
    bridgeAttached = false;
    bridgeSession = 0;
}
extern "C" bool win_bridge_attach() {
    auto svc = machine::open(Access, SERVICE_QUERY_STATUS);
    if (!svc)
        return false;
    DWORD expected = pid(svc.get());
    for (int i = 0; expected && i < 60; ++i) {
        auto client = bridgeClient(DesktopBridge, expected);
        if (client && pid(svc.get()) == expected) {
            bridge = std::move(client);
            return true;
        }
        Sleep(40);
    }
    return false;
}
// Return the verified interactive session. The agent independently checks the
// input desktop before admitting any grant that requires this session.
extern "C" int win_bridge_poll() {
    if (!bridge) {
        auto svc = machine::open(Service, SERVICE_QUERY_CONFIG);
        if (!svc)
            return -1;
        const auto cmd = command(svc.get());
        auto start = cmd.find(L" --service ");
        if (start == std::wstring::npos)
            return -1;
        start += 11;
        bridge = createBridge(DesktopBridge, cmd.substr(start, cmd.find(L' ', start) - start), serviceSid());
        if (!bridge)
            return -1;
    }
    if (!bridgeAttached) {
        if (!ConnectNamedPipe(bridge.get(), nullptr)) {
            const DWORD error = GetLastError();
            if (error == ERROR_PIPE_LISTENING)
                return 0;
            if (error != ERROR_PIPE_CONNECTED)
                return -1;
        }
        if (!GetNamedPipeClientSessionId(bridge.get(), &bridgeSession) || !bridgeSession)
            return -1;
        bridgeAttached = true;
    }
    DWORD available = 0;
    if (bridgeSession != WTSGetActiveConsoleSessionId() ||
        !PeekNamedPipe(bridge.get(), nullptr, 0, nullptr, &available, nullptr))
        return -1;
    return int(bridgeSession);
}
extern "C" int win_bridge_read(BYTE *buffer, DWORD capacity) {
    DWORD n = 0;
    if (!bridge || !PeekNamedPipe(bridge.get(), nullptr, 0, nullptr, nullptr, &n))
        return -1;
    if (!n)
        return 0;
    DWORD got = 0;
    if (n > MaxMessage || n > capacity || !ReadFile(bridge.get(), buffer, n, &got, nullptr) || got != n)
        return -1;
    return int(n);
}
extern "C" bool win_bridge_write(const BYTE *buffer, DWORD size) {
    return bridge && size && size <= MaxMessage && machine::write(bridge.get(), buffer, size);
}
