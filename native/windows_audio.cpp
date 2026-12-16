// A stream and its COM interfaces stay on one audio worker for their entire lifetime.
#define NOMINMAX
#include <windows.h>
#include <audioclient.h>
#include <mmdeviceapi.h>
#include <wrl.h>
#include <initguid.h>
#include <functiondiscoverykeys_devpkey.h>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <memory>
#include <new>

namespace {
using namespace Microsoft::WRL;
using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;
constexpr UINT32 frames = 960; // 20 ms of 48 kHz interleaved signed 16-bit stereo
constexpr UINT32 stride = 4;

struct Devices {
    HRESULT apartment = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ComPtr<IMMDeviceEnumerator> list;
    Devices() {
        if (SUCCEEDED(apartment) || apartment == RPC_E_CHANGED_MODE)
            CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&list));
    }
    ~Devices() {
        list.Reset();
        if (SUCCEEDED(apartment))
            CoUninitialize();
    }
};

struct EndpointId {
    LPWSTR value = nullptr;
    ~EndpointId() { CoTaskMemFree(value); }
};

int appendDevice(IMMDevice *device, LPCWSTR id, char *dst, int capacity) {
    int len = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, id, -1, dst, capacity, nullptr, nullptr);
    if (len <= 0 || len >= capacity)
        return -1;
    PROPVARIANT value{};
    ComPtr<IPropertyStore> properties;
    PCWSTR name = L"扬声器";
    if (SUCCEEDED(device->OpenPropertyStore(STGM_READ, &properties)) &&
        SUCCEEDED(properties->GetValue(PKEY_Device_FriendlyName, &value)) && value.vt == VT_LPWSTR &&
        value.pwszVal && *value.pwszVal)
        name = value.pwszVal;
    int size = WideCharToMultiByte(CP_UTF8, 0, name, -1, dst + len, capacity - len, nullptr, nullptr);
    PropVariantClear(&value);
    return size > 0 ? len + size : -1;
}

// Reopen the playback stream when Windows changes its default output. Explicit
// captures never migrate to a different device, even if their endpoint vanishes.
struct DefaultChange final : RuntimeClass<RuntimeClassFlags<ClassicCom>, IMMNotificationClient> {
    std::atomic<bool> changed{false};
    HRESULT STDMETHODCALLTYPE OnDefaultDeviceChanged(EDataFlow flow, ERole role, LPCWSTR) override {
        if (flow == eRender && role == eMultimedia)
            changed = true;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE OnDeviceAdded(LPCWSTR) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnDeviceRemoved(LPCWSTR) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnDeviceStateChanged(LPCWSTR, DWORD) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnPropertyValueChanged(LPCWSTR, const PROPERTYKEY) override { return S_OK; }
};

struct Stream {
    Devices devices;
    ComPtr<DefaultChange> notification;
    ComPtr<IAudioClient> client;
    ComPtr<IAudioCaptureClient> capture;
    ComPtr<IAudioRenderClient> render;
    UINT32 capacity = 0, buffered = 0;
    std::unique_ptr<BYTE[]> staging;
    Clock::time_point silenceAt;

