// UAC helper. Phase events never specify a path, service command or grant.
bool listenerReady(DWORD owner) {
    DWORD size = 0;
    if (!owner || GetExtendedTcpTable(nullptr, &size, FALSE, AF_INET, TCP_TABLE_OWNER_PID_LISTENER,
                                      0) != ERROR_INSUFFICIENT_BUFFER)
        return false;
    std::vector<BYTE> buffer(size);
    auto table = reinterpret_cast<PMIB_TCPTABLE_OWNER_PID>(buffer.data());
    if (GetExtendedTcpTable(table, &size, FALSE, AF_INET, TCP_TABLE_OWNER_PID_LISTENER, 0))
        return false;
    for (DWORD i = 0; i < table->dwNumEntries; ++i) {
        auto &row = table->table[i];
        if (row.dwOwningPid == owner && ntohs(static_cast<u_short>(row.dwLocalPort)) == 47321)
            return true;
    }
    return false;
}
bool commandLine(SC_HANDLE svc, const std::wstring &line) {
    return ChangeServiceConfigW(svc, SERVICE_NO_CHANGE, SERVICE_NO_CHANGE, SERVICE_NO_CHANGE,
                                line.c_str(), nullptr, nullptr, nullptr, nullptr, nullptr, nullptr);
}
int upgrade(const std::wstring &previousApp, const std::wstring &next, const std::wstring &token) {
    const auto dir = imageDir(), account = currentUser(), source = self();
    const auto validHash = [](const std::wstring &hash) {
        return hash.size() == 64 && hash.find_first_not_of(L"0123456789abcdef") == std::wstring::npos;
    };
    if (dir.empty() || account.empty() || source.empty() || token.size() != 32 ||
        token.find_first_not_of(L"0123456789abcdef") != std::wstring::npos ||
        !validHash(previousApp) || !validHash(next) ||
        (GetFileAttributesW(dir.c_str()) & FILE_ATTRIBUTE_REPARSE_POINT))
        return 6;
    const auto base = source.substr(0, source.rfind(L'\\') + 1);
    const auto broker = L"\"" + dir + Program + L"\" --service ";
    const auto prefix = broker + account + L" ";
    const auto network = L"\"" + dir + Worker + L"\" --access-service";
    const auto event = [&](PCWSTR phase) {
        return Handle(OpenEventW(SYNCHRONIZE | EVENT_MODIFY_STATE, FALSE,
                                 (L"Local\\mini-remote-" + token + phase).c_str()));
    };
    auto ready = event(L"-ready"), go = event(L"-go"), live = event(L"-live"),
         commit = event(L"-commit"), abort = event(L"-abort");
    if (!ready || !go || !live || !commit || !abort)
        return 6;
    const auto wait = [&](HANDLE phase, DWORD ms) {
        HANDLE events[]{abort.get(), phase};
        return WaitForMultipleObjects(2, events, FALSE, ms) == WAIT_OBJECT_0 + 1;
    };
    Handle mutex(CreateMutexW(nullptr, TRUE, L"Global\\MiniRemoteSessionUpgrade"));
    if (!mutex || GetLastError() == ERROR_ALREADY_EXISTS)
        return 30;
    constexpr DWORD rights = SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS | SERVICE_STOP | SERVICE_START;
    auto desk = machine::open(Service, rights | SERVICE_CHANGE_CONFIG);
    auto access = machine::open(Access, rights);
    // The per-user EXE and the machine-wide service may be different builds.
    // Pin the service's own SCM registration, including across listener retries.
    // Only the app helper uses previousApp to verify/restore the user copy.
    std::wstring previousService;
    const auto preflight = [&] {
        if (!desk || !access)
            return 31;
        const auto session = command(desk.get()), listener = command(access.get());
        if (session.empty() || listener.empty())
            return 31;
        if (!session.starts_with(broker) || listener != network)
            return 32;
        if (!session.starts_with(prefix))
            return 37;
        if (previousService.empty())
            previousService = session.substr(prefix.size());
        if (!validHash(previousService) || session != prefix + previousService)
            return 33;
        const auto owner = pid(access.get());
        if (!pid(desk.get()) || !owner)
            return 34;
        return listenerReady(owner) ? 0 : 35;
    };
    // MiniRemoteAccess reports RUNNING before its first bind. A network
    // change also temporarily drops the listener until the next refresh.
    for (int attempt = 0;; ++attempt) {
        const int result = preflight();
        if (!result)
            break;
        if ((result != 34 && result != 35) || attempt == 50)
            return result;
        if (WaitForSingleObject(abort.get(), 100) != WAIT_TIMEOUT)
            return 6;
    }
    std::array<std::wstring, 3> paths{dir + Program, dir + Worker, dir + Library};
    const auto verifyInstalled = [&] {
        std::vector<BYTE> old;
        if (!payload(paths[1], old, 256 << 20))
            return 31;
        return digestOk(old, previousService) ? 0 : 33;
    };
    if (const int result = verifyInstalled())
        return result;
    const auto app = base + L"mini-remote.exe";
    std::array<std::vector<BYTE>, 3> bytes;
    if (!payload(source, bytes[0], 8 << 20) ||
        !payload(app, bytes[1], 256 << 20) || !digestOk(bytes[1], next) ||
        !payload(base + L"datachannel.dll", bytes[2], 8 << 20) || !digestOk(bytes[2], DllHash))
        return 4;
    // An older portable copy must never roll a newer machine service back.
    if (previousService != next) {
        const auto installed = productVersion(paths[1]), target = productVersion(app);
        if (!installed || !target)
            return 38;
        if (installed > target)
            return 39;
    }
    const auto suffix = L"." + token;
    struct Cleanup {
        std::vector<std::wstring> staged;
        ~Cleanup() {
            for (auto &path : staged)
                DeleteFileW(path.c_str());
        }
    } cleanup;
    for (size_t i = 0; i < paths.size(); ++i) {
        if (GetFileAttributesW(paths[i].c_str()) & FILE_ATTRIBUTE_REPARSE_POINT)
            return 4;
        cleanup.staged.push_back(paths[i] + suffix + L".new");
        if (!stage(cleanup.staged.back(), bytes[i]))
            return 36;
    }
    if (!SetEvent(ready.get()) || !wait(go.get(), 240000))
        return 6;
    if (const int result = preflight())
        return result;
    if (const int result = verifyInstalled())
        return result;
    if (!prepareNetworkMigration())
        return 31;
    const auto stopBoth = [&] { return stopService(access.get()) && stopService(desk.get()); };
    // Preserve the failing stage for the unprivileged log. Code 8 is
    // reserved for incomplete rollback, including for 0.30.1 helpers.
    const auto startBoth = [&] {
        if (!pid(desk.get()) && !start(desk.get()))
            return 23;
        if (!desktopReady())
            return 24;
        if (!pid(access.get()) && !start(access.get()))
            return 25;
        for (int i = 0; i < 100; ++i) {
            if (listenerReady(pid(access.get())))
                return 0;
            Sleep(100);
        }
        return 26;
    };
    size_t replaced = 0;
    int error = stopBoth() ? 0 : 20;
    while (!error && replaced < paths.size()) {
        const auto &target = paths[replaced];
        if (!MoveFileW(target.c_str(), (target + suffix).c_str())) {
            error = 21;
            break;
        }
        if (!MoveFileW(cleanup.staged[replaced].c_str(), target.c_str()))
            error = 21;
        ++replaced;
    }
    if (!error)
        error = commandLine(desk.get(), prefix + next) ? startBoth() : 22;
    if (!error && (!SetEvent(live.get()) || !wait(commit.get(), 60000)))
        error = 27;
    if (!error && (!pid(desk.get()) || !listenerReady(pid(access.get()))))
        error = 28;
    if (!error) {
        for (auto &path : paths)
            DeleteFileW((path + suffix).c_str());
        return 0;
    }
    if (replaced && !stopBoth())
        return 8;
    bool restored = true;
    while (replaced) {
        const auto &path = paths[--replaced];
        if (!MoveFileExW((path + suffix).c_str(), path.c_str(), MOVEFILE_REPLACE_EXISTING))
            restored = false;
    }
    return restored && commandLine(desk.get(), prefix + previousService) && startBoth() == 0 ? error : 8;
}
