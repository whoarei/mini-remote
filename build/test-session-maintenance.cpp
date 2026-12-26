// Real Windows files, sharing modes, inheritance and renames. Substitute SCM,
// registry, policy, reboot queue and firewall operations. No elevation needed.
#define NOMINMAX
#include <windows.h>
#include <aclapi.h>
#include <shlobj.h>
#include <cassert>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <thread>
#include <vector>

// Override all service calls, including overloads found through Win32 argument types.
#define OpenSCManagerW mockOpenSCManagerW
#define CloseServiceHandle mockCloseServiceHandle
#define OpenServiceW mockOpenServiceW
#define QueryServiceConfigW mockQueryServiceConfigW
#define QueryServiceStatusEx mockQueryServiceStatusEx
#define CreateServiceW mockCreateServiceW
#define ChangeServiceConfig2W mockChangeServiceConfig2W
#define QueryServiceStatus mockQueryServiceStatus
#define ControlService mockControlService
#define DeleteService mockDeleteService
#define OpenProcess mockOpenProcess
#define WaitForSingleObject mockWaitForSingleObject
#define MoveFileExW mockMoveFileExW

namespace machine {
struct Entry {
    std::wstring line;
    bool running = false;
};
Entry testBroker, listener;
DWORD queryError = 0;
int testManager;
SC_HANDLE handle(void *p) { return reinterpret_cast<SC_HANDLE>(p); }
Entry &entry(SC_HANDLE h) {
    assert(h == handle(&testBroker) || h == handle(&listener));
    return *reinterpret_cast<Entry *>(h);
}
SC_HANDLE OpenSCManagerW(PCWSTR, PCWSTR, DWORD) { return handle(&testManager); }
BOOL CloseServiceHandle(SC_HANDLE) { return TRUE; }
SC_HANDLE OpenServiceW(SC_HANDLE, PCWSTR name, DWORD) {
    auto &s = wcscmp(name, L"MiniRemoteSession") ? listener : testBroker;
    if (queryError || s.line.empty()) {
        SetLastError(queryError ? queryError : ERROR_SERVICE_DOES_NOT_EXIST);
        return nullptr;
    }
    return handle(&s);
}
BOOL QueryServiceConfigW(SC_HANDLE h, QUERY_SERVICE_CONFIGW *q, DWORD, DWORD *) {
    q->lpBinaryPathName = entry(h).line.data();
    return TRUE;
}
BOOL QueryServiceStatusEx(SC_HANDLE h, SC_STATUS_TYPE, BYTE *data, DWORD, DWORD *) {
    auto &status = *reinterpret_cast<SERVICE_STATUS_PROCESS *>(data);
    status.dwCurrentState = entry(h).running ? SERVICE_RUNNING : SERVICE_STOPPED;
    status.dwProcessId = entry(h).running ? 10 : 0;
    return TRUE;
}
} // namespace machine

