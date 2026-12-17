#pragma once
#include <windows.h>
#include <commctrl.h>
#include <shellapi.h>
#include <propsys.h>
#include <propkey.h>
#include <wrl/client.h>
#include <string>
#pragma comment(lib, "shell32.lib")
#pragma comment(lib, "comctl32.lib")

// Explorer can use the group's relaunch icon even when WM_GETICON is correct.
// Both the launcher and the native viewer belong to this single, stable group.
namespace taskbar {
constexpr wchar_t AppId[] = L"com.mini.remote.client";

inline HRESULT set(IPropertyStore *store, REFPROPERTYKEY key, const wchar_t *value) {
    PROPVARIANT v{};
    if (value) {
        v.vt = VT_LPWSTR;
        // The window property store copies the value synchronously.
        v.pwszVal = const_cast<wchar_t *>(value);
    }
    return store->SetValue(key, v);
}

inline LRESULT CALLBACK cleanup(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR) {
    if (msg == WM_NCDESTROY) {
        RemoveWindowSubclass(hwnd, cleanup, id);
        Microsoft::WRL::ComPtr<IPropertyStore> store;
        if (SUCCEEDED(SHGetPropertyStoreForWindow(hwnd, IID_PPV_ARGS(&store)))) {
            set(store.Get(), PKEY_AppUserModel_ID, nullptr);
            set(store.Get(), PKEY_AppUserModel_RelaunchIconResource, nullptr);
            set(store.Get(), PKEY_AppUserModel_RelaunchCommand, nullptr);
            set(store.Get(), PKEY_AppUserModel_RelaunchDisplayNameResource, nullptr);
        }
    }
    return DefSubclassProc(hwnd, msg, wp, lp);
}

// Called on the owning UI thread. A new taskbar launch always opens the main
// application, never a worker or a previous remote connection.
inline bool apply(HWND hwnd, const wchar_t *file) {
    if (!file || !*file)
        return false;
    wchar_t exe[32768];
    DWORD n = GetModuleFileNameW(nullptr, exe, ARRAYSIZE(exe));
    if (!n || n >= ARRAYSIZE(exe))
        return false;
    Microsoft::WRL::ComPtr<IPropertyStore> store;
    if (FAILED(SHGetPropertyStoreForWindow(hwnd, IID_PPV_ARGS(&store))) ||
        !SetWindowSubclass(hwnd, cleanup, 1, 0))
        return false;
    const auto command = L"\"" + std::wstring(exe) + L"\"";
    const auto icon = std::wstring(file) + L",0";
    // Assign the ID last so that Explorer sees complete relaunch properties.
    return SUCCEEDED(set(store.Get(), PKEY_AppUserModel_RelaunchCommand, command.c_str())) &&
           SUCCEEDED(set(store.Get(), PKEY_AppUserModel_RelaunchDisplayNameResource, L"mini-remote")) &&
           SUCCEEDED(set(store.Get(), PKEY_AppUserModel_RelaunchIconResource, icon.c_str())) &&
           SUCCEEDED(set(store.Get(), PKEY_AppUserModel_ID, AppId));
}
} // namespace taskbar
