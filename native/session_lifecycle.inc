// Shared install / removal transactions. SCM and policy calls are replaced
// by isolated fixtures in the Windows filesystem regression tests.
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
    if (!manager) {
        setupEvent(L"open_manager", L"", GetLastError());
        return 3;
    }
    const Registration current(SERVICE_QUERY_STATUS);
    if (!current.absent()) {
        setupEvent(L"preflight", L"", current.error ? current.error : ERROR_SERVICE_EXISTS);
        return 6;
    }
    std::wstring saved;
    if (const int result = prepareFolder(dir, saved))
        return result;
    const auto broker = L"\"" + dir + Program + L"\" --service " + account + L" " + hash;
    const auto network = L"\"" + dir + Worker + L"\" --access-service";
    const DWORD rights =
        SERVICE_START | SERVICE_STOP | DELETE | SERVICE_QUERY_STATUS | SERVICE_CHANGE_CONFIG;
    Sc desk, access;
    int result = 5;
    const auto writeFile = [&](PCWSTR name, const std::vector<BYTE> &bytes) {
        if (stage(dir + name, bytes))
            return true;
        setupEvent(L"write", name, GetLastError());
        return false;
    };
    if (writeFile(Program, helper) && writeFile(Worker, app) && writeFile(Library, dll)) {
        desk.reset(CreateServiceW(manager.get(), Service, L"mini-remote · 控制台桌面", rights,
                                  SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
                                  broker.c_str(), nullptr, nullptr, nullptr, nullptr, nullptr));
        if (desk)
            access.reset(CreateServiceW(manager.get(), Access, L"mini-remote · 远程访问", rights,
                                        SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START,
                                        SERVICE_ERROR_NORMAL, network.c_str(), nullptr, nullptr,
                                        L"MiniRemoteSession\0", L"NT AUTHORITY\\LocalService", nullptr));
        if (!access)
            setupEvent(L"register", desk ? Worker : Program, GetLastError());
        SERVICE_SID_INFO serviceInfo{SERVICE_SID_TYPE_UNRESTRICTED};
        if (access &&
            ChangeServiceConfig2W(access.get(), SERVICE_CONFIG_SERVICE_SID_INFO, &serviceInfo) &&
            storePolicy(profile, account)) {
            retryOnFailure(desk.get());
            retryOnFailure(access.get());
            if (!firewall(dir + Worker, true))
                result = 10;
            else if (start(desk.get(), Program)) {
                if (!desktopReady()) {
                    setupEvent(L"desktop_ready", Program, ERROR_TIMEOUT);
                    result = 11;
                } else if (start(access.get())) {
                    // A cleanup failure does not undo a running installation.
                    if (!saved.empty()) {
                        if (const int code = cleanupFolder(dir, saved))
                            setupEvent(L"backup_retained", L"", 0, code);
                    }
                    return 0;
                }
            }
            firewall(dir + Worker, false);
        } else if (access) {
            setupEvent(L"policy", Worker, GetLastError());
        }
    }
    if (!removeServices(access, desk))
        return RestoreFailed;
    const int cleanup = cleanupFolder(dir);
    if (!restoreFolder(dir, saved))
        return RestoreFailed;
    if (cleanup) {
        setupEvent(L"rollback_cleanup", L"", 0, cleanup);
        return RestoreFailed;
    }
    return result;
}

int uninstall() {
    const auto dir = imageDir();
    if (dir.empty() || FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)))
        return 2;
    const DWORD rights = SERVICE_STOP | SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS | DELETE;
    Registration r(rights);
    const auto user = currentUser();
    if (r.error || r.absent() || user.empty() ||
        (r.desk &&
         !command(r.desk.get()).starts_with(L"\"" + dir + Program + L"\" --service " + user + L" ")) ||
        (r.access && command(r.access.get()) != L"\"" + dir + Worker + L"\" --access-service") ||
        (!r.desk && !ownsAccessRules(user)))
        return 6;
    if (!removeServices(r.access, r.desk))
        return 7;
    firewall(dir + Worker, false);
    return cleanupFolder(dir);
}
