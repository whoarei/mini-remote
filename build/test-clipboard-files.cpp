// Exercise the OLE provider directly. Never publish to the user's clipboard.
#define NOMINMAX
#include <cassert>
#include <cstdio>
#include <string>
#include "../native/clipboard_files.hpp"

int main() {
    using namespace clipboard_files;
    struct TestFile {
        bool live = true;
        mutable unsigned reads = 0;
        std::string bytes = "synthetic-data";
    } file;
    auto source = std::make_shared<Source>();
    source->context = &file;
    source->active = [](const void *ctx) { return static_cast<const TestFile *>(ctx)->live; };
    source->read = [](const void *ctx, size_t index, uint64_t pos, unsigned char *out, size_t n) {
        const auto &f = *static_cast<const TestFile *>(ctx);
        assert(index == 0 && pos + n <= f.bytes.size());
        f.reads++;
        memcpy(out, f.bytes.data() + pos, n);
        return true;
    };
    FILEDESCRIPTORW item{};
    wcscpy_s(item.cFileName, L"测试.bin");
    item.dwFlags = FD_FILESIZE;
    item.nFileSizeLow = DWORD(file.bytes.size());
    source->items.push_back(item);
    Microsoft::WRL::ComPtr<IDataObject> object;
    object.Attach(new Provider(source));
    FORMATETC meta{CLIPFORMAT(RegisterClipboardFormat(CFSTR_FILEDESCRIPTORW)), nullptr,
                   DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    STGMEDIUM medium{};
    assert(SUCCEEDED(object->GetData(&meta, &medium)));
    auto group = static_cast<FILEGROUPDESCRIPTORW *>(GlobalLock(medium.hGlobal));
    assert(group && group->cItems == 1 && group->fgd[0].nFileSizeLow == file.bytes.size());
    assert(!wcscmp(group->fgd[0].cFileName, item.cFileName));
    GlobalUnlock(medium.hGlobal);
    ReleaseStgMedium(&medium);

    FORMATETC content{CLIPFORMAT(RegisterClipboardFormat(CFSTR_FILECONTENTS)), nullptr,
                      DVASPECT_CONTENT, 1, TYMED_ISTREAM};
    assert(object->QueryGetData(&content) == DV_E_LINDEX);
    content.lindex = 0;
    assert(SUCCEEDED(object->GetData(&content, &medium)));
    STATSTG stat{};
    assert(SUCCEEDED(medium.pstm->Stat(&stat, STATFLAG_NONAME)));
    assert(stat.cbSize.QuadPart == file.bytes.size());
    LARGE_INTEGER move{};
    move.QuadPart = -4;
    assert(SUCCEEDED(medium.pstm->Seek(move, STREAM_SEEK_END, nullptr)));
    char bytes[32]{};
    ULONG count = 0;
    assert(medium.pstm->Read(bytes, 0, &count) == S_OK && count == 0 && file.reads == 0);
    Microsoft::WRL::ComPtr<IStream> clone;
    assert(SUCCEEDED(medium.pstm->Clone(clone.GetAddressOf())));
    assert(medium.pstm->Read(bytes, 9, &count) == S_FALSE && count == 4);
    assert(std::string(bytes, count) == "data" && file.reads == 1);
    assert(clone->Read(bytes, 4, &count) == S_OK && file.reads == 2);
    file.live = false;
    assert(clone->Read(bytes, 1, &count) == STG_E_REVERTED && !count && file.reads == 2);
    assert(object->QueryGetData(&meta) == STG_E_REVERTED);
    ReleaseStgMedium(&medium);
    puts("Virtual clipboard file metadata, seek, repeated reads and revocation passed");
}
