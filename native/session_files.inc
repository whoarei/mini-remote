// Only called by the elevated helper, under the service maintenance lock.
// The live path is fixed by imageDir(). Never traverse a link, recursively
// delete a tree, inherit an old directory's ACL, or reuse an old executable.
constexpr int UnsafeFolder = 15, FolderBusy = 16, RestoreFailed = 17;

bool protectedFilesAcl(PSID owner, PACL acl) {
    if (!owner || !trustedPrincipal(owner) || !acl || !IsValidAcl(acl))
        return false;
    constexpr DWORD changes = DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE |
                              FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES |
                              FILE_DELETE_CHILD;
    for (DWORD i = 0; i < acl->AceCount; ++i) {
        void *entry = nullptr;
        if (!GetAce(acl, i, &entry))
            return false;
        auto ace = static_cast<ACCESS_ALLOWED_ACE *>(entry);
        if ((ace->Header.AceFlags & INHERIT_ONLY_ACE) || ace->Header.AceType == ACCESS_DENIED_ACE_TYPE)
            continue;
        if (ace->Header.AceType != ACCESS_ALLOWED_ACE_TYPE ||
            ((ace->Mask & changes) && !trustedPrincipal(&ace->SidStart)))
            return false;
    }
    return true;
}

int checkComponent(const std::wstring &dir, PCWSTR component) {
    const bool folder = !*component;
    const auto path = dir + component;
    Handle file(CreateFileW(path.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
                            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                            OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                            nullptr));
    BY_HANDLE_FILE_INFORMATION info{};
    if (file.get() == INVALID_HANDLE_VALUE || !GetFileInformationByHandle(file.get(), &info)) {
        const DWORD error = GetLastError();
        setupEvent(L"inspect", component, error);
        return error == ERROR_SHARING_VIOLATION ? FolderBusy : UnsafeFolder;
    }
    if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) ||
        bool(info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != folder ||
        (!folder && info.nNumberOfLinks != 1)) {
        setupEvent(L"type", component, ERROR_INVALID_DATA);
        return UnsafeFolder;
    }
    PSID owner{};
    PACL acl{};
    PSECURITY_DESCRIPTOR sd{};
    const DWORD error = GetSecurityInfo(file.get(), SE_FILE_OBJECT,
                                        OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &owner,
                                        nullptr, &acl, nullptr, &sd);
    Local storage(sd);
    if (error || !protectedFilesAcl(owner, acl)) {
        setupEvent(L"permissions", component, error ? error : ERROR_ACCESS_DENIED);
        return UnsafeFolder;
    }
    return 0;
}

int checkFolder(const std::wstring &dir) {
    if (const int result = checkComponent(dir, L""))
        return result;
    WIN32_FIND_DATAW entry{};
    HANDLE search = FindFirstFileW((dir + L"\\*").c_str(), &entry);
    if (search == INVALID_HANDLE_VALUE) {
        setupEvent(L"enumerate", L"", GetLastError());
        return UnsafeFolder;
    }
    int result = 0;
    do {
        if (!wcscmp(entry.cFileName, L".") || !wcscmp(entry.cFileName, L".."))
            continue;
        PCWSTR known = nullptr;
        for (auto name : {Program, Worker, Library})
            if (!wcscmp(entry.cFileName, name + 1))
                known = name;
        if (!known) {
            setupEvent(L"unexpected_entry", L"", ERROR_INVALID_DATA);
            result = UnsafeFolder;
            break;
        }
        result = checkComponent(dir, known);
        if (result)
            break;
    } while (FindNextFileW(search, &entry));
    const auto last = GetLastError();
    FindClose(search);
    if (!result && last != ERROR_NO_MORE_FILES) {
        setupEvent(L"enumerate", L"", last);
        return UnsafeFolder;
    }
    return result;
}

// The name is generated locally. MoveFileW fails if it is already occupied.
int isolateFolder(const std::wstring &dir, std::wstring &saved) {
    GUID id{};
    wchar_t text[40]{};
    if (CoCreateGuid(&id) != S_OK || !StringFromGUID2(id, text, ARRAYSIZE(text)))
        return FolderBusy;
    const auto dest = dir + L".old-" + text;
    if (!MoveFileW(dir.c_str(), dest.c_str())) {
        setupEvent(L"isolate", L"", GetLastError());
        return FolderBusy;
    }
    saved = dest;
    setupEvent(L"isolated", L"", 0);
    return 0;
}

