#pragma once
#include <shellapi.h>
#include <shlobj.h>
#include <string>
#include <vector>
#pragma comment(lib, "shell32.lib")

// A DROPFILES list is a sequence of terminated names plus an extra NUL.
// Reject the whole selection if any entry is unavailable or over the limit.
inline std::vector<wchar_t> fileNames(HDROP drop) {
    const UINT count = DragQueryFileW(drop, UINT_MAX, nullptr, 0);
    std::vector<wchar_t> names;
    if (!count || count > 16)
        return {};
    for (UINT i = 0; i < count; ++i) {
        const UINT length = DragQueryFileW(drop, i, nullptr, 0);
        if (!length || names.size() + length + 2 > 65536)
            return {};
        auto at = names.size();
        names.resize(at + length + 1);
        if (DragQueryFileW(drop, i, names.data() + at, length + 1) != length)
            return {};
    }
    names.push_back(0);
    return names;
}
