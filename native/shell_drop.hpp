#pragma once
// Called only by the signed-in desktop on a file worker thread. Use the
// shell's own folder view (including the active Explorer tab) and its items.
// Neither a window caption nor a network message is a filesystem path.
#include <exdisp.h>
#include <shlobj.h>
#include <shlguid.h>
#include <UIAutomation.h>
#include <oleacc.h>
#include <wrl/client.h>
#include <string>
#include <vector>
#pragma comment(lib, "oleaut32.lib")
#pragma comment(lib, "oleacc.lib")
#pragma comment(lib, "uuid.lib")
#pragma comment(lib, "shell32.lib")

namespace shell_drop {
using Microsoft::WRL::ComPtr;
struct Apartment {
    DPI_AWARENESS_CONTEXT dpi = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    HRESULT hr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    ~Apartment() {
        if (SUCCEEDED(hr))
            CoUninitialize();
        if (dpi)
            SetThreadDpiAwarenessContext(dpi);
    }
};
inline std::wstring displayName(IShellItem *item, SIGDN kind) {
    PWSTR value = nullptr;
    if (FAILED(item->GetDisplayName(kind, &value)) || !value)
        return {};
    std::wstring result(value);
    CoTaskMemFree(value);
    return result;
}
inline std::wstring folderPath(IFolderView2 *view) {
    ComPtr<IPersistFolder2> folder;
    PIDLIST_ABSOLUTE id = nullptr;
    if (FAILED(view->GetFolder(IID_PPV_ARGS(&folder))) || FAILED(folder->GetCurFolder(&id)) || !id)
        return {};
    ComPtr<IShellItem> item;
    auto hr = SHCreateItemFromIDList(id, IID_PPV_ARGS(&item));
    CoTaskMemFree(id);
    return SUCCEEDED(hr) ? displayName(item.Get(), SIGDN_FILESYSPATH) : std::wstring{};
}
inline std::wstring desktopPath() {
    PWSTR path = nullptr;
    if (FAILED(SHGetKnownFolderPath(FOLDERID_Desktop, KF_FLAG_DEFAULT, nullptr, &path)))
        return {};
    std::wstring result(path);
    CoTaskMemFree(path);
    return result;
}

inline ComPtr<IFolderView2> matchingView(IDispatch *dispatch, HWND hit) {
    ComPtr<IServiceProvider> provider;
    ComPtr<IShellBrowser> browser;
    ComPtr<IShellView> shell;
    ComPtr<IFolderView2> view;
    HWND window = nullptr;
    if (!dispatch || FAILED(dispatch->QueryInterface(IID_PPV_ARGS(&provider))) ||
        FAILED(provider->QueryService(SID_STopLevelBrowser, IID_PPV_ARGS(&browser))) ||
        FAILED(browser->QueryActiveShellView(&shell)) || FAILED(shell->GetWindow(&window)) || !window ||
        !IsWindowVisible(window) || !(window == hit || IsChild(window, hit)) || FAILED(shell.As(&view)))
        return {};
    return view;
}

inline ComPtr<IFolderView2> findView(HWND hit, bool desktop) {
    ComPtr<IShellWindows> windows;
    if (FAILED(
            CoCreateInstance(CLSID_ShellWindows, nullptr, CLSCTX_LOCAL_SERVER, IID_PPV_ARGS(&windows))))
        return {};
    VARIANT index{};
    index.vt = VT_I4;
    if (desktop) {
        VARIANT root{};
        index.lVal = CSIDL_DESKTOP;
        long hwnd = 0;
        ComPtr<IDispatch> item;
        windows->FindWindowSW(&index, &root, SWC_DESKTOP, &hwnd, SWFO_NEEDDISPATCH, &item);
        return matchingView(item.Get(), hit);
    }
    long count = 0;
    windows->get_Count(&count);
    for (long i = 0; i < count; ++i) {
        index.lVal = i;
        ComPtr<IDispatch> item;
        if (SUCCEEDED(windows->Item(index, &item))) {
            if (auto result = matchingView(item.Get(), hit))
                return result;
        }
    }
    return {};
}

// Text and image children of a row are common in Details and icon views.
// Only use accessibility names to match *real shell items*, never join them
// to a path. A blank view is distinct from an inaccessible control.
inline bool hitName(POINT position, std::wstring &name) {
    // UI Automation sometimes reports only the desktop root pane (notably
    // on secondary monitors). The desktop list exposes an exact MSAA hit.
    HWND hit = WindowFromPoint(position);
    wchar_t cls[64]{};
    if (GetClassNameW(hit, cls, 64) && !wcscmp(cls, L"SysListView32")) {
        ComPtr<IAccessible> list;
        VARIANT child{};
        if (SUCCEEDED(AccessibleObjectFromWindow(hit, OBJID_CLIENT, IID_PPV_ARGS(&list))) &&
            list->accHitTest(position.x, position.y, &child) == S_OK && child.vt == VT_I4) {
            if (child.lVal == CHILDID_SELF)
                return true;
            BSTR value = nullptr;
            if (SUCCEEDED(list->get_accName(child, &value)) && value) {
                name.assign(value, SysStringLen(value));
                SysFreeString(value);
                return !name.empty();
            }
        }
        VariantClear(&child);
    }
    ComPtr<IUIAutomation> automation;
    ComPtr<IUIAutomationElement> node;
    ComPtr<IUIAutomationTreeWalker> walker;
    if (FAILED(CoCreateInstance(__uuidof(CUIAutomation), nullptr, CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(&automation))) ||
        FAILED(automation->ElementFromPoint(position, &node)) ||
        FAILED(automation->get_ControlViewWalker(&walker)))
        return false;
    for (int i = 0; node && i < 12; ++i) {
        CONTROLTYPEID type = 0;
        if (FAILED(node->get_CurrentControlType(&type)))
            return false;
        if (type == UIA_ListItemControlTypeId || type == UIA_DataItemControlTypeId ||
            type == UIA_TreeItemControlTypeId) {
            BSTR value = nullptr;
            if (FAILED(node->get_CurrentName(&value)) || !value)
                return false;
            name.assign(value, SysStringLen(value));
            SysFreeString(value);
            return !name.empty();
        }
        if (type == UIA_ListControlTypeId || type == UIA_DataGridControlTypeId ||
            type == UIA_WindowControlTypeId)
            return true;
        if (type == UIA_HeaderControlTypeId || type == UIA_HeaderItemControlTypeId ||
            type == UIA_ScrollBarControlTypeId || type == UIA_EditControlTypeId)
            return false;
        ComPtr<IUIAutomationElement> parent;
        if (FAILED(walker->GetParentElement(node.Get(), &parent)))
            return false;
        node = std::move(parent);
    }
    return false;
}

inline bool matches(IShellItem *item, const std::wstring &name) {
    return displayName(item, SIGDN_NORMALDISPLAY) == name ||
           displayName(item, SIGDN_PARENTRELATIVEPARSING) == name;
}

inline std::vector<std::wstring> selection(IFolderView2 *view, const std::wstring &name) {
    ComPtr<IShellItemArray> items;
    DWORD count = 0;
    if (name.empty() || FAILED(view->GetSelection(FALSE, &items)) || !items ||
        FAILED(items->GetCount(&count)) || !count || count > 16)
        return {};
    bool found = false;
    std::vector<std::wstring> paths;
    for (DWORD i = 0; i < count; ++i) {
        ComPtr<IShellItem> item;
        if (FAILED(items->GetItemAt(i, &item)))
            return {};
        auto path = displayName(item.Get(), SIGDN_FILESYSPATH);
        if (path.empty())
            return {};
        found |= matches(item.Get(), name);
        paths.push_back(std::move(path));
    }
    return found ? paths : std::vector<std::wstring>{};
}

inline std::wstring target(IFolderView2 *view, bool desktop, const std::wstring &name) {
    if (name.empty())
        return desktop ? desktopPath() : folderPath(view);
    int count = 0;
    if (FAILED(view->ItemCount(SVGIO_ALLVIEW, &count)))
        return {};
    for (int i = 0; i < count; ++i) {
        ComPtr<IShellItem> item;
        if (FAILED(view->GetItem(i, IID_PPV_ARGS(&item))) || !matches(item.Get(), name))
            continue;
        SFGAOF attr = 0;
        if (FAILED(item->GetAttributes(SFGAO_FOLDER | SFGAO_FILESYSTEM | SFGAO_LINK, &attr)) ||
            (attr & SFGAO_LINK) || !(attr & SFGAO_FILESYSTEM))
            return {};
        if (attr & SFGAO_FOLDER)
            return displayName(item.Get(), SIGDN_FILESYSPATH);
        return desktop ? desktopPath() : folderPath(view);
    }
    return {};
}

inline std::vector<std::wstring> resolve(POINT position, bool source) {
    Apartment com;
    if (FAILED(com.hr))
        return {};
    HWND hit = WindowFromPoint(position);
    HWND root = GetAncestor(hit, GA_ROOT);
    wchar_t cls[64]{};
    if (!root || !GetClassNameW(root, cls, 64))
        return {};
    bool desktop = !wcscmp(cls, L"Progman") || !wcscmp(cls, L"WorkerW");
    if (!desktop && wcscmp(cls, L"CabinetWClass") && wcscmp(cls, L"ExploreWClass"))
        return {};
    DWORD pid = 0, shellPid = 0;
    GetWindowThreadProcessId(root, &pid);
    GetWindowThreadProcessId(GetShellWindow(), &shellPid);
    if (desktop && pid && pid == shellPid && hit == root && !source)
        return {desktopPath()};
    auto view = findView(hit, desktop);
    std::wstring name;
    if (!view || !hitName(position, name) || GetAncestor(WindowFromPoint(position), GA_ROOT) != root)
        return {};
    if (source)
        return selection(view.Get(), name);
    return {target(view.Get(), desktop, name)};
}
} // namespace shell_drop
