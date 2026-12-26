// The SCM can report STOPPED before the service executable is unmapped.
// Keep wait-only handles from before the stop, never act on a recycled PID.
bool stopService(SC_HANDLE service, bool console = false) {
    if (!service)
        return true;
    const auto component = console ? Program : Worker;
    SERVICE_STATUS_PROCESS before{};
    DWORD size{};
    if (!QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO, reinterpret_cast<BYTE *>(&before),
                              sizeof(before), &size)) {
        setupEvent(L"query", component, GetLastError());
        return false;
    }
    if (before.dwCurrentState == SERVICE_STOPPED)
        return true;
    const auto watch = [&](DWORD id) {
        Handle process(id ? OpenProcess(SYNCHRONIZE, FALSE, id) : nullptr);
        if (id && !process && GetLastError() != ERROR_INVALID_PARAMETER)
            setupEvent(L"open_process", component, GetLastError());
        return process;
    };
    auto process = watch(before.dwProcessId);
    auto agent = watch(console ? agentPid() : 0);
    SERVICE_STATUS state{};
    if (before.dwCurrentState != SERVICE_STOP_PENDING &&
        !ControlService(service, SERVICE_CONTROL_STOP, &state) &&
        GetLastError() != ERROR_SERVICE_NOT_ACTIVE) {
        setupEvent(L"stop", component, GetLastError());
        return false;
    }
    const auto deadline = GetTickCount64() + 30000;
    for (;;) {
        if (!QueryServiceStatus(service, &state)) {
            setupEvent(L"query_stop", component, GetLastError());
            return false;
        }
        if (state.dwCurrentState == SERVICE_STOPPED)
            break;
        if (GetTickCount64() >= deadline) {
            setupEvent(L"stop", component, ERROR_TIMEOUT);
            return false;
        }
        Sleep(100);
    }
    for (HANDLE h : {process.get(), agent.get()}) {
        if (!h)
            continue;
        const auto now = GetTickCount64();
        const DWORD result = WaitForSingleObject(h, now < deadline ? DWORD(deadline - now) : 0);
        if (result != WAIT_OBJECT_0) {
            setupEvent(h == agent.get() ? L"wait_agent" : L"wait_exit", component,
                       result == WAIT_FAILED ? GetLastError() : ERROR_TIMEOUT);
            return false;
        }
    }
    return true;
}

// Stop both first: a stop failure must not leave one registration deleted.
bool removeServices(Sc &access, Sc &desk) {
    if (!stopService(access.get()) || !stopService(desk.get(), true))
        return false;
    for (auto *service : {&access, &desk}) {
        if (*service && !DeleteService(service->get())) {
            setupEvent(L"unregister", service == &access ? Worker : Program, GetLastError());
            return false;
        }
        service->reset();
    }
    for (int i = 0; i < 50; ++i) {
        {
            const Registration current(SERVICE_QUERY_STATUS);
            if (current.absent())
                return true;
            if (current.error && current.error != ERROR_SERVICE_MARKED_FOR_DELETE) {
                setupEvent(L"verify_removed", L"", current.error);
                return false;
            }
        }
        Sleep(100);
    }
    setupEvent(L"verify_removed", L"", ERROR_SERVICE_MARKED_FOR_DELETE);
    return false;
}
