// A private, never-shown Explorer view. No desktop selection, clipboard,
// or user folders are touched by this test.
#define NOMINMAX
#include <windows.h>
#include <cstdio>
#include <cassert>
#include <filesystem>
#include <fstream>
#include "../native/shell_drop.hpp"
using namespace shell_drop;
namespace fs = std::filesystem;
static void pump(int ms) {
    auto stop = GetTickCount64() + ms;
    do {
        MSG m{};
        while (PeekMessageW(&m, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        Sleep(5);
    } while (GetTickCount64() < stop);
}
static void checkSelection() {
    Apartment apt;
    auto root =
        fs::temp_directory_path() / (L"mini-shell-check-" + std::to_wstring(GetCurrentProcessId()));
    assert(fs::create_directory(root));
    auto file = root / L"报告.txt", child = root / L"文件夹 内部";
    assert(fs::create_directory(child));
    std::ofstream(file) << "test";
    HWND wnd = CreateWindowW(L"STATIC", L"", WS_POPUP | WS_CLIPCHILDREN, 0, 0, 480, 340, nullptr, nullptr,
                             GetModuleHandleW(nullptr), nullptr);
    ComPtr<IExplorerBrowser> browser;
    assert(SUCCEEDED(
        CoCreateInstance(CLSID_ExplorerBrowser, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&browser))));
    RECT rect{0, 0, 480, 340};
    FOLDERSETTINGS settings{FVM_DETAILS, FWF_NOGROUPING};
    assert(SUCCEEDED(browser->Initialize(wnd, &rect, &settings)));
    browser->SetOptions(EBO_NOPERSISTVIEWSTATE | EBO_NOBORDER);
    ComPtr<IShellItem> folder;
    assert(SUCCEEDED(SHCreateItemFromParsingName(root.c_str(), nullptr, IID_PPV_ARGS(&folder))));
    assert(SUCCEEDED(browser->BrowseToObject(folder.Get(), SBSP_ABSOLUTE)));
    ComPtr<IFolderView2> view;
    int count = 0;
    for (int i = 0; i < 50 && count != 2; ++i) {
        pump(80);
        if (!view)
            browser->GetCurrentView(IID_PPV_ARGS(&view));
        if (view)
            view->ItemCount(SVGIO_ALLVIEW, &count);
    }
    assert(view && count == 2);
    assert(target(view.Get(), false, L"") == root);
    assert(target(view.Get(), false, L"文件夹 内部") == child);
    assert(target(view.Get(), false, L"..\\elsewhere").empty());
    assert(selection(view.Get(), L"").empty());
    bool success = false;
    for (int i = 0; i < count; ++i) {
        ComPtr<IShellItem> item;
        view->GetItem(i, IID_PPV_ARGS(&item));
        if (displayName(item.Get(), SIGDN_FILESYSPATH) != file)
            continue;
        assert(SUCCEEDED(view->SelectItem(i, SVSI_SELECT | SVSI_DESELECTOTHERS)));
        pump(100);
        const auto name = displayName(item.Get(), SIGDN_NORMALDISPLAY);
        auto paths = selection(view.Get(), name);
        assert(paths.size() == 1 && paths.front() == file);
        assert(selection(view.Get(), L"another").empty());
        assert(target(view.Get(), false, name) == root);
        success = true;
    }
    assert(success);
    browser->Destroy();
    DestroyWindow(wnd);
    assert(fs::remove(file) && fs::remove(child) && fs::remove(root));
    puts("Windows Shell: view, actual folder icon, selected file, stale selection and untrusted item "
         "checks passed");
}
int main() {
    assert(SUCCEEDED(OleInitialize(nullptr)));
    checkSelection();
    OleUninitialize();
}
