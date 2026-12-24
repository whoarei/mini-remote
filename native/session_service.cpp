// Machine broker and one-shot console agent. This binary has no network or
// WebView dependencies. It never accepts a path, session ID or token via IPC.
#define MR_DESKTOP_AGENT
static bool bindIndicatorThread();
#include "windows_host.cpp"
#include "session_service.hpp"
#include <shellapi.h>
#include <shlobj.h>
#include <bcrypt.h>
#include <iphlpapi.h>
#include <mstcpip.h>
#pragma comment(lib, "iphlpapi.lib")
#pragma comment(lib, "ws2_32.lib")
#include "agent_diagnostics.inc"
#include "console_agent.inc"

namespace {
using namespace machine;
std::atomic<bool> stopping{false}, changed{false};
HANDLE wake;
SERVICE_STATUS_HANDLE control;

std::wstring imageDir() {
    PWSTR path = nullptr;
    if (FAILED(SHGetKnownFolderPath(FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, nullptr, &path)))
        return {};
    std::wstring dir = std::wstring(path) + L"\\MiniRemoteSession";
    CoTaskMemFree(path);
    return dir;
}
std::wstring self() {
    wchar_t path[32768];
    DWORD n = GetModuleFileNameW(nullptr, path, ARRAYSIZE(path));
    return n && n < ARRAYSIZE(path) ? std::wstring(path, n) : L"";
}

DWORD WINAPI notify(DWORD code, DWORD event, LPVOID, LPVOID) {
    if (code == SERVICE_CONTROL_STOP || code == SERVICE_CONTROL_SHUTDOWN) {
        stopping = true;
        SetEvent(wake);
    } else if (code == SERVICE_CONTROL_SESSIONCHANGE) {
        if (event == WTS_SESSION_LOGON || event == WTS_SESSION_LOGOFF || event == WTS_SESSION_LOCK ||
            event == WTS_SESSION_UNLOCK || event == WTS_CONSOLE_CONNECT ||
            event == WTS_CONSOLE_DISCONNECT) {
            changed = true;
            SetEvent(wake);
        }
    } else if (code != SERVICE_CONTROL_INTERROGATE)
        return ERROR_CALL_NOT_IMPLEMENTED;
    return NO_ERROR;
}
LSTATUS advertiseAgent(DWORD value) {
    return RegSetKeyValueW(HKEY_LOCAL_MACHINE, Root, L"DesktopPid", REG_DWORD, &value, sizeof(value));
}
#include "session_launch.inc"

void WINAPI serviceMain(DWORD, LPWSTR *) {
    Handle signal(CreateEventW(nullptr, FALSE, FALSE, nullptr));
    wake = signal.get();
    control = RegisterServiceCtrlHandlerExW(Service, notify, nullptr);
    if (!control || !wake)
        return;
    SERVICE_STATUS status{};
    status.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    status.dwCurrentState = SERVICE_RUNNING;
    status.dwControlsAccepted =
        SERVICE_ACCEPT_SESSIONCHANGE | SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
    if (!SetServiceStatus(control, &status))
        return;
    while (!stopping) {
        changed = false;
        const DWORD session = WTSGetActiveConsoleSessionId();
        auto child = launchAgent(session);
        if (!child.process) {
            WaitForSingleObject(wake, 1000);
            continue;
        }
        HANDLE events[] = {wake, child.process.get()};
        while (!stopping && !changed && WTSGetActiveConsoleSessionId() == session &&
               WaitForMultipleObjects(2, events, FALSE, 400) == WAIT_TIMEOUT) {
        }
        advertiseAgent(0);
        if (WaitForSingleObject(child.process.get(), 0) == WAIT_TIMEOUT) {
            TerminateProcess(child.process.get(), 0);
            WaitForSingleObject(child.process.get(), 2000);
        }
        if (!stopping)
            WaitForSingleObject(wake, 160);
    }
    status.dwControlsAccepted = 0;
    status.dwCurrentState = SERVICE_STOPPED;
    SetServiceStatus(control, &status);
}
} // namespace
#include "session_install.inc"

int WINAPI wWinMain(HINSTANCE, HINSTANCE, LPWSTR, int) {
    SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    int count = 0;
    LPWSTR *args = CommandLineToArgvW(GetCommandLineW(), &count);
    if (!args)
        return 1;
    machine::Local storage(args);
    if (count == 6 && machine::currentUser() == args[5] && selectSources(args[4]) && !wcscmp(args[1], L"--install"))
        return install(args[2], args[3]);
    if (count == 6 && !wcscmp(args[1], L"--configure") && machine::currentUser() == args[5] &&
        selectSources(args[4]) && SUCCEEDED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)))
        return configure(args[2], args[3]);
    if (count == 6 && !wcscmp(args[1], L"--upgrade"))
        return machine::currentUser() == args[5] ? upgrade(args[2], args[3], args[4]) : 9;
    if (count == 3 && !wcscmp(args[1], L"--remove"))
        return machine::currentUser() == args[2] ? uninstall() : 9;
    if (count == 2 && !wcscmp(args[1], L"--desktop"))
        return agent();
    if (count != 4 || wcscmp(args[1], L"--service") || machine::currentUser() != L"S-1-5-18")
        return 1;
    SERVICE_TABLE_ENTRYW table[] = {{const_cast<LPWSTR>(machine::Service), serviceMain},
                                    {nullptr, nullptr}};
    return StartServiceCtrlDispatcherW(table) ? 0 : 1;
}
