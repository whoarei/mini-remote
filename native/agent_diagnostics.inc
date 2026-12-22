namespace {
void reportAgentFailure(PCWSTR stage, DWORD error, DWORD session) {
    // Only fixed labels and system codes. A persistent launch failure
    // retries every second, so coalesce identical reports in the broker.
    static thread_local PCWSTR lastStage = nullptr;
    static thread_local DWORD lastError = 0, lastSession = 0;
    static thread_local ULONGLONG lastTime = 0;
    const auto now = GetTickCount64();
    if (lastStage == stage && lastError == error && lastSession == session && now - lastTime < 60000)
        return;
    HANDLE source = RegisterEventSourceW(nullptr, machine::Service);
    if (!source)
        return;
    wchar_t message[192]{};
    swprintf_s(message, L"agent_start_failed stage=%ls win32=%lu session=%lu", stage, error, session);
    PCWSTR strings[] = {message};
    if (ReportEventW(source, EVENTLOG_ERROR_TYPE, 0, 1001, nullptr, 1, 0, strings, nullptr)) {
        lastStage = stage;
        lastError = error;
        lastSession = session;
        lastTime = now;
    }
    DeregisterEventSource(source);
}
} // namespace
