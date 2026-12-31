#pragma once
#include <windows.h>
#include "video_limits.hpp"
#include <wtsapi32.h>
#include <sddl.h>
#include <memory>
#include <string>
#include <array>

namespace machine {
constexpr auto Service = L"MiniRemoteSession";
constexpr auto Access = L"MiniRemoteAccess";
constexpr auto Root = L"SYSTEM\\CurrentControlSet\\Services\\MiniRemoteSession";
constexpr auto Channel = L"\\\\.\\pipe\\MiniRemote.Console.v2";
constexpr auto Program = L"\\MiniRemoteSession.exe";
constexpr auto Worker = L"\\MiniRemoteAccess.exe";
constexpr auto Library = L"\\datachannel.dll";
constexpr DWORD MaxVideo = video_limits::MaxFrame;

struct Close {
    void operator()(HANDLE h) const {
        if (h != INVALID_HANDLE_VALUE)
            CloseHandle(h);
    }
};
using Handle = std::unique_ptr<void, Close>;
struct CloseService {
    void operator()(SC_HANDLE h) const { CloseServiceHandle(h); }
};
using Sc = std::unique_ptr<std::remove_pointer_t<SC_HANDLE>, CloseService>;
struct Free {
    void operator()(void *p) const { LocalFree(p); }
};
using Local = std::unique_ptr<void, Free>;
inline std::wstring sid(PSID value) {
    LPWSTR text;
    if (!ConvertSidToStringSidW(value, &text))
        return {};
    Local storage(text);
    return text;
}
inline std::wstring currentUser() {
    HANDLE h;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &h))
        return {};
    Handle token(h);
    alignas(TOKEN_USER) BYTE buf[sizeof(TOKEN_USER) + SECURITY_MAX_SID_SIZE];
    DWORD n;
    if (!GetTokenInformation(h, TokenUser, buf, sizeof(buf), &n))
        return {};
    return sid(reinterpret_cast<TOKEN_USER *>(buf)->User.Sid);
}
inline std::wstring serviceSid() {
    BYTE buf[SECURITY_MAX_SID_SIZE];
    wchar_t domain[256];
    SID_NAME_USE type;
    DWORD size = sizeof(buf), n = ARRAYSIZE(domain);
    if (!LookupAccountNameW(nullptr, L"NT SERVICE\\MiniRemoteAccess", buf, &size, domain, &n, &type))
        return {};
    return sid(buf);
}
inline Local security(const std::wstring &acl) {
    PSECURITY_DESCRIPTOR sd = nullptr;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(acl.c_str(), SDDL_REVISION_1, &sd, nullptr))
        return {};
    return Local(sd);
}
inline Sc open(PCWSTR name, DWORD rights) {
    Sc manager(OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT));
    if (!manager)
        return {};
    Sc service(OpenServiceW(manager.get(), name, rights));
    DWORD err = GetLastError();
    manager.reset();
    SetLastError(err);
    return service;
}
inline DWORD pid(SC_HANDLE service) {
    SERVICE_STATUS_PROCESS s{};
    DWORD n;
    if (!service || !QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO, reinterpret_cast<BYTE *>(&s),
                                          sizeof(s), &n))
        return 0;
    return s.dwCurrentState == SERVICE_RUNNING ? s.dwProcessId : 0;
}
inline std::wstring command(SC_HANDLE service) {
    alignas(QUERY_SERVICE_CONFIGW) BYTE buf[8192];
    auto config = reinterpret_cast<QUERY_SERVICE_CONFIGW *>(buf);
    DWORD n;
    if (!service || !QueryServiceConfigW(service, config, sizeof(buf), &n))
        return {};
    return config->lpBinaryPathName;
}
inline bool installedOwner(const std::wstring &account) {
    auto service = open(Service, SERVICE_QUERY_CONFIG);
    return service && !account.empty() &&
           command(service.get()).find(L" --service " + account + L" ") != std::wstring::npos;
}
inline DWORD agentPid() {
    DWORD value = 0, n = sizeof(value);
    return RegGetValueW(HKEY_LOCAL_MACHINE, Root, L"DesktopPid", RRF_RT_REG_DWORD, nullptr, &value, &n) ==
                   ERROR_SUCCESS
               ? value
               : 0;
}
using Request = std::array<int, 10>;
enum Op : int { Begin, Monitors, Cursor, Input, StartVideo, Frame, EndVideo, Connected, AddPeer, RemovePeer, PollDisconnect, InteractiveSession, FrameTimes, PollFrame, VirtualOutput };
inline bool videoCommand(int op) {
    return op == StartVideo || op == Frame || op == FrameTimes || op == EndVideo;
}
constexpr unsigned TimingFeature = 1;
constexpr unsigned AsyncFrameFeature = 2;
constexpr unsigned VirtualOutputFeature = 4;
constexpr unsigned ConsoleFeatures = TimingFeature | AsyncFrameFeature | VirtualOutputFeature;
// A wake hint only. The frame always travels over the verified pipe.
inline std::wstring frameEvent(DWORD pid) {
    return L"Global\\MiniRemote.FrameReady." + std::to_wstring(pid);
}
constexpr int FramePending = -4;
// An Input reply with no payload. The desktop is still authorized and live.
constexpr int InputRejected = -3;
inline bool read(HANDLE h, void *out, DWORD bytes) {
    auto p = static_cast<BYTE *>(out);
    while (bytes) {
        DWORD n = 0;
        if (!ReadFile(h, p, bytes, &n, nullptr) || !n)
            return false;
        p += n;
        bytes -= n;
    }
    return true;
}
inline bool write(HANDLE h, const void *data, DWORD size) {
    DWORD n = 0;
    return !size || (WriteFile(h, data, size, &n, nullptr) && n == size);
}
inline bool validVideo(const Request &r) {
    return r[3] > 0 && r[3] <= 65536 && r[4] > 0 && r[4] <= 32768 && r[5] >= 64 && r[5] <= 3840 &&
           r[6] >= 64 && r[6] <= (r[9] ? 2160 : 1080) && !(r[5] & 1) && !(r[6] & 1) &&
           r[5] <= r[3] && r[6] <= r[4] && r[7] > 0 && r[7] <= (r[9] ? 60 : 30) &&
           ((r[8] > 0 && r[8] <= 30) || (r[8] == 60 && r[5] == 3840 && r[6] == 2160)) &&
           r[1] >= -65536 && r[1] <= 65536 && r[2] >= -32768 && r[2] <= 32768;
}
inline bool validInput(const Request &r) {
    const int code = r[2];
    if (r[3] != 0 && r[3] != 1)
        return false;
    if (r[1] == 0)
        return code == 0 && r[4] >= -65536 && r[4] <= 65536 && r[5] >= -32768 && r[5] <= 32768;
    if (r[1] == 1)
        return (code >= 1 && code <= 83) || (code >= 86 && code <= 88) || code == 0x11c ||
               code == 0x11d || code == 0x135 || code == 0x137 || code == 0x138 ||
               (code >= 0x147 && code <= 0x153) || (code >= 0x15b && code <= 0x15d);
    return (r[1] == 2 && code >= 1 && code <= 3) || (r[1] == 3 && code >= 4 && code <= 7);
}
} // namespace machine
