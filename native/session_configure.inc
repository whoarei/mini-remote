// A policy change only restarts the network listener. Leave the console broker,
// installed binaries, service identities and firewall rules in place.
int configure(const std::wstring &hash, const std::wstring &profileHash) {
    const auto dir = imageDir(), account = currentUser(), source = self();
    if (dir.empty() || account.empty() || source.empty())
        return 2;
    const auto base = source.substr(0, source.rfind(L'\\') + 1);
    std::vector<BYTE> profile;
    if (!payload(base + L"policy.bin", profile, 2 << 20) || !digestOk(profile, profileHash))
        return 4;
    constexpr DWORD query = SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS;
    auto desk = machine::open(Service, query);
    auto access = machine::open(Access, query | SERVICE_STOP | SERVICE_START);
    if (!desk || !access || !pid(desk.get()) || hash.size() != 64 ||
        command(desk.get()) != L"\"" + dir + Program + L"\" --service " + account + L" " + hash ||
        command(access.get()) != L"\"" + dir + Worker + L"\" --access-service")
        return 6;
    const bool running = pid(access.get()) != 0;
    if (!stopService(access.get()))
        return 12;
    if (!storePolicy(profile, account, true)) {
        if (running)
            start(access.get());
        return 13;
    }
    return start(access.get()) ? 0 : 14;
}
