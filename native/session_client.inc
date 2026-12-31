// User application setup and LocalService side of the console channel.
#include "session_registration.hpp"
#include <shellapi.h>
#include <mutex>
namespace {
using namespace machine;
// Only one video operation may be outstanding across all views. Control
// calls need just the pipe lock, including while an encoder is working.
std::mutex videoLock, channelLock;
std::shared_ptr<void> frameReady;
uint64_t channelGeneration = 0;
Handle channel;
unsigned consoleFeatures = 0;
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
        if (request[0] == Input && size == InputRejected)
            return InputRejected;
        if (request[0] == Frame && request[3] == 1 && size == FramePending && frameReady)
            return FramePending;
        if (size >= 0 && DWORD(size) <= capacity && machine::read(channel.get(), out, size))
            return size;
    }
    channel.reset();
    frameReady.reset();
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
extern "C" int win_service_status(const wchar_t *hash) {
    const Registration services(SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS);
    return registrationStatus(services, imageDir(), currentUser(), hash);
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
    // Two SCM stops, process exit, cleanup retries and a failed-start rollback.
    if (!process || WaitForSingleObject(process.get(), 150000) != WAIT_OBJECT_0 ||
        !GetExitCodeProcess(process.get(), &code))
        return -1;
    return int(code);
}
static bool beginConsole(unsigned peer) {
    ++channelGeneration;
    frameReady.reset();
    consoleFeatures = 0;
    const int size = exchangeConsole({Begin, static_cast<int>(peer), ConsoleFeatures},
                                     reinterpret_cast<BYTE *>(&consoleFeatures), sizeof(consoleFeatures));
    if (size != 0 && size != int(sizeof(consoleFeatures)))
        return false;
    DWORD server = 0;
    if ((consoleFeatures & AsyncFrameFeature) && GetNamedPipeServerProcessId(channel.get(), &server)) {
        if (auto h = OpenEventW(SYNCHRONIZE, FALSE, frameEvent(server).c_str()))
            frameReady.reset(h, Close{});
    }
    return true;
}
static bool openConsole(unsigned peer, int attempts) {
    std::lock_guard guard(channelLock);
    manualEnd = false;
    auto network = machine::open(Access, SERVICE_QUERY_STATUS);
    if (pid(network.get()) != GetCurrentProcessId())
        return false;
    for (int i = 0; i < attempts && !networkStop; ++i) {
        const DWORD expected = agentPid();
        if (expected && WaitNamedPipeW(Channel, 50)) {
            Handle h(CreateFileW(Channel, FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE, 0, nullptr,
                                 OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                                 nullptr));
            DWORD actual = 0;
            if (h.get() != INVALID_HANDLE_VALUE && GetNamedPipeServerProcessId(h.get(), &actual) &&
                actual == expected && actual == agentPid()) {
                channel = std::move(h);
                if (beginConsole(peer))
                    return true;
            }
        }
        if (i + 1 < attempts)
            Sleep(40);
    }
    return false;
}
extern "C" bool win_console_open(unsigned peer) { return openConsole(peer, 90); }
extern "C" bool win_console_retry(unsigned peer) { return openConsole(peer, 1); }
extern "C" int win_console_call(const int *fields, BYTE *out, DWORD capacity) {
    Request command;
    std::copy_n(fields, command.size(), command.begin());
    std::unique_lock video(videoLock, std::defer_lock);
    if (videoCommand(command[0]))
        video.lock();
    std::unique_lock guard(channelLock);
    if (command[0] == VirtualOutput && !(consoleFeatures & VirtualOutputFeature))
        return 0;
    if (command[0] == FrameTimes && !(consoleFeatures & TimingFeature))
        return 0;
    if (command[0] == Frame)
        command[3] = frameReady ? 1 : 0;
    const int result = exchangeConsole(command, out, capacity);
    if (result != FramePending)
        return result;

    const auto generation = channelGeneration;
    const auto signal = frameReady;
    guard.unlock();
    // A missing notification only falls back to waiting on the pipe. A
    // notification alone never authorizes a frame or a desktop transition.
    WaitForSingleObject(signal.get(), 100);
    guard.lock();
    if (!channel || generation != channelGeneration || networkStop)
        return -1;
    Request poll{PollFrame};
    poll[9] = command[9];
    return exchangeConsole(poll, out, capacity);
}
extern "C" bool win_console_async_frames() {
    std::lock_guard guard(channelLock);
    return channel && frameReady;
}
extern "C" bool win_console_live() {
    std::lock_guard guard(channelLock);
    return !networkStop && channel && PeekNamedPipe(channel.get(), nullptr, 0, nullptr, nullptr, nullptr);
}
extern "C" bool win_console_stopped() { return manualEnd; }
extern "C" void win_console_close() {
    std::lock_guard guard(channelLock);
    channel.reset();
    frameReady.reset();
}
