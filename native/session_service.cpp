// Machine broker and one-shot console agent. This binary has no network or
// WebView dependencies. It never accepts a path, session ID or token via IPC.
#define MR_DESKTOP_AGENT
static bool bindConsoleThread();
#include "windows_host.cpp"
#include "session_service.hpp"
#include <shellapi.h>
#include <shlobj.h>
#include <bcrypt.h>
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
bool advertiseAgent(DWORD value) {
    return RegSetKeyValueW(HKEY_LOCAL_MACHINE, Root, L"DesktopPid", REG_DWORD, &value, sizeof(value)) ==
           ERROR_SUCCESS;
}

// Use only our service's own primary token, never a session user's token.
// The agent has no enabled admin privileges and is confined to a kill-on-close job.
Handle launchAgent(DWORD session, HANDLE job) {
    const auto dir = imageDir();
    if (dir.empty() || !session || session == 0xffffffff || session != WTSGetActiveConsoleSessionId())
        return {};
    const auto exe = dir + Program;
    HANDLE raw;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &raw))
        return {};
    Handle original(raw);
    if (!DuplicateTokenEx(original.get(),
                          TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_SESSIONID,
                          nullptr, SecurityImpersonation, TokenPrimary, &raw))
        return {};
    Handle scoped(raw);
    if (!SetTokenInformation(raw, TokenSessionId, &session, sizeof(session)))
        return {};
    if (!CreateRestrictedToken(scoped.get(), DISABLE_MAX_PRIVILEGE, 0, nullptr, 0, nullptr, 0, nullptr,
                               &raw))
        return {};
    Handle limited(raw);
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    // Default may not exist at boot. The agent independently verifies the
    // actual input desktop again when an authenticated controller arrives.
    wchar_t desktop[] = L"WinSta0\\Default", login[] = L"WinSta0\\Winlogon";
    si.lpDesktop = lockedOrSigningIn(session) ? login : desktop;
    PROCESS_INFORMATION pi{};
    auto cmd = L"\"" + exe + L"\" --desktop";
    if (!CreateProcessAsUserW(limited.get(), exe.c_str(), cmd.data(), nullptr, nullptr, FALSE,
                              CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT, nullptr, dir.c_str(), &si,
                              &pi))
        return {};
    Handle process(pi.hProcess), thread(pi.hThread);
    if (!AssignProcessToJobObject(job, pi.hProcess) || !advertiseAgent(pi.dwProcessId) ||
        ResumeThread(pi.hThread) == DWORD(-1)) {
        TerminateProcess(pi.hProcess, 1);
        advertiseAgent(0);
        return {};
    }
    return process;
}

void WINAPI serviceMain(DWORD, LPWSTR *) {
    Handle signal(CreateEventW(nullptr, FALSE, FALSE, nullptr)), job(CreateJobObjectW(nullptr, nullptr));
    wake = signal.get();
    control = RegisterServiceCtrlHandlerExW(Service, notify, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    if (!control || !wake || !job ||
        !SetInformationJobObject(job.get(), JobObjectExtendedLimitInformation, &limits, sizeof(limits)))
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
        auto child = launchAgent(session, job.get());
        if (!child) {
            WaitForSingleObject(wake, 1000);
            continue;
        }
        HANDLE events[] = {wake, child.get()};
        while (!stopping && !changed && WTSGetActiveConsoleSessionId() == session &&
               WaitForMultipleObjects(2, events, FALSE, 400) == WAIT_TIMEOUT) {
        }
        advertiseAgent(0);
        if (WaitForSingleObject(child.get(), 0) == WAIT_TIMEOUT) {
            TerminateProcess(child.get(), 0);
            WaitForSingleObject(child.get(), 2000);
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