bool restoreFolder(const std::wstring &dir, const std::wstring &saved) {
    if (saved.empty())
        return true;
    if (!MoveFileW(saved.c_str(), dir.c_str())) {
        setupEvent(L"restore", L"", GetLastError());
        return false;
    }
    setupEvent(L"restored", L"", 0);
    return true;
}

int prepareFolder(const std::wstring &dir, std::wstring &saved) {
    if (CreateDirectoryW(dir.c_str(), nullptr))
        return 0;
    const DWORD error = GetLastError();
    if (error != ERROR_ALREADY_EXISTS) {
        setupEvent(L"create", L"", error);
        return 3;
    }
    if (const int result = checkFolder(dir))
        return result;
    if (const int result = isolateFolder(dir, saved))
        return result;
    if (CreateDirectoryW(dir.c_str(), nullptr))
        return 0;
    setupEvent(L"recreate", L"", GetLastError());
    return restoreFolder(dir, saved) ? 3 : RestoreFailed;
}

// Retry a whole pass so an unlocked file never waits behind a locked one.
// Share a ten-second budget across the files and the directory itself.
bool eraseComponents(const std::wstring &dir) {
    const ULONGLONG deadline = GetTickCount64() + 10000;
    for (;;) {
        PCWSTR failed = L"";
        DWORD error = ERROR_SUCCESS;
        for (auto name : {Program, Worker, Library}) {
            if (!DeleteFileW((dir + name).c_str())) {
                const DWORD code = GetLastError();
                if (code != ERROR_FILE_NOT_FOUND && code != ERROR_PATH_NOT_FOUND) {
                    failed = name;
                    error = code;
                }
            }
        }
        if (!error) {
            if (RemoveDirectoryW(dir.c_str()))
                return true;
            error = GetLastError();
            if (error == ERROR_PATH_NOT_FOUND || error == ERROR_FILE_NOT_FOUND)
                return true;
        }
        if (GetTickCount64() >= deadline ||
            (error != ERROR_SHARING_VIOLATION && error != ERROR_ACCESS_DENIED &&
             error != ERROR_LOCK_VIOLATION && error != ERROR_DIR_NOT_EMPTY)) {
            setupEvent(L"delete", failed, error);
            return false;
        }
        Sleep(100);
    }
}

// Never put the canonical service directory in PendingFileRenameOperations.
// A new installation must survive a reboot even if it immediately reuses it.
bool deferIsolated(const std::wstring &dir, const std::wstring &saved) {
    if (!saved.starts_with(dir + L".old-{") || saved.size() != dir.size() + 5 + 38 ||
        saved.find_first_of(L"\\/:", dir.size()) != std::wstring::npos || checkFolder(saved))
        return false;
    for (auto name : {Program, Worker, Library, L""}) {
        const auto path = saved + name;
        if (GetFileAttributesW(path.c_str()) == INVALID_FILE_ATTRIBUTES &&
            GetLastError() == ERROR_FILE_NOT_FOUND)
            continue;
        if (!MoveFileExW(path.c_str(), nullptr, MOVEFILE_DELAY_UNTIL_REBOOT)) {
            setupEvent(L"defer", name, GetLastError());
            return false;
        }
    }
    setupEvent(L"cleanup_at_reboot", L"", 0);
    return true;
}

// Only clean the live path after BOTH registrations are gone. A backup
// belongs to a committed install and is already isolated from the live path.
int cleanupFolder(const std::wstring &dir, const std::wstring &backup = {}) {
    const auto &target = backup.empty() ? dir : backup;
    if (GetFileAttributesW(target.c_str()) == INVALID_FILE_ATTRIBUTES) {
        const DWORD error = GetLastError();
        if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND)
            return 0;
        setupEvent(L"inspect", L"", error);
        return UnsafeFolder;
    }
    if (const int result = checkFolder(target))
        return result;
    if (eraseComponents(target))
        return 0;
    std::wstring isolated = backup;
    if (isolated.empty()) {
        if (const int result = checkFolder(dir))
            return result;
        if (const int result = isolateFolder(dir, isolated))
            return result;
    }
    return deferIsolated(dir, isolated) ? 0 : 8;
}
