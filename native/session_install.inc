// Elevated setup. Install fresh byte streams into a new Program Files directory.
// Do not copy an owner, ACL, junction, alternate stream or user-specified path.
#include <wincrypt.h>
#include <winver.h>
#include <netfw.h>
#include <aclapi.h>
#pragma comment(lib, "crypt32.lib")
#pragma comment(lib, "version.lib")
#pragma comment(lib, "oleaut32.lib")
#pragma comment(lib, "uuid.lib")
#pragma comment(lib, "mfplat.lib")
#pragma comment(lib, "mf.lib")
#pragma comment(lib, "mfuuid.lib")
#pragma comment(lib, "wmcodecdspuuid.lib")
#pragma comment(lib, "gdi32.lib")
#pragma comment(lib, "gdiplus.lib")

namespace {
using namespace machine;
constexpr auto ConfigRoot = L"SYSTEM\\CurrentControlSet\\Services\\MiniRemoteAccess";
// Component names and stages are constants, never paths from a directory
// enumeration, user input, policy data or command lines.
void setupEvent(PCWSTR stage, PCWSTR component, DWORD error, int result = 0) {
    HANDLE source = RegisterEventSourceW(nullptr, Service);
    if (!source)
        return;
    wchar_t message[256]{};
    swprintf_s(message, L"service_setup stage=%ls file=%ls win32=%lu result=%d", stage,
               *component ? component + 1 : L"MiniRemoteSession", error, result);
    PCWSTR strings[]{message};
    ReportEventW(source, error || result ? EVENTLOG_ERROR_TYPE : EVENTLOG_INFORMATION_TYPE, 0, 1002,
                 nullptr, 1, 0, strings, nullptr);
    DeregisterEventSource(source);
}
bool trustedPrincipal(PSID value) {
    return IsWellKnownSid(value, WinLocalSystemSid) || IsWellKnownSid(value, WinBuiltinAdministratorsSid) ||
           // Windows Modules Installer owns Program Files and inherits full access.
           sid(value) == L"S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
}
#include "session_files.inc"
constexpr auto DllHash = L"2c80edaf1900e09d62a8cc71c5495f91c2a2b4606565a49b4c0c248ddf5bf2bc";
// Use the numeric version embedded by Tauri, never the localized version string.
ULONGLONG productVersion(const std::wstring &path) {
    DWORD unused = 0;
    const DWORD size = GetFileVersionInfoSizeW(path.c_str(), &unused);
    if (!size || size > (1 << 20))
        return 0;
    std::vector<BYTE> data(size);
    void *root = nullptr;
    UINT length = 0;
    if (!GetFileVersionInfoW(path.c_str(), 0, size, data.data()) ||
        !VerQueryValueW(data.data(), L"\\", &root, &length) || length < sizeof(VS_FIXEDFILEINFO))
        return 0;
    const auto *v = static_cast<const VS_FIXEDFILEINFO *>(root);
    if (v->dwSignature != VS_FFI_SIGNATURE)
        return 0;
    return (ULONGLONG(v->dwProductVersionMS) << 32) | v->dwProductVersionLS;
}
bool digestOk(std::vector<BYTE> &data, const std::wstring &expected) {
    BYTE digest[32];
    if (expected.size() != 64 || BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, data.data(),
                                            static_cast<ULONG>(data.size()), digest, sizeof(digest)) < 0)
        return false;
    constexpr auto hex = L"0123456789abcdef";
    std::wstring actual;
    for (BYTE b : digest) {
        actual += hex[b >> 4];
        actual += hex[b & 15];
    }
    return actual == expected;
}
bool payload(const std::wstring &path, std::vector<BYTE> &data, DWORD limit) {
    Handle src(CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                           FILE_FLAG_OPEN_REPARSE_POINT, nullptr));
    LARGE_INTEGER length{};
    if (src.get() == INVALID_HANDLE_VALUE || !GetFileSizeEx(src.get(), &length) || length.QuadPart <= 0 ||
        length.QuadPart > limit)
        return false;
    data.resize(length.LowPart);
    return machine::read(src.get(), data.data(), length.LowPart);
}
bool stage(const std::wstring &path, const std::vector<BYTE> &data) {
    Handle dest(
        CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr));
    return dest.get() != INVALID_HANDLE_VALUE &&
           machine::write(dest.get(), data.data(), static_cast<DWORD>(data.size())) &&
           FlushFileBuffers(dest.get());
}
bool provision(const std::wstring &name, const std::wstring &acl, PCWSTR field, DWORD type,
               const BYTE *data, DWORD size) {
    auto sd = security(acl);
    if (!sd)
        return false;
    SECURITY_ATTRIBUTES sa{sizeof(sa), sd.get(), FALSE};
    HKEY key;
    DWORD disposition;
    const auto path = std::wstring(ConfigRoot) + L"\\" + name;
    if (RegCreateKeyExW(HKEY_LOCAL_MACHINE, path.c_str(), 0, nullptr, 0, KEY_SET_VALUE, &sa, &key,
                        &disposition) != ERROR_SUCCESS)
        return false;
    const bool ok = disposition == REG_CREATED_NEW_KEY &&
                    RegSetValueExW(key, field, 0, type, data, size) == ERROR_SUCCESS;
    RegCloseKey(key);
    return ok;
}
// Only the service SID may persist a legacy IP-to-adapter mapping. Rules
// is writable by the desktop user and must not supply this mapping.
bool prepareNetworkMigration() {
    const auto path = std::wstring(ConfigRoot) + L"\\Network";
    HKEY existing{};
    const auto result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.c_str(), 0, KEY_QUERY_VALUE, &existing);
    if (result == ERROR_SUCCESS) {
        RegCloseKey(existing);
        return true;
    }
    const auto access = serviceSid();
    const DWORD version = 1;
    return result == ERROR_FILE_NOT_FOUND && !access.empty() &&
           provision(L"Network", L"D:P(A;;KA;;;SY)(A;;KA;;;BA)(A;;0x20003;;;" + access + L")",
                     L"Version", REG_DWORD, reinterpret_cast<const BYTE *>(&version), sizeof(version));
}
bool storePolicy(std::vector<BYTE> &encrypted, const std::wstring &account, bool replace = false) {
    const auto access = serviceSid();
    if (access.empty() || account.empty())
        return false;
    DATA_BLOB blob{static_cast<DWORD>(encrypted.size()), encrypted.data()}, plain{}, machineData{};
    if (!CryptUnprotectData(&blob, nullptr, nullptr, nullptr, nullptr, CRYPTPROTECT_UI_FORBIDDEN, &plain))
        return false;
    Local clear(plain.pbData);
    BOOL ok = CryptProtectData(&plain, nullptr, nullptr, nullptr, nullptr,
                               CRYPTPROTECT_UI_FORBIDDEN | CRYPTPROTECT_LOCAL_MACHINE, &machineData);
    SecureZeroMemory(plain.pbData, plain.cbData);
    if (!ok)
        return false;
    Local sealed(machineData.pbData);
    // Decrypting a machine DPAPI blob only requires read access, so even
    // other services running under LocalService must not see this value.
    if (replace) {
        // Open, never create. Keep the original service-only read ACL.
        HKEY vault;
        const auto path = std::wstring(ConfigRoot) + L"\\Vault";
        if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.c_str(), 0, KEY_SET_VALUE, &vault) != ERROR_SUCCESS)
            return false;
        const auto result = RegSetValueExW(vault, L"Profile", 0, REG_BINARY, machineData.pbData,
                                           machineData.cbData);
        RegCloseKey(vault);
        return result == ERROR_SUCCESS;
    }
    const std::wstring base = L"D:P(A;;KA;;;SY)(A;;KA;;;BA)";
    // Deny access until the installing account publishes its current restrictions.
    const wchar_t mask[] = L"";
    return provision(L"Vault", base + L"(A;;KR;;;" + access + L")", L"Profile", REG_BINARY,
                     machineData.pbData, machineData.cbData) &&
           provision(L"Rules", base + L"(A;;0x20003;;;" + access + L")(A;;0x20003;;;" + account + L")",
                     L"Allowed", REG_SZ, reinterpret_cast<const BYTE *>(mask), sizeof(mask));
}
struct Bstr {
    BSTR text;
    explicit Bstr(PCWSTR value) : text(SysAllocString(value)) {}
    ~Bstr() { SysFreeString(text); }
    operator BSTR() const { return text; }
};
#include "session_sources.inc"
bool firewall(const std::wstring &exe, bool enable) {
    ComPtr<INetFwPolicy2> policy;
    ComPtr<INetFwRules> rules;
    if (FAILED(CoCreateInstance(__uuidof(NetFwPolicy2), nullptr, CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(&policy))) ||
        FAILED(policy->get_Rules(&rules)))
        return false;
    for (bool tcp : {true, false}) {
        Bstr name(tcp ? L"mini-remote unattended (LAN TCP)" : L"mini-remote unattended (LAN UDP)");
        if (!enable) {
            rules->Remove(name);
            continue;
        }
        ComPtr<INetFwRule> rule;
        if (FAILED(CoCreateInstance(__uuidof(NetFwRule), nullptr, CLSCTX_INPROC_SERVER,
                                    IID_PPV_ARGS(&rule))) ||
            FAILED(rule->put_Name(name)) || FAILED(rule->put_ApplicationName(Bstr(exe.c_str()))) ||
            FAILED(rule->put_Direction(NET_FW_RULE_DIR_IN)) ||
            FAILED(rule->put_Protocol(tcp ? NET_FW_IP_PROTOCOL_TCP : NET_FW_IP_PROTOCOL_UDP)) ||
            (tcp && FAILED(rule->put_LocalPorts(Bstr(L"47321")))) ||
            FAILED(rule->put_RemoteAddresses(Bstr(permittedSources.c_str()))) ||
            FAILED(rule->put_Profiles(NET_FW_PROFILE2_PRIVATE | NET_FW_PROFILE2_DOMAIN | NET_FW_PROFILE2_PUBLIC)) ||
            FAILED(rule->put_Action(NET_FW_ACTION_ALLOW)) || FAILED(rule->put_Enabled(VARIANT_TRUE)) ||
            FAILED(rules->Add(rule.Get())))
            return false;
    }
    return true;
}
#include "session_stop.inc"
bool start(SC_HANDLE service, PCWSTR component = Worker) {
    if (!StartServiceW(service, 0, nullptr)) {
        setupEvent(L"start", component, GetLastError());
        return false;
    }
    for (int i = 0; i < 240; ++i) {
        if (pid(service))
            return true;
        Sleep(50);
    }
    setupEvent(L"start", component, ERROR_TIMEOUT);
    return false;
}
void retryOnFailure(SC_HANDLE service) {
    SC_ACTION actions[] = {
        {SC_ACTION_RESTART, 3000}, {SC_ACTION_RESTART, 10000}, {SC_ACTION_RESTART, 60000}};
    SERVICE_FAILURE_ACTIONSW a{86400, nullptr, nullptr, ARRAYSIZE(actions), actions};
    ChangeServiceConfig2W(service, SERVICE_CONFIG_FAILURE_ACTIONS, &a);
}
bool desktopReady() {
    for (int i = 0; i < 100; ++i) {
        DWORD ready = 0, n = sizeof(ready);
        if (RegGetValueW(HKEY_LOCAL_MACHINE, Root, L"ReadyPid", RRF_RT_REG_DWORD, nullptr, &ready, &n) ==
                ERROR_SUCCESS &&
            ready && ready == agentPid())
            return true;
        Sleep(50);
    }
    return false;
}
#include "session_configure.inc"
#include "session_upgrade.inc"

