#pragma once
#include "session_service.hpp"
#include <shlobj.h>

namespace machine {
inline std::wstring imageDir() {
    PWSTR path = nullptr;
    if (FAILED(SHGetKnownFolderPath(FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, nullptr, &path)))
        return {};
    std::wstring dir = std::wstring(path) + L"\\MiniRemoteSession";
    CoTaskMemFree(path);
    return dir;
}

// The two services are independent SCM objects. In particular, an inaccessible
// object or one pending deletion must never count as an unregistered service.
struct Registration {
    Sc desk, access;
    DWORD error = ERROR_SUCCESS;

    explicit Registration(DWORD rights) {
        const auto query = [&](PCWSTR name) {
            auto service = machine::open(name, rights);
            const auto code = GetLastError();
            if (!service && code != ERROR_SERVICE_DOES_NOT_EXIST)
                error = code ? code : ERROR_INVALID_HANDLE;
            return service;
        };
        desk = query(Service);
        access = query(Access);
    }
    bool absent() const { return !error && !desk && !access; }
};

inline int registrationStatus(const Registration &r, const std::wstring &dir, const std::wstring &user,
                              const std::wstring &hash) {
    if (r.error || dir.empty() || user.empty())
        return -1;
    if (r.absent()) {
        if (GetFileAttributesW(dir.c_str()) != INVALID_FILE_ATTRIBUTES)
            return 5; // Residue is verified by the elevated helper, never by the tray.
        const auto code = GetLastError();
        return code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND ? 0 : -1;
    }
    if (r.access && command(r.access.get()) != L"\"" + dir + Worker + L"\" --access-service")
        return -1;
    if (!r.desk)
        return 6;
    const auto cmd = command(r.desk.get());
    const auto prefix = L"\"" + dir + Program + L"\" --service ";
    if (!cmd.starts_with(prefix))
        return -1;
    if (!cmd.starts_with(prefix + user + L" "))
        return 3;
    if (!r.access)
        return 6;
    if (cmd != prefix + user + L" " + hash)
        return 4;
    return pid(r.desk.get()) && pid(r.access.get()) ? 1 : 2;
}
} // namespace machine
