// The network service keeps the only listening socket. An interactive
// worker may receive connected sockets, never a copy of the listener.
#include <winsock2.h>
namespace {
using namespace machine;
constexpr auto DesktopRoute = L"\\\\.\\pipe\\MiniRemote.Desktop.v1";
Handle router, receiver;
DWORD routePid;
bool routeAttached;
ULONGLONG routeStart;
bool routeServer() {
    auto svc = machine::open(Service, SERVICE_QUERY_CONFIG);
    if (!svc)
        return false;
    const auto cmd = command(svc.get());
    const auto start = cmd.find(L" --service ");
    if (start == std::wstring::npos)
        return false;
    const auto owner = cmd.substr(start + 11, cmd.find(L' ', start + 11) - start - 11);
    if (!owner.starts_with(L"S-1-") || owner.find_first_not_of(L"S-0123456789") != std::wstring::npos)
        return false;
    auto sd = security(L"D:P(A;;GA;;;SY)(A;;GA;;;OW)(A;;0x00120083;;;" + owner + L")");
    if (!sd)
        return false;
    SECURITY_ATTRIBUTES sa{sizeof(sa), sd.get(), FALSE};
    Handle h(CreateNamedPipeW(DesktopRoute, PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                              PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                              1, 65536, 4096, 100, &sa));
    if (h.get() == INVALID_HANDLE_VALUE)
        return false;
    router = std::move(h);
    return true;
}
void detachRoute() {
    if (router)
        DisconnectNamedPipe(router.get());
    routeAttached = false;
    routePid = 0;
}
}
extern "C" int win_route_poll(unsigned ip, bool busy) {
    if (!router && !routeServer())
        return -1;
    if (!routeAttached) {
        if (!ConnectNamedPipe(router.get(), nullptr) && GetLastError() != ERROR_PIPE_CONNECTED) {
            if (GetLastError() == ERROR_NO_DATA)
                detachRoute();
            return 0;
        }
        routeAttached = true;
        routeStart = GetTickCount64();
    }
    DWORD session = 0, pid = 0, count = 0;
    if (busy || !GetNamedPipeClientSessionId(router.get(), &session) ||
        session != WTSGetActiveConsoleSessionId() || !session ||
        !GetNamedPipeClientProcessId(router.get(), &pid) || !pid ||
        !PeekNamedPipe(router.get(), nullptr, 0, nullptr, &count, nullptr)) {
        detachRoute();
        return 0;
    }
    if (!routePid) {
        if (count < sizeof(ip) && GetTickCount64() - routeStart < 1500)
            return 0;
        unsigned requested = 0;
        DWORD n;
        if (count != sizeof(ip) || !ReadFile(router.get(), &requested, sizeof(ip), &n, nullptr) ||
            n != sizeof(ip) || requested != ip || !machine::write(router.get(), &ip, sizeof(ip))) {
            detachRoute();
            return 0;
        }
        routePid = pid;
    }
    if (pid != routePid) {
        detachRoute();
        return 0;
    }
    return 1;
}
extern "C" bool win_route_send(SOCKET socket) {
    WSAPROTOCOL_INFOW info{};
    if (!routePid || WSADuplicateSocketW(socket, routePid, &info) ||
        !machine::write(router.get(), &info, sizeof(info))) {
        detachRoute();
        return false;
    }
    return true;
}
extern "C" bool win_route_attach(unsigned ip) {
    auto svc = machine::open(Access, SERVICE_QUERY_STATUS);
    if (!svc)
        return false;
    for (int i = 0; i < 60; ++i) {
        Handle h(CreateFileW(DesktopRoute, FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE, 0, nullptr,
                             OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr));
        if (h.get() == INVALID_HANDLE_VALUE) {
            Sleep(40);
            continue;
        }
        DWORD server = 0;
        if (!GetNamedPipeServerProcessId(h.get(), &server) || !server || machine::pid(svc.get()) != server ||
            !machine::write(h.get(), &ip, sizeof(ip)))
            return false;
        for (int j = 0; j < 120; ++j) {
            DWORD count = 0;
            if (!PeekNamedPipe(h.get(), nullptr, 0, nullptr, &count, nullptr))
                break;
            if (count >= sizeof(ip)) {
                unsigned reply;
                if (!machine::read(h.get(), &reply, sizeof(reply)) || reply != ip)
                    return false;
                receiver = std::move(h);
                return true;
            }
            Sleep(20);
        }
        return false;
    }
    return false;
}
extern "C" intptr_t win_route_receive() {
    DWORD count = 0;
    if (!receiver || !PeekNamedPipe(receiver.get(), nullptr, 0, nullptr, &count, nullptr))
        return -1;
    WSAPROTOCOL_INFOW info{};
    if (count < sizeof(info))
        return 0;
    if (!machine::read(receiver.get(), &info, sizeof(info)))
        return -1;
    return intptr_t(WSASocketW(FROM_PROTOCOL_INFO, FROM_PROTOCOL_INFO, FROM_PROTOCOL_INFO, &info,
                               0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT));
}
