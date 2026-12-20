// User application setup and LocalService side of the console channel.
#include "session_service.hpp"
#include <shellapi.h>
#include <mutex>
namespace {
using namespace machine;
std::mutex channelLock;
Handle channel;
std::atomic<bool> manualEnd{false}, networkStop{false};
using NetworkMain = int (*)();
NetworkMain serveNetwork;
SERVICE_STATUS_HANDLE networkControl;
DWORD WINAPI networkChanged(DWORD code, DWORD, LPVOID, LPVOID) {
    if (code == SERVICE_CONTROL_STOP || code == SERVICE_CONTROL_SHUTDOWN) {
        networkStop = true;
        SERVICE_STATUS s{};
        s.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
        s.dwCurrentState = SERVICE_STOP_PENDING;
        s.dwWaitHint = 25000;
        SetServiceStatus(networkControl, &s);
        return NO_ERROR;
    }
    return code == SERVICE_CONTROL_INTERROGATE ? NO_ERROR : ERROR_CALL_NOT_IMPLEMENTED;
}
void WINAPI networkMain(DWORD, LPWSTR *) {
    networkControl = RegisterServiceCtrlHandlerExW(Access, networkChanged, nullptr);
    if (!networkControl)
        return;
    SERVICE_STATUS status{};
    status.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    status.dwCurrentState = SERVICE_START_PENDING;
    status.dwWaitHint = 12000;
    status.dwCheckPoint = 1;
    if (!SetServiceStatus(networkControl, &status))
        return;
    const int result = serveNetwork();
    status.dwWaitHint = status.dwCheckPoint = 0;
    status.dwControlsAccepted = 0;
    status.dwCurrentState = SERVICE_STOPPED;
    status.dwWin32ExitCode = result ? ERROR_INVALID_DATA : NO_ERROR;
    SetServiceStatus(networkControl, &status);
}
int exchangeConsole(const Request &request, BYTE *out, DWORD capacity) {
    int size = -1;
    if (channel && machine::write(channel.get(), request.data(), sizeof(request)) &&
        machine::read(channel.get(), &size, sizeof(size))) {
        if (size == -2)
            manualEnd = true;
        if (size >= 0 && DWORD(size) <= capacity && machine::read(channel.get(), out, size))
            return size;
    }
    channel.reset();
    return -1;
}
} // namespace

extern "C" int win_network_dispatch(NetworkMain run) {
    if (currentUser() != L"S-1-5-19")
        return 1;
    serveNetwork = run;
    SERVICE_TABLE_ENTRYW table[] = {{const_cast<LPWSTR>(Access), networkMain}, {nullptr, nullptr}};
    return StartServiceCtrlDispatcherW(table) ? 0 : 1;
}
extern "C" bool win_network_live() { return !networkStop; }
extern "C" bool win_network_ready() {
    SERVICE_STATUS status{};
    status.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    status.dwCurrentState = SERVICE_RUNNING;
    status.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
    return SetServiceStatus(networkControl, &status) != FALSE;
}
extern "C" HANDLE win_reserve_request() {
    auto sd = security(L"D:P(A;;GA;;;SY)(A;;GA;;;OW)(A;;0x00100000;;;LS)");
    if (!sd)
        return nullptr;
    SECURITY_ATTRIBUTES sa{sizeof(sa), sd.get(), FALSE};
    return CreateEventW(&sa, TRUE, TRUE, Yield);
}
extern "C" bool win_request_pending() {
    Handle h(OpenEventW(SYNCHRONIZE, FALSE, Yield));
    return h && WaitForSingleObject(h.get(), 0) == WAIT_OBJECT_0;
}
extern "C" void win_release_request(HANDLE h) { CloseHandle(h); }
extern "C" int win_service_status(const wchar_t *hash) {
    auto broker = machine::open(Service, SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS);
    if (!broker)
        return GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST ? 0 : -1;
    const auto user = currentUser(), cmd = command(broker.get());
    if (user.empty() || cmd.find(L"\" --service " + user + L" ") == std::wstring::npos)
        return 3;
    if (!cmd.ends_with(std::wstring(L" ") + hash))
        return 4;
    auto network = machine::open(Access, SERVICE_QUERY_STATUS);
    return pid(broker.get()) && pid(network.get()) ? 1 : 2;
}
extern "C" int win_service_setup(const wchar_t *path, const wchar_t *args) {
    const auto user = currentUser();
    if (user.empty())
        return -1;
    const auto params = std::wstring(args) + L" " + user;
    SHELLEXECUTEINFOW info{sizeof(info)};
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = L"runas";
    info.lpFile = path;
    info.lpParameters = params.c_str();
    info.nShow = SW_HIDE;
    if (!ShellExecuteExW(&info))
        return GetLastError() == ERROR_CANCELLED ? -2 : -1;
    Handle process(info.hProcess);
    DWORD code;
    if (!process || WaitForSingleObject(process.get(), 60000) != WAIT_OBJECT_0 ||
        !GetExitCodeProcess(process.get(), &code))
        return -1;
    return int(code);
}
extern "C" bool win_console_open(unsigned peer) {
    std::lock_guard guard(channelLock);
    manualEnd = false;
    auto network = machine::open(Access, SERVICE_QUERY_STATUS);
    if (pid(network.get()) != GetCurrentProcessId())
        return false;
    for (int i = 0; i < 90 && !networkStop; ++i) {
        const DWORD expected = agentPid();
        if (expected && WaitNamedPipeW(Channel, 50)) {
            Handle h(CreateFileW(Channel, FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE, 0, nullptr,
                                 OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                                 nullptr));
            DWORD actual = 0;
            if (h.get() != INVALID_HANDLE_VALUE && GetNamedPipeServerProcessId(h.get(), &actual) &&
                actual == expected && actual == agentPid()) {
                channel = std::move(h);
                if (exchangeConsole({Begin, static_cast<int>(peer)}, nullptr, 0) == 0)
                    return true;
            }
        }
        Sleep(40);
    }
    return false;
}
extern "C" int win_console_call(const int *fields, BYTE *out, DWORD capacity) {
    std::lock_guard guard(channelLock);
    Request command;
    std::copy_n(fields, command.size(), command.begin());
    return exchangeConsole(command, out, capacity);
}
extern "C" bool win_console_live() {
    std::lock_guard guard(channelLock);
    return !networkStop && channel && PeekNamedPipe(channel.get(), nullptr, 0, nullptr, nullptr, nullptr);
}
extern "C" bool win_console_stopped() { return manualEnd; }
extern "C" void win_console_close() {
    std::lock_guard guard(channelLock);
    channel.reset();
}
