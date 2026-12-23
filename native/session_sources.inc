// Match ControlScope. Only the installer converts validated addresses to firewall syntax.
std::wstring permittedSources = L"LocalSubnet";
bool selectSources(const std::wstring &spec) {
    if (spec == L"ipv4") {
        // Windows rejects /0 and the "*" wildcard would also include IPv6.
        permittedSources = L"0.0.0.0-255.255.255.255";
        return true;
    }
    if (!spec.starts_with(L"local") || spec.size() > 261)
        return false;
    std::wstring sources = L"LocalSubnet";
    size_t cursor = 5;
    for (int i = 0; cursor < spec.size(); ++i) {
        if (i >= 16 || spec[cursor++] != L',')
            return false;
        const auto end = spec.find(L',', cursor);
        const auto address = spec.substr(cursor, end - cursor);
        IN_ADDR ip{};
        if (InetPtonW(AF_INET, address.c_str(), &ip) != 1 || IN4_IS_ADDR_UNSPECIFIED(&ip) ||
            IN4_IS_ADDR_LOOPBACK(&ip) || IN4_IS_ADDR_MULTICAST(&ip) || IN4_IS_ADDR_BROADCAST(&ip))
            return false;
        sources += L"," + address;
        cursor = end;
    }
    permittedSources = sources;
    return true;
}