// An access-only remnant has no broker command line carrying the owner.
// Require the explicit account ACE created by storePolicy, not membership
// in Administrators or the caller-writable contents of Rules.
bool ownsAccessRules(const std::wstring &account) {
    HKEY key{};
    const auto path = std::wstring(ConfigRoot) + L"\\Rules";
    if (account.empty() || RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.c_str(), 0, READ_CONTROL, &key))
        return false;
    PACL acl{};
    PSECURITY_DESCRIPTOR sd{};
    const auto result = GetSecurityInfo(key, SE_REGISTRY_KEY, DACL_SECURITY_INFORMATION,
                                        nullptr, nullptr, &acl, nullptr, &sd);
    RegCloseKey(key);
    Local storage(sd);
    if (result || !acl || !IsValidAcl(acl))
        return false;
    for (DWORD i = 0; i < acl->AceCount; ++i) {
        void *entry = nullptr;
        if (!GetAce(acl, i, &entry))
            return false;
        auto ace = static_cast<ACCESS_ALLOWED_ACE *>(entry);
        if (ace->Header.AceType == ACCESS_ALLOWED_ACE_TYPE && !ace->Header.AceFlags &&
            ace->Mask == 0x20003 && sid(&ace->SidStart) == account)
            return true;
    }
    return false;
}
#include "session_lifecycle.inc"
} // namespace