    ~Stream() {
        if (notification)
            devices.list->UnregisterEndpointNotificationCallback(notification.Get());
        if (client)
            client->Stop();
    }
    bool open(const char *id) {
        if (!devices.list)
            return false;
        ComPtr<IMMDevice> device;
        DWORD flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if (id) {
            WCHAR endpoint[1024];
            ComPtr<IMMEndpoint> info;
            EDataFlow flow{};
            if (!*id || !MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, id, -1, endpoint, 1024) ||
                FAILED(devices.list->GetDevice(endpoint, &device)) || FAILED(device.As(&info)) ||
                FAILED(info->GetDataFlow(&flow)) || flow != eRender)
                return false;
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        } else {
            auto watch = Make<DefaultChange>();
            if (watch && SUCCEEDED(devices.list->RegisterEndpointNotificationCallback(watch.Get())))
                notification = watch;
            if (FAILED(devices.list->GetDefaultAudioEndpoint(eRender, eMultimedia, &device)))
                return false;
        }
        WAVEFORMATEX format{WAVE_FORMAT_PCM, 2, 48000, 48000 * stride, stride, 16, 0};
        if (FAILED(device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, &client)) ||
            FAILED(client->Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600000, 0, &format, nullptr)) ||
            FAILED(client->GetBufferSize(&capacity)) || capacity < frames || capacity > 48000)
            return false;
        if (id) {
            staging.reset(new (std::nothrow) BYTE[(capacity + frames) * stride]);
            if (!staging || FAILED(client->GetService(IID_PPV_ARGS(&capture))))
                return false;
        } else if (FAILED(client->GetService(IID_PPV_ARGS(&render)))) {
            return false;
        }
        silenceAt = Clock::now() + 30ms;
        return SUCCEEDED(client->Start());
    }
    int read(int16_t *pcm) {
        // WASAPI packets are indivisible. Keep at most one endpoint buffer plus
        // the incomplete tail of the previous Opus frame.
        while (buffered < frames) {
            BYTE *data = nullptr;
            UINT32 n = 0;
            DWORD flags = 0;
            HRESULT hr = capture->GetBuffer(&data, &n, &flags, nullptr, nullptr);
            if (hr == AUDCLNT_S_BUFFER_EMPTY) {
                // Idle render endpoints may stop producing packets altogether.
                auto now = Clock::now();
                if (now < silenceAt)
                    return 0;
                silenceAt = (now - silenceAt < 20ms ? silenceAt : now) + 20ms;
                memcpy(pcm, staging.get(), buffered * stride);
                memset(pcm + 2 * buffered, 0, (frames - buffered) * stride);
                buffered = 0;
                return 1;
            }
            if (FAILED(hr) || !n || n > capacity)
                return -1;
            if (flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY)
                buffered = 0;
            BYTE *out = staging.get() + buffered * stride;
            if (flags & AUDCLNT_BUFFERFLAGS_SILENT)
                memset(out, 0, n * stride);
            else
                memcpy(out, data, n * stride);
            if (FAILED(capture->ReleaseBuffer(n)))
                return -1;
            buffered += n;
        }
        memcpy(pcm, staging.get(), frames * stride);
        buffered -= frames;
        memmove(staging.get(), staging.get() + frames * stride, buffered * stride);
        silenceAt = Clock::now() + 30ms;
        return 1;
    }
};
} // namespace

extern "C" int mr_audio_devices(char *dst, int capacity) {
    Devices devices;
    ComPtr<IMMDeviceCollection> all;
    UINT count = 0;
    if (!dst || capacity <= 0 || !devices.list ||
        FAILED(devices.list->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE, &all)) ||
        FAILED(all->GetCount(&count)))
        return -1;
    if (!count)
        return 0;
    ComPtr<IMMDevice> first;
    EndpointId defaultId;
    if (FAILED(devices.list->GetDefaultAudioEndpoint(eRender, eMultimedia, &first)) ||
        FAILED(first->GetId(&defaultId.value)))
        return -1;
    int used = appendDevice(first.Get(), defaultId.value, dst, capacity);
    if (used < 0)
        return -1;
    for (UINT i = 0; i < count; ++i) {
        ComPtr<IMMDevice> device;
        EndpointId id;
        if (FAILED(all->Item(i, &device)) || FAILED(device->GetId(&id.value)) ||
            !wcscmp(defaultId.value, id.value))
            continue;
        int n = appendDevice(device.Get(), id.value, dst + used, capacity - used);
        if (n < 0)
            return -1;
        used += n;
    }
    return used;
}

extern "C" void *mr_audio_open(const char *id) {
    std::unique_ptr<Stream> stream(new (std::nothrow) Stream);
    return stream && stream->open(id) ? stream.release() : nullptr;
}

extern "C" int mr_audio_read(void *ctx, int16_t *pcm) {
    auto *s = static_cast<Stream *>(ctx);
    return s && s->capture && pcm ? s->read(pcm) : -1;
}

extern "C" int mr_audio_write(void *ctx, const int16_t *pcm) {
    auto *s = static_cast<Stream *>(ctx);
    UINT32 padding = 0;
    if (!s || !s->render || !pcm || (s->notification && s->notification->changed) ||
        FAILED(s->client->GetCurrentPadding(&padding)))
        return -1;
    if (padding + frames > s->capacity)
        return 0;
    BYTE *data = nullptr;
    if (FAILED(s->render->GetBuffer(frames, &data)))
        return -1;
    memcpy(data, pcm, frames * stride);
    return SUCCEEDED(s->render->ReleaseBuffer(frames, 0)) ? 1 : -1;
}

extern "C" void mr_audio_close(void *ctx) { delete static_cast<Stream *>(ctx); }
