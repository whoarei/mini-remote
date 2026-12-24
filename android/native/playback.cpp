// Output only. The Rust Opus player owns this stream on its playback thread.
#include <aaudio/AAudio.h>
#include <cstdint>

extern "C" {
void *mr_audio_open(const char *source) {
    if (source) return nullptr;
    AAudioStreamBuilder *builder = nullptr;
    if (AAudio_createStreamBuilder(&builder) != AAUDIO_OK) return nullptr;
    AAudioStreamBuilder_setDirection(builder, AAUDIO_DIRECTION_OUTPUT);
    AAudioStreamBuilder_setSampleRate(builder, 48000);
    AAudioStreamBuilder_setChannelCount(builder, 2);
    AAudioStreamBuilder_setFormat(builder, AAUDIO_FORMAT_PCM_I16);
    AAudioStream *stream = nullptr;
    auto result = AAudioStreamBuilder_openStream(builder, &stream);
    AAudioStreamBuilder_delete(builder);
    if (result != AAUDIO_OK) return nullptr;
    if (AAudioStream_requestStart(stream) == AAUDIO_OK) return stream;
    AAudioStream_close(stream);
    return nullptr;
}
int mr_audio_write(void *context, const int16_t *pcm) {
    auto stream = static_cast<AAudioStream *>(context);
    auto n = AAudioStream_write(stream, pcm, 960, 20000000);
    return n < 0 ? -1 : (n > 0);
}
void mr_audio_close(void *context) {
    AAudioStream_close(static_cast<AAudioStream *>(context));
}
int mr_audio_read(void *, int16_t *) { return -1; }
int mr_audio_devices(char *, int) { return 0; }
}