#include "../native/session_registration.hpp"
namespace fixture {
using namespace machine;
using machine::OpenSCManagerW;
using machine::QueryServiceStatusEx;
namespace fs = std::filesystem;
std::wstring testBase, root, testOwner, testAccount, lastEvent;
const std::wstring testHash(64, L'a'), DllHash(64, L'b');
std::vector<std::wstring> deferred;
bool failStop, failStart, failStage, blockedMove, ruleOwner, firewallOn;
bool reparse;
unsigned waits = 0;
std::wstring imageDir() { return root; }
std::wstring currentUser() { return testAccount; }
std::wstring self() { return testBase + L"\\setup.exe"; }
bool ownsAccessRules(const std::wstring &) { return ruleOwner; }
void setupEvent(PCWSTR action, PCWSTR, DWORD, int = 0) { lastEvent = action; }
bool trustedPrincipal(PSID s) {
    return IsWellKnownSid(s, WinBuiltinAdministratorsSid) || IsWellKnownSid(s, WinLocalSystemSid) ||
           sid(s) == testOwner;
}
bool payload(const std::wstring &, std::vector<BYTE> &bytes, DWORD) {
    bytes = {42};
    return true;
}
bool digestOk(const std::vector<BYTE> &, const std::wstring &) { return true; }
bool storePolicy(std::vector<BYTE> &, const std::wstring &) { return true; }
bool firewall(const std::wstring &, bool enable) {
    firewallOn = enable;
    return true;
}
bool stage(const std::wstring &path, const std::vector<BYTE> &) {
    assert(path == root + Program || path == root + Worker || path == root + Library);
    assert(!fs::exists(path));
    if (failStage && path == root + Worker)
        return false;
    return bool(std::ofstream(fs::path(path)) << "fresh");
}
SC_HANDLE CreateServiceW(SC_HANDLE, PCWSTR name, PCWSTR, DWORD, DWORD, DWORD, DWORD, PCWSTR line, ...) {
    auto &s = wcscmp(name, Service) ? listener : testBroker;
    assert(s.line.empty());
    s.line = line;
    return handle(&s);
}
BOOL ChangeServiceConfig2W(SC_HANDLE, DWORD, void *) { return TRUE; }
void retryOnFailure(SC_HANDLE) {}
bool start(SC_HANDLE h, PCWSTR = Worker) {
    if (failStart && h == handle(&listener))
        return false;
    entry(h).running = true;
    return true;
}
bool desktopReady() { return testBroker.running; }
BOOL QueryServiceStatus(SC_HANDLE h, SERVICE_STATUS *s) {
    s->dwCurrentState = entry(h).running ? SERVICE_RUNNING : SERVICE_STOPPED;
    return TRUE;
}
BOOL ControlService(SC_HANDLE h, DWORD cmd, SERVICE_STATUS *) {
    assert(cmd == SERVICE_CONTROL_STOP);
    if (failStop && h == handle(&testBroker)) {
        SetLastError(ERROR_ACCESS_DENIED);
        return FALSE;
    }
    entry(h).running = false;
    return TRUE;
}
BOOL DeleteService(SC_HANDLE h) {
    assert(!entry(h).running);
    entry(h) = {};
    return TRUE;
}
DWORD agentPid() { return 11; }
HANDLE OpenProcess(DWORD rights, BOOL, DWORD id) {
    assert(rights == SYNCHRONIZE && (id == 10 || id == 11));
    return CreateEventW(nullptr, TRUE, TRUE, nullptr);
}
DWORD WaitForSingleObject(HANDLE h, DWORD ms) {
    ++waits;
    return ::WaitForSingleObjectEx(h, ms, FALSE);
}
BOOL MoveFileExW(PCWSTR from, PCWSTR to, DWORD flags) {
    assert(!to && flags == MOVEFILE_DELAY_UNTIL_REBOOT &&
           std::wstring(from).starts_with(root + L".old-{"));
    deferred.emplace_back(from);
    return TRUE;
}
BOOL MoveFileW(PCWSTR a, PCWSTR b) {
    if (blockedMove) {
        SetLastError(ERROR_SHARING_VIOLATION);
        return FALSE;
    }
    return ::MoveFileW(a, b);
}
BOOL fileInfo(HANDLE file, BY_HANDLE_FILE_INFORMATION *info) {
    if (!::GetFileInformationByHandle(file, info))
        return FALSE;
    if (reparse)
        info->dwFileAttributes |= FILE_ATTRIBUTE_REPARSE_POINT;
    return TRUE;
}
#include "../native/session_stop.inc"
#define GetFileInformationByHandle fileInfo
#include "../native/session_files.inc"
#undef GetFileInformationByHandle
#include "../native/session_lifecycle.inc"

int status() {
    const Registration r(SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG);
    return registrationStatus(r, root, testAccount, testHash);
}
std::string readFile(const std::wstring &path) {
    std::ifstream input{fs::path(path)};
    std::string text;
    input >> text;
    return text;
}
void failClosed() {
    assert(status() == 5);
    assert(install(testHash, testHash) == UnsafeFolder);
    assert(!firewallOn && status() == 5 && readFile(root + Program) == "old");
}
void run() {
    testOwner = machine::currentUser();
    testAccount = testOwner;
    assert(!testOwner.empty());
    GUID id{};
    wchar_t text[40]{};
    assert(CoCreateGuid(&id) == S_OK && StringFromGUID2(id, text, ARRAYSIZE(text)));
    testBase = (fs::temp_directory_path() / (std::wstring(L"mr-maintenance-") + text)).wstring();
    root = testBase + L"\\MiniRemoteSession";
    auto acl = security(L"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;" + testOwner + L")");
    SECURITY_ATTRIBUTES sa{sizeof(sa), acl.get(), FALSE};
    assert(acl && CreateDirectoryW(testBase.c_str(), &sa));
    assert(status() == 0 && cleanupFolder(root) == 0);
    assert(install(testHash, testHash) == 0 && status() == 1 && firewallOn);
    assert(install(testHash, testHash) == 6);
    testAccount = L"other";
    assert(status() == 3 && uninstall() == 6 && firewallOn);
    testAccount = testOwner;
    const auto correct = listener.line;
    listener.line = L"C:\\other.exe";
    assert(status() == -1 && uninstall() == 6);
    listener.line = correct;
    failStop = true;
    assert(uninstall() == 7 && status() == 2 && firewallOn && fs::exists(root + Worker));
    failStop = false;
    assert(uninstall() == 0 && !firewallOn && !fs::exists(root));
    assert(waits >= 3);
    puts(
        "Services: clean install, competing registration, ownership, stop failure, process waits passed");

    // Match the field report: only an old MiniRemoteSession.exe is left.
    assert(CreateDirectoryW(root.c_str(), nullptr));
    std::ofstream(fs::path(root + Program)) << "old";
    assert(status() == 5);
    for (DWORD code : {ERROR_ACCESS_DENIED, ERROR_SERVICE_MARKED_FOR_DELETE}) {
        queryError = code;
        assert(status() == -1 && install(testHash, testHash) == 6 && uninstall() == 6);
        assert(readFile(root + Program) == "old");
    }
    queryError = 0;
    reparse = true;
    failClosed();
    reparse = false;
    blockedMove = true;
    assert(install(testHash, testHash) == FolderBusy && readFile(root + Program) == "old");
    blockedMove = false;
    for (auto flag : {&failStage, &failStart}) {
        *flag = true;
        assert(install(testHash, testHash) == 5 && lastEvent == L"restored");
        assert(status() == 5 && !firewallOn && readFile(root + Program) == "old");
        assert(!fs::exists(root + Worker) && !fs::exists(root + Library));
        *flag = false;
    }
    std::ofstream(fs::path(root + L"\\personal.txt")) << "user";
    failClosed();
    assert(readFile(root + L"\\personal.txt") == "user" &&
           DeleteFileW((root + L"\\personal.txt").c_str()));
    assert(CreateDirectoryW((root + Library).c_str(), nullptr));
    failClosed();
    assert(RemoveDirectoryW((root + Library).c_str()));
    assert(CreateHardLinkW((root + Library).c_str(), (root + Program).c_str(), nullptr));
    failClosed();
    assert(DeleteFileW((root + Library).c_str()));
    auto wide = security(L"D:P(A;;FA;;;WD)");
    PACL untrusted{};
    BOOL present{}, inherited{};
    assert(GetSecurityDescriptorDacl(wide.get(), &present, &untrusted, &inherited) && present);
    PSID user{};
    assert(ConvertStringSidToSidW(testOwner.c_str(), &user));
    assert(!protectedFilesAcl(user, untrusted) && !protectedFilesAcl(user, nullptr));
    LocalFree(user);
    assert(install(testHash, testHash) == 0 && status() == 1);
    for (auto name : {Program, Worker, Library})
        assert(readFile(root + name) == "fresh");
    puts("Files: 0.26.1 residue, sharing violation, rollback, unknown entries, hardlinks, ACLs passed");

    // Release the real deny-delete handle after the old SCM has stopped.
    Handle lock(::CreateFileW((root + Program).c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                              OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr));
    assert(lock.get() != INVALID_HANDLE_VALUE);
    std::thread release([&] {
        ::Sleep(320);
        lock.reset();
    });
    assert(uninstall() == 0 && status() == 0 && deferred.empty());
    release.join();
    // Keep the file locked for the full retry window. No reboot request
    // may name the live path even if the directory cannot be moved.
    assert(install(testHash, testHash) == 0);
    lock.reset(::CreateFileW((root + Program).c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                             OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr));
    assert(lock.get() != INVALID_HANDLE_VALUE);
    blockedMove = true;
    const auto begin = GetTickCount64();
    assert(uninstall() == FolderBusy && status() == 5);
    assert(GetTickCount64() >= begin + 10000 && deferred.empty());
    lock.reset();
    blockedMove = false;
    puts("Locked for ten seconds: live path preserved, no deferred deletion, retrying installation");
    for (int i = 0; i < 3; ++i) {
        assert(install(testHash, testHash) == 0 && status() == 1);
        if (i == 0)
            listener = {};
        if (i == 1) {
            testBroker = {};
            assert(uninstall() == 6 && status() == 6);
            ruleOwner = true;
        }
        assert(status() == (i < 2 ? 6 : 1) && install(testHash, testHash) == 6);
        assert(uninstall() == 0 && status() == 0);
    }
    assert(CreateDirectoryW(root.c_str(), nullptr));
    std::ofstream(fs::path(root + Program)) << "old";
    std::wstring saved;
    assert(isolateFolder(root, saved) == 0 && !deferIsolated(root, root));
    assert(install(testHash, testHash) == 0);
    assert(deferIsolated(root, saved) && deferred.size() == 2);
    assert(deferred.front() == saved + Program && deferred.back() == saved);
    assert(eraseComponents(saved) && readFile(root + Program) == "fresh");
    assert(uninstall() == 0 && RemoveDirectoryW(testBase.c_str()));
    puts(
        "Cleanup: real file lock, both partial states, repeated reinstall, isolated reboot queue passed");
}
} // namespace fixture
int main() {
    _set_error_mode(_OUT_TO_STDERR);
    fixture::run();
}
