#pragma once
// OLE virtual files are owned by a dedicated STA, never the RTC pump or UI.
// Requesting descriptors, enumerating formats and obtaining a stream are
// metadata operations. Only a non-empty IStream::Read asks the peer for data.
#include <windows.h>
#include <ole2.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <wrl/client.h>
#include <algorithm>
#include <atomic>
#include <cstdint>
#include <limits>
#include <memory>
#include <new>
#include <vector>
#pragma comment(lib, "shell32.lib")
#pragma comment(lib, "shlwapi.lib")
#pragma comment(lib, "ole32.lib")

namespace clipboard_files {
struct Entry {
    const wchar_t *name;
    uint64_t size;
};
using Active = bool (*)(const void *);
using Read = bool (*)(const void *, size_t, uint64_t, unsigned char *, size_t);
using Published = void (*)(const void *);

struct Source {
    const void *context;
    Active active;
    Read read;
    std::vector<FILEDESCRIPTORW> items;
    HWND owner = nullptr;
    bool live() const {
        return context && active(context) && (!owner || GetClipboardOwner() == owner);
    }
    uint64_t size(size_t index) const {
        auto &item = items[index];
        return (uint64_t(item.nFileSizeHigh) << 32) | item.nFileSizeLow;
    }
};

class Stream final : public IStream {
    std::atomic<ULONG> refs{1};
    std::shared_ptr<Source> source;
    size_t index;
    uint64_t pos;
public:
    Stream(std::shared_ptr<Source> data, size_t i, uint64_t offset = 0) :
        source(std::move(data)), index(i), pos(offset) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void **p) override {
        if (!p) return E_POINTER;
        *p = nullptr;
        if (id != IID_IUnknown && id != IID_IStream && id != IID_ISequentialStream) return E_NOINTERFACE;
        *p = static_cast<IStream *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG n = --refs;
        if (!n) delete this;
        return n;
    }
    HRESULT STDMETHODCALLTYPE Read(void *out, ULONG n, ULONG *received) override {
        if (received) *received = 0;
        if (!source->live()) return STG_E_REVERTED;
        if (!out && n) return STG_E_INVALIDPOINTER;
        const uint64_t length = source->size(index);
        const auto count = pos >= length ? 0UL : ULONG(std::min<uint64_t>(n, length - pos));
        if (count && (!source->read(source->context,index,pos,static_cast<unsigned char *>(out),count)
                      || !source->live()))
            return STG_E_READFAULT;
        if (received) *received = count;
        pos += count;
        return count == n ? S_OK : S_FALSE;
    }
    HRESULT STDMETHODCALLTYPE Seek(LARGE_INTEGER move, DWORD origin, ULARGE_INTEGER *result) override {
        if (!source->live()) return STG_E_REVERTED;
        if (origin > STREAM_SEEK_END) return STG_E_INVALIDFUNCTION;
        const auto base = origin == STREAM_SEEK_CUR ? pos : origin == STREAM_SEEK_END ? source->size(index) : 0;
        const auto delta = move.QuadPart;
        if (delta < -INT64(base) || delta > INT64_MAX - INT64(base)) return STG_E_INVALIDFUNCTION;
        pos = uint64_t(INT64(base) + delta);
        if (result) result->QuadPart = pos;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Stat(STATSTG *stat, DWORD flags) override {
        if (!stat) return E_POINTER;
        if (!source->live()) return STG_E_REVERTED;
        *stat = {};
        stat->type = STGTY_STREAM;
        stat->cbSize.QuadPart = source->size(index);
        stat->grfMode = STGM_READ;
        if (!(flags & STATFLAG_NONAME)) return SHStrDupW(source->items[index].cFileName, &stat->pwcsName);
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE CopyTo(IStream *dest, ULARGE_INTEGER n, ULARGE_INTEGER *got,
                                     ULARGE_INTEGER *put) override {
        if (!dest) return STG_E_INVALIDPOINTER;
        if (got) got->QuadPart = 0;
        if (put) put->QuadPart = 0;
        constexpr ULONG block = 256 * 1024;
        auto buf = std::unique_ptr<BYTE[]>(new (std::nothrow) BYTE[block]);
        if (!buf) return E_OUTOFMEMORY;
        uint64_t done = 0;
        while (done < n.QuadPart) {
            ULONG size = ULONG(std::min<uint64_t>(block, n.QuadPart - done)), read = 0, written = 0;
            HRESULT hr = Read(buf.get(),size,&read);
            if (FAILED(hr)) return hr;
            if (got) got->QuadPart += read;
            if (!read) return S_FALSE;
            hr = dest->Write(buf.get(),read,&written);
            if (put) put->QuadPart += written;
            if (FAILED(hr)) return hr;
            if (written != read) return STG_E_WRITEFAULT;
            done += written;
        }
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Clone(IStream **clone) override {
        if (!clone) return E_POINTER;
        *clone = new (std::nothrow) Stream(source,index,pos);
        return *clone ? S_OK : E_OUTOFMEMORY;
    }
    HRESULT STDMETHODCALLTYPE Write(const void *,ULONG,ULONG *) override {return STG_E_ACCESSDENIED;}
    HRESULT STDMETHODCALLTYPE SetSize(ULARGE_INTEGER) override {return STG_E_ACCESSDENIED;}
    HRESULT STDMETHODCALLTYPE Commit(DWORD) override {return S_OK;}
    HRESULT STDMETHODCALLTYPE Revert() override {return E_NOTIMPL;}
    HRESULT STDMETHODCALLTYPE LockRegion(ULARGE_INTEGER,ULARGE_INTEGER,DWORD) override {return STG_E_INVALIDFUNCTION;}
    HRESULT STDMETHODCALLTYPE UnlockRegion(ULARGE_INTEGER,ULARGE_INTEGER,DWORD) override {return STG_E_INVALIDFUNCTION;}
};

class Provider final : public IDataObject {
    std::atomic<ULONG> refs{1};
    std::shared_ptr<Source> source;
    const CLIPFORMAT desc = CLIPFORMAT(RegisterClipboardFormat(CFSTR_FILEDESCRIPTORW));
    const CLIPFORMAT content = CLIPFORMAT(RegisterClipboardFormat(CFSTR_FILECONTENTS));
    const CLIPFORMAT effect = CLIPFORMAT(RegisterClipboardFormat(CFSTR_PREFERREDDROPEFFECT));
public:
    explicit Provider(std::shared_ptr<Source> files) : source(std::move(files)) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id,void **out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (id != IID_IUnknown && id != IID_IDataObject) return E_NOINTERFACE;
        *out = static_cast<IDataObject *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override {return ++refs;}
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG n = --refs;
        if (!n) delete this;
        return n;
    }
    HRESULT STDMETHODCALLTYPE QueryGetData(FORMATETC *fmt) override {
        if (!fmt) return E_INVALIDARG;
        if (!source->live()) return STG_E_REVERTED;
        if (fmt->dwAspect != DVASPECT_CONTENT) return DV_E_DVASPECT;
        if (fmt->cfFormat == content) {
            if (fmt->lindex < -1 || fmt->lindex >= LONG(source->items.size())) return DV_E_LINDEX;
            return fmt->tymed & TYMED_ISTREAM ? S_OK : DV_E_TYMED;
        }
        if (fmt->cfFormat == desc || fmt->cfFormat == effect)
            return fmt->tymed & TYMED_HGLOBAL ? S_OK : DV_E_TYMED;
        return DV_E_FORMATETC;
    }
    HRESULT STDMETHODCALLTYPE GetData(FORMATETC *fmt,STGMEDIUM *medium) override {
        if (!fmt || !medium) return E_POINTER;
        *medium = {};
        const auto hr = QueryGetData(fmt);
        if (FAILED(hr)) return hr;
        if (fmt->cfFormat == content) {
            if (fmt->lindex < 0) return DV_E_LINDEX;
            auto stream = new (std::nothrow) Stream(source,size_t(fmt->lindex));
            if (!stream) return E_OUTOFMEMORY;
            medium->tymed = TYMED_ISTREAM;
            medium->pstm = stream;
            return S_OK;
        }
        const auto bytes = fmt->cfFormat == desc ?
            offsetof(FILEGROUPDESCRIPTORW,fgd) + sizeof(FILEDESCRIPTORW) * source->items.size() : sizeof(DWORD);
        auto h = GlobalAlloc(GHND,bytes);
        if (!h) return E_OUTOFMEMORY;
        void *p = GlobalLock(h);
        if (!p) {GlobalFree(h);return E_OUTOFMEMORY;}
        if (fmt->cfFormat == desc) {
            auto group = static_cast<FILEGROUPDESCRIPTORW *>(p);
            group->cItems = UINT(source->items.size());
            std::copy(source->items.begin(),source->items.end(),group->fgd);
        } else {
            *static_cast<DWORD *>(p) = DROPEFFECT_COPY;
        }
        GlobalUnlock(h);
        medium->tymed = TYMED_HGLOBAL;
        medium->hGlobal = h;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE EnumFormatEtc(DWORD direction,IEnumFORMATETC **out) override {
        if (direction != DATADIR_GET) return E_NOTIMPL;
        FORMATETC formats[]={{desc,nullptr,DVASPECT_CONTENT,-1,TYMED_HGLOBAL},
                             {content,nullptr,DVASPECT_CONTENT,0,TYMED_ISTREAM},
                             {effect,nullptr,DVASPECT_CONTENT,-1,TYMED_HGLOBAL}};
        return SHCreateStdEnumFmtEtc(3,formats,out);
    }
    HRESULT STDMETHODCALLTYPE GetCanonicalFormatEtc(FORMATETC *, FORMATETC *out) override {
        if (!out) return E_POINTER;
        out->ptd = nullptr;
        return DATA_S_SAMEFORMATETC;
    }
    HRESULT STDMETHODCALLTYPE GetDataHere(FORMATETC *,STGMEDIUM *) override {return DATA_E_FORMATETC;}
    HRESULT STDMETHODCALLTYPE SetData(FORMATETC *, STGMEDIUM *, BOOL) override {return E_NOTIMPL;}
    HRESULT STDMETHODCALLTYPE DAdvise(FORMATETC *,DWORD,IAdviseSink *,DWORD *) override {return OLE_E_ADVISENOTSUPPORTED;}
    HRESULT STDMETHODCALLTYPE DUnadvise(DWORD) override {return OLE_E_ADVISENOTSUPPORTED;}
    HRESULT STDMETHODCALLTYPE EnumDAdvise(IEnumSTATDATA **) override {return OLE_E_ADVISENOTSUPPORTED;}
};

inline std::atomic<HWND> publisher{};
inline bool current() {
    HWND owner=publisher.load();
    return owner && owner==GetClipboardOwner();
}
inline int serve(const Entry *entries,size_t count,DWORD before,const void *context,Active active,Read read,Published published) {
    if (!entries || !count || count>16) return 0;
    auto source=std::make_shared<Source>();
    source->context=context;source->active=active;source->read=read;
    for(size_t i=0;i<count;i++) {
        FILEDESCRIPTORW file{};
        file.dwFlags=DWORD(FD_FILESIZE|FD_ATTRIBUTES|FD_PROGRESSUI)|DWORD(FD_UNICODE);
        file.dwFileAttributes=FILE_ATTRIBUTE_NORMAL;
        file.nFileSizeHigh=DWORD(entries[i].size>>32);
        file.nFileSizeLow=DWORD(entries[i].size);
        if (wcscpy_s(file.cFileName,entries[i].name)) return 0;
        source->items.push_back(file);
    }
    Microsoft::WRL::ComPtr<IDataObject> object;
    object.Attach(new Provider(source));
    if (!source->live() || before != GetClipboardSequenceNumber()) return -1;
    if (FAILED(OleSetClipboard(object.Get()))) return 0;
    source->owner=GetClipboardOwner();
    publisher.store(source->owner);
    published(context);
    // Keep pumping on this STA while the viewer remains connected. Never
    // flush the clipboard on exit: flushing can materialize every format.
    while(source->live() && OleIsCurrentClipboard(object.Get())==S_OK){
        MSG msg{};
        while(PeekMessageW(&msg,nullptr,0,0,PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        MsgWaitForMultipleObjects(0,nullptr,FALSE,50,QS_ALLINPUT);
    }
    source->context=nullptr;
    HWND old=source->owner;
    publisher.compare_exchange_strong(old,nullptr);
    if(source->owner && GetClipboardOwner()==source->owner && OleIsCurrentClipboard(object.Get())==S_OK)
        OleSetClipboard(nullptr);
    return -1;
}
} // namespace clipboard_files

extern "C" int viewer_publish_files(const clipboard_files::Entry *entries,size_t count,uint32_t before,
    const void *context,clipboard_files::Active active, clipboard_files::Read read, clipboard_files::Published published) {
    if (FAILED(OleInitialize(nullptr))) return 0;
    int status=0;
    try {status=clipboard_files::serve(entries,count,before,context,active,read,published);}
    catch (...) {status=0;}
    OleUninitialize();
    return status;
}
extern "C" bool viewer_owns_files() { return clipboard_files::current(); }
