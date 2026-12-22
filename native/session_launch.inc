// A Windows job belongs to the session of its first process. Keep both
// handles alive together, and never reuse the job for another console.
struct AgentProcess {
    Handle job, process;
};

AgentProcess launchAgent(DWORD session) {
    if (!session || session == 0xffffffff || session != WTSGetActiveConsoleSessionId())
        return {};
    auto failed = [session](PCWSTR stage, DWORD error) {
        reportAgentFailure(stage, error, session);
        return AgentProcess{};
    };
    const auto dir = imageDir();
    if (dir.empty())
        return failed(L"image_directory", ERROR_PATH_NOT_FOUND);
    Handle job(CreateJobObjectW(nullptr, nullptr));
    if (!job)
        return failed(L"create_job", GetLastError());
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    if (!SetInformationJobObject(job.get(), JobObjectExtendedLimitInformation, &limits, sizeof(limits)))
        return failed(L"configure_job", GetLastError());
    Handle limited;
    if (const auto error = createAgentToken(session, limited); error != ERROR_SUCCESS)
        return failed(L"agent_token", error);
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    // The agent independently checks the input desktop at admission.
    wchar_t desktop[] = L"WinSta0\\Default", login[] = L"WinSta0\\Winlogon";
    si.lpDesktop = lockedOrSigningIn(session) ? login : desktop;
    PROCESS_INFORMATION pi{};
    const auto exe = dir + Program;
    auto cmd = L"\"" + exe + L"\" --desktop";
    if (!CreateProcessAsUserW(limited.get(), exe.c_str(), cmd.data(), nullptr, nullptr, FALSE,
                              CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT, nullptr, dir.c_str(), &si,
                              &pi))
        return failed(L"create_process", GetLastError());
    Handle process(pi.hProcess), thread(pi.hThread);
    auto abortLaunch = [&](PCWSTR stage, DWORD error) {
        TerminateProcess(process.get(), 1);
        advertiseAgent(0);
        return failed(stage, error);
    };
    if (!AssignProcessToJobObject(job.get(), process.get()))
        return abortLaunch(L"assign_job", GetLastError());
    if (const auto error = advertiseAgent(pi.dwProcessId); error != ERROR_SUCCESS)
        return abortLaunch(L"publish_pid", error);
    if (ResumeThread(thread.get()) == DWORD(-1))
        return abortLaunch(L"resume_thread", GetLastError());
    return {std::move(job), std::move(process)};
}
