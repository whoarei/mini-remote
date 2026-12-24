// Elevated setup. Install fresh byte streams into a new Program Files directory.
// Do not copy an owner, ACL, junction, alternate stream or user-specified path.
#include <wincrypt.h>
#include <winver.h>
#include <netfw.h>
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
bool stopService(SC_HANDLE handle) {
    if (!handle)
        return true;
    SERVICE_STATUS state{};
    ControlService(handle, SERVICE_CONTROL_STOP, &state);
    for (int i = 0; i < 300; ++i) {
        if (!QueryServiceStatus(handle, &state))
            return false;
        if (state.dwCurrentState == SERVICE_STOPPED)
            return true;
        Sleep(100);
    }
    return false;
}
bool removeService(SC_HANDLE handle) {
    return !handle || (stopService(handle) && DeleteService(handle));
}
bool removeFiles(const std::wstring &dir) {
    for (auto component : {Program, Worker, Library}) {
        const auto path = dir + component;
        for (int i = 0; i < 30; ++i) {
            if (DeleteFileW(path.c_str()) || GetLastError() == ERROR_FILE_NOT_FOUND)
                break;
            Sleep(50);
        }
    }
    return RemoveDirectoryW(dir.c_str()) != FALSE;
}
bool start(SC_HANDLE service) {
    if (!StartServiceW(service, 0, nullptr))
        return false;
    for (int i = 0; i < 240; ++i) {
        if (pid(service))
            return true;
        Sleep(50);
    }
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
int install(const std::wstring &hash, const std::wstring &profileHash) {
    const auto dir = imageDir(), account = currentUser(), source = self();
    if (dir.empty() || account.empty() || source.empty() ||
        FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)))
        return 2;
    const auto base = source.substr(0, source.rfind(L'\\') + 1);
    std::vector<BYTE> helper, app, dll, profile;
    if (!payload(source, helper, 8 << 20) || !payload(base + L"access.bin", app, 256 << 20) ||
        !digestOk(app, hash) || !payload(base + L"channel.bin", dll, 8 << 20) ||
        !digestOk(dll, DllHash) || !payload(base + L"policy.bin", profile, 2 << 20) ||
        !digestOk(profile, profileHash))
        return 4;
    Sc manager(OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CREATE_SERVICE));
    if (!manager || !CreateDirectoryW(dir.c_str(), nullptr))
        return 3;
    const auto broker = L"\"" + dir + Program + L"\" --service " + account + L" " + hash;
    const auto network = L"\"" + dir + Worker + L"\" --access-service";
    const DWORD rights =
        SERVICE_START | SERVICE_STOP | DELETE | SERVICE_QUERY_STATUS | SERVICE_CHANGE_CONFIG;
    Sc desk, access;
    int result = 5;
    if (stage(dir + Program, helper) && stage(dir + Worker, app) && stage(dir + Library, dll)) {
        desk.reset(CreateServiceW(manager.get(), Service, L"mini-remote · 控制台桌面", rights,
                                  SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
                                  broker.c_str(), nullptr, nullptr, nullptr, nullptr, nullptr));
        if (desk)
            access.reset(CreateServiceW(manager.get(), Access, L"mini-remote · 远程访问", rights,
                                        SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START,
                                        SERVICE_ERROR_NORMAL, network.c_str(), nullptr, nullptr,
                                        L"MiniRemoteSession\0", L"NT AUTHORITY\\LocalService", nullptr));
        SERVICE_SID_INFO serviceInfo{SERVICE_SID_TYPE_UNRESTRICTED};
        if (access &&
            ChangeServiceConfig2W(access.get(), SERVICE_CONFIG_SERVICE_SID_INFO, &serviceInfo) &&
            storePolicy(profile, account)) {
            retryOnFailure(desk.get());
            retryOnFailure(access.get());
            if (!firewall(dir + Worker, true))
                result = 10;
            else if (start(desk.get())) {
                if (!desktopReady())
                    result = 11;
                else if (start(access.get()))
                    return 0;
            }
            firewall(dir + Worker, false);
        }
    }
    removeService(access.get());
    removeService(desk.get());
    removeFiles(dir);
    return result;
}
#include "session_configure.inc"
#include "session_upgrade.inc"
int uninstall() {
    const auto dir = imageDir();
    if (dir.empty() || FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)))
        return 2;
    const DWORD rights = SERVICE_STOP | SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS | DELETE;
    auto desk = machine::open(Service, rights);
    auto access = machine::open(Access, rights);
    if (!desk ||
        !command(desk.get()).starts_with(L"\"" + dir + Program + L"\" --service " + currentUser() + L" "))
        return 6;
    if (access && command(access.get()) != L"\"" + dir + Worker + L"\" --access-service")
        return 6;
    if (!removeService(access.get()) || !removeService(desk.get()))
        return 7;
    access.reset();
    desk.reset();
    firewall(dir + Worker, false);
    return removeFiles(dir) ? 0 : 8;
}
} // namespace
