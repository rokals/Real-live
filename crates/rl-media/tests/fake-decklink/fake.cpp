// Faux pilote DeckLink, compilé avec les en-têtes officiels de Blackmagic :
// si nos tables Rust s'écartaient du SDK, les tests planteraient ici.
//
// Scénario : la carte démarre en 1080p50, reconnaît un signal 1080i50, puis
// envoie des images orange. Une seconde carte ne fait que de la sortie.
#include "DeckLinkAPI.h"
#include <atomic>
#include <chrono>
#include <cstdlib>
#include <cstring>
#include <thread>
#include <vector>
#include <cstdio>
#include <string>

static bool same(REFIID a, REFIID b) { return memcmp(&a, &b, sizeof(a)) == 0; }

#define REFCOUNTED                                                             \
    std::atomic<ULONG> refs{1};                                                \
    ULONG AddRef() override { return ++refs; }                                 \
    ULONG Release() override {                                                 \
        ULONG n = --refs;                                                      \
        if (n == 0) delete this;                                               \
        return n;                                                              \
    }
#define NO_QUERY                                                               \
    HRESULT QueryInterface(REFIID, LPVOID*) override { return E_NOINTERFACE; }

struct Mode : IDeckLinkDisplayMode {
    REFCOUNTED NO_QUERY
    BMDDisplayMode mode;
    explicit Mode(BMDDisplayMode m) : mode(m) {}
    HRESULT GetName(const char** n) override { *n = strdup("mode"); return S_OK; }
    BMDDisplayMode GetDisplayMode() override { return mode; }
    long GetWidth() override { return 1920; }
    long GetHeight() override { return 1080; }
    HRESULT GetFrameRate(BMDTimeValue* d, BMDTimeScale* s) override {
        *d = 1000; *s = mode == bmdModeHD1080i50 ? 25000 : 50000; return S_OK;
    }
    BMDFieldDominance GetFieldDominance() override {
        return mode == bmdModeHD1080i50 ? bmdUpperFieldFirst : bmdProgressiveFrame;
    }
    BMDDisplayModeFlags GetFlags() override { return 0; }
};

struct Modes : IDeckLinkDisplayModeIterator {
    REFCOUNTED NO_QUERY
    int n = 0;
    HRESULT Next(IDeckLinkDisplayMode** out) override {
        if (n == 2) { *out = nullptr; return S_FALSE; }
        *out = new Mode(n++ == 0 ? bmdModeHD1080p50 : bmdModeHD1080i50);
        return S_OK;
    }
};

struct Picture : IDeckLinkVideoInputFrame {
    REFCOUNTED NO_QUERY
    // Plus large que l'image : le remplissage ne doit pas se voir.
    static const long row = 1920 * 2 + 64;
    std::vector<unsigned char> data;
    bool signal;
    explicit Picture(bool s) : data(row * 1080, 0), signal(s) {
        for (long y = 0; y < 1080; y++)
            for (long x = 0; x < 960; x++) {
                unsigned char uyvy[4] = {64, 150, 190, 150};
                memcpy(&data[y * row + x * 4], uyvy, 4);
            }
    }
    long GetWidth() override { return 1920; }
    long GetHeight() override { return 1080; }
    long GetRowBytes() override { return row; }
    BMDPixelFormat GetPixelFormat() override { return bmdFormat8BitYUV; }
    BMDFrameFlags GetFlags() override { return signal ? bmdFrameFlagDefault : bmdFrameHasNoInputSource; }
    HRESULT GetBytes(void** b) override { *b = data.data(); return S_OK; }
    HRESULT GetTimecode(BMDTimecodeFormat, IDeckLinkTimecode**) override { return S_FALSE; }
    HRESULT GetAncillaryData(IDeckLinkVideoFrameAncillary**) override { return S_FALSE; }
    HRESULT GetStreamTime(BMDTimeValue*, BMDTimeValue*, BMDTimeScale) override { return S_OK; }
    HRESULT GetHardwareReferenceTimestamp(BMDTimeScale, BMDTimeValue*, BMDTimeValue*) override { return S_OK; }
};

// Image de sortie, avec du remplissage en fin de ligne comme une vraie carte.
struct Canvas : IDeckLinkMutableVideoFrame {
    REFCOUNTED NO_QUERY
    static const long row = 1920 * 2 + 128;
    std::vector<unsigned char> data = std::vector<unsigned char>(row * 1080);
    long GetWidth() override { return 1920; }
    long GetHeight() override { return 1080; }
    long GetRowBytes() override { return row; }
    BMDPixelFormat GetPixelFormat() override { return bmdFormat8BitYUV; }
    BMDFrameFlags GetFlags() override { return bmdFrameFlagDefault; }
    HRESULT GetBytes(void** b) override { *b = data.data(); return S_OK; }
    HRESULT GetTimecode(BMDTimecodeFormat, IDeckLinkTimecode**) override { return S_FALSE; }
    HRESULT GetAncillaryData(IDeckLinkVideoFrameAncillary**) override { return S_FALSE; }
    HRESULT SetFlags(BMDFrameFlags) override { return S_OK; }
    HRESULT SetTimecode(BMDTimecodeFormat, IDeckLinkTimecode*) override { return S_OK; }
    HRESULT SetTimecodeFromComponents(BMDTimecodeFormat, uint8_t, uint8_t, uint8_t, uint8_t, BMDTimecodeFlags) override { return S_OK; }
    HRESULT SetAncillaryData(IDeckLinkVideoFrameAncillary*) override { return S_OK; }
    HRESULT SetTimecodeUserBits(BMDTimecodeFormat, BMDTimecodeUserBits) override { return S_OK; }
};

// Sortie : la dernière image est résumée dans le fichier FAKE_DECKLINK_OUT,
// qui disparaît quand la sortie est coupée. Une seule à la fois, comme en vrai.
static std::atomic<bool> busy{false};
struct Playout : IDeckLinkOutput {
    REFCOUNTED NO_QUERY
    IDeckLink* owner;
    bool enabled = false;
    int shown = 0;
    // Son : ce que la carte joue en ce moment, en millièmes, et sa mémoire.
    std::atomic<int> left{0}, right{0};
    std::atomic<bool> speaking{false};
    std::chrono::steady_clock::time_point began;
    std::atomic<int64_t> wrote{0};
    int64_t played() {
        return std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - began).count() * 48 / 1000;
    }
    explicit Playout(IDeckLink* o) : owner(o) { owner->AddRef(); }
    ~Playout() override { DisableVideoOutput(); owner->Release(); }
    HRESULT DoesSupportVideoMode(BMDVideoConnection c, BMDDisplayMode m, BMDPixelFormat f, BMDVideoOutputConversionMode v,
                                 BMDSupportedVideoModeFlags, BMDDisplayMode*, bool* s) override {
        *s = c == bmdVideoConnectionUnspecified && m == bmdModeHD1080p50 && f == bmdFormat8BitYUV && v == bmdNoVideoOutputConversion;
        return S_OK;
    }
    HRESULT GetDisplayMode(BMDDisplayMode m, IDeckLinkDisplayMode** o) override { *o = new Mode(m); return S_OK; }
    HRESULT GetDisplayModeIterator(IDeckLinkDisplayModeIterator** o) override { *o = new Modes; return S_OK; }
    HRESULT SetScreenPreviewCallback(IDeckLinkScreenPreviewCallback*) override { return S_OK; }
    HRESULT EnableVideoOutput(BMDDisplayMode m, BMDVideoOutputFlags f) override {
        if (m != bmdModeHD1080p50 || f != bmdVideoOutputFlagDefault) return E_INVALIDARG;
        if (busy.exchange(true)) return E_ACCESSDENIED;
        enabled = true; return S_OK;
    }
    HRESULT DisableVideoOutput() override {
        if (enabled) { enabled = false; busy = false; remove(getenv("FAKE_DECKLINK_OUT")); }
        return S_OK;
    }
    HRESULT SetVideoOutputFrameMemoryAllocator(IDeckLinkMemoryAllocator*) override { return S_OK; }
    HRESULT CreateVideoFrame(int32_t w, int32_t h, int32_t r, BMDPixelFormat f, BMDFrameFlags, IDeckLinkMutableVideoFrame** o) override {
        if (w != 1920 || h != 1080 || r != 3840 || f != bmdFormat8BitYUV) return E_INVALIDARG;
        *o = new Canvas; return S_OK;
    }
    HRESULT CreateAncillaryData(BMDPixelFormat, IDeckLinkVideoFrameAncillary**) override { return E_NOTIMPL; }
    HRESULT DisplayVideoFrameSync(IDeckLinkVideoFrame* f) override {
        if (!enabled) return E_FAIL;
        void* b; f->GetBytes(&b);
        const unsigned char* p = (unsigned char*)b + f->GetRowBytes() * 1079 + 1918 * 2;
        const std::string path = getenv("FAKE_DECKLINK_OUT"), temporary = path + ".tmp";
        FILE* o = fopen(temporary.c_str(), "w");
        if (!o) return S_OK;  // Dossier déjà supprimé : l'essai est fini.
        fprintf(o, "%d %d %d %d %d %d", p[0], p[1], p[2], ++shown, left.load(), right.load());
        fclose(o);
        rename(temporary.c_str(), path.c_str());
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
        return S_OK;
    }
    HRESULT ScheduleVideoFrame(IDeckLinkVideoFrame*, BMDTimeValue, BMDTimeValue, BMDTimeScale) override { return E_NOTIMPL; }
    HRESULT SetScheduledFrameCompletionCallback(IDeckLinkVideoOutputCallback*) override { return E_NOTIMPL; }
    HRESULT GetBufferedVideoFrameCount(uint32_t*) override { return E_NOTIMPL; }
    HRESULT EnableAudioOutput(BMDAudioSampleRate r, BMDAudioSampleType t, uint32_t n, BMDAudioOutputStreamType s) override {
        if (!enabled || r != bmdAudioSampleRate48kHz || t != bmdAudioSampleType32bitInteger || n != 2
            || s != bmdAudioOutputStreamContinuous) return E_INVALIDARG;
        speaking = true; began = std::chrono::steady_clock::now(); return S_OK;
    }
    HRESULT DisableAudioOutput() override { speaking = false; return S_OK; }
    HRESULT WriteAudioSamplesSync(void* b, uint32_t n, uint32_t* written) override {
        if (!speaking) return E_FAIL;
        // N'en prend qu'une partie, comme une carte presque pleine.
        *written = n > 100 ? 100 : n;
        const int32_t* s = (int32_t*)b;
        left = int(s[0] / 2147483.648); right = int(s[1] / 2147483.648);
        if (wrote < played()) wrote = played();
        wrote += *written;
        return S_OK;
    }
    HRESULT BeginAudioPreroll() override { return E_NOTIMPL; }
    HRESULT EndAudioPreroll() override { return E_NOTIMPL; }
    HRESULT ScheduleAudioSamples(void*, uint32_t, BMDTimeValue, BMDTimeScale, uint32_t*) override { return E_NOTIMPL; }
    HRESULT GetBufferedAudioSampleFrameCount(uint32_t* n) override {
        const int64_t rest = wrote - played();
        *n = rest > 0 ? uint32_t(rest) : 0; return S_OK;
    }
    HRESULT FlushBufferedAudioSamples() override { return E_NOTIMPL; }
    HRESULT SetAudioCallback(IDeckLinkAudioOutputCallback*) override { return E_NOTIMPL; }
    HRESULT StartScheduledPlayback(BMDTimeValue, BMDTimeScale, double) override { return E_NOTIMPL; }
    HRESULT StopScheduledPlayback(BMDTimeValue, BMDTimeValue*, BMDTimeScale) override { return E_NOTIMPL; }
    HRESULT IsScheduledPlaybackRunning(bool*) override { return E_NOTIMPL; }
    HRESULT GetScheduledStreamTime(BMDTimeScale, BMDTimeValue*, double*) override { return E_NOTIMPL; }
    HRESULT GetReferenceStatus(BMDReferenceStatus*) override { return E_NOTIMPL; }
    HRESULT GetHardwareReferenceClock(BMDTimeScale, BMDTimeValue*, BMDTimeValue*, BMDTimeValue*) override { return E_NOTIMPL; }
    HRESULT GetFrameCompletionReferenceTimestamp(IDeckLinkVideoFrame*, BMDTimeScale, BMDTimeValue*) override { return E_NOTIMPL; }
};

// 40 ms de son. Chaque voie a sa valeur : 1/16, 2/16, 3/16…
struct Sound : IDeckLinkAudioInputPacket {
    REFCOUNTED NO_QUERY
    std::vector<int32_t> data;
    long frames = 1920;
    explicit Sound(int channels) {
        for (long n = 0; n < frames; n++)
            for (int c = 0; c < channels; c++) data.push_back((c + 1) << 27);
    }
    long GetSampleFrameCount() override { return frames; }
    HRESULT GetBytes(void** b) override { *b = data.data(); return S_OK; }
    HRESULT GetPacketTime(BMDTimeValue*, BMDTimeScale) override { return S_OK; }
};

struct Card : IDeckLink, IDeckLinkInput, IDeckLinkProfileAttributes {
    REFCOUNTED
    bool capture;
    std::atomic<bool> running{false};
    std::thread worker;
    IDeckLinkInputCallback* callback = nullptr;
    std::atomic<BMDDisplayMode> mode{bmdModeHD1080p50};
    std::atomic<int> restarts{0};
    explicit Card(bool c) : capture(c) {}

    HRESULT QueryInterface(REFIID id, LPVOID* out) override {
        if (same(id, IID_IDeckLinkInput) && capture) *out = static_cast<IDeckLinkInput*>(this);
        else if (same(id, IID_IDeckLinkOutput) && !capture) { *out = static_cast<IDeckLinkOutput*>(new Playout(static_cast<IDeckLink*>(this))); return S_OK; }
        else if (same(id, IID_IDeckLinkProfileAttributes)) *out = static_cast<IDeckLinkProfileAttributes*>(this);
        else { *out = nullptr; return E_NOINTERFACE; }
        AddRef();
        return S_OK;
    }
    HRESULT GetModelName(const char** n) override { *n = strdup("Fausse carte"); return S_OK; }
    HRESULT GetDisplayName(const char** n) override { *n = strdup(capture ? "Fausse DeckLink (1)" : "Fausse DeckLink (2)"); return S_OK; }

    HRESULT GetFlag(BMDDeckLinkAttributeID id, bool* v) override {
        *v = id == BMDDeckLinkSupportsInputFormatDetection; return S_OK;
    }
    HRESULT GetInt(BMDDeckLinkAttributeID id, int64_t* v) override {
        if (id == BMDDeckLinkPersistentID) { *v = capture ? 0xCAFE : 0xBEEF; return S_OK; }
        if (id == BMDDeckLinkVideoIOSupport) { *v = capture ? bmdDeviceSupportsCapture : bmdDeviceSupportsPlayback; return S_OK; }
        return E_FAIL;
    }
    HRESULT GetFloat(BMDDeckLinkAttributeID, double*) override { return E_FAIL; }
    HRESULT GetString(BMDDeckLinkAttributeID, const char** v) override { *v = strdup("poignee"); return S_OK; }

    HRESULT DoesSupportVideoMode(BMDVideoConnection, BMDDisplayMode, BMDPixelFormat, BMDVideoInputConversionMode,
                                 BMDSupportedVideoModeFlags, BMDDisplayMode*, bool* s) override { *s = true; return S_OK; }
    HRESULT GetDisplayMode(BMDDisplayMode m, IDeckLinkDisplayMode** o) override { *o = new Mode(m); return S_OK; }
    HRESULT GetDisplayModeIterator(IDeckLinkDisplayModeIterator** o) override { *o = new Modes; return S_OK; }
    HRESULT SetScreenPreviewCallback(IDeckLinkScreenPreviewCallback*) override { return S_OK; }
    HRESULT EnableVideoInput(BMDDisplayMode m, BMDPixelFormat f, BMDVideoInputFlags fl) override {
        if (f != bmdFormat8BitYUV || fl != bmdVideoInputEnableFormatDetection) return E_INVALIDARG;
        mode = m; return S_OK;
    }
    HRESULT DisableVideoInput() override { return S_OK; }
    HRESULT GetAvailableVideoFrameCount(uint32_t* n) override { *n = 0; return S_OK; }
    HRESULT SetVideoInputFrameMemoryAllocator(IDeckLinkMemoryAllocator*) override { return S_OK; }
    // Une petite carte : huit voies au plus.
    std::atomic<int> voices{0};
    HRESULT EnableAudioInput(BMDAudioSampleRate r, BMDAudioSampleType t, uint32_t n) override {
        if (r != bmdAudioSampleRate48kHz || t != bmdAudioSampleType32bitInteger || n > 8) return E_INVALIDARG;
        voices = n; return S_OK;
    }
    HRESULT DisableAudioInput() override { return S_OK; }
    HRESULT GetAvailableAudioSampleFrameCount(uint32_t* n) override { *n = 0; return S_OK; }
    HRESULT StartStreams() override {
        if (running.exchange(true)) { restarts++; return S_OK; }
        worker = std::thread([this] {
            Picture* none = new Picture(false);
            Picture* image = new Picture(true);
            Sound* sound = new Sound(voices);
            for (int i = 0; running; i++) {
                if (i == 5) {
                    Mode* m = new Mode(bmdModeHD1080i50);
                    callback->VideoInputFormatChanged(bmdVideoInputDisplayModeChanged, m, bmdDetectedVideoInputYCbCr422);
                    m->Release();
                }
                // Les images ne sont bonnes que si le nouveau format a été appliqué.
                bool ok = restarts > 0 && mode == bmdModeHD1080i50;
                callback->VideoInputFrameArrived(ok ? image : none, voices ? sound : nullptr);
                std::this_thread::sleep_for(std::chrono::milliseconds(40));
            }
            none->Release();
            image->Release();
            sound->Release();
        });
        return S_OK;
    }
    HRESULT StopStreams() override {
        if (running.exchange(false)) worker.join();
        return S_OK;
    }
    HRESULT PauseStreams() override { return S_OK; }
    HRESULT FlushStreams() override { return S_OK; }
    HRESULT SetCallback(IDeckLinkInputCallback* c) override {
        if (c) c->AddRef();
        if (callback) callback->Release();
        callback = c;
        return S_OK;
    }
    HRESULT GetHardwareReferenceClock(BMDTimeScale, BMDTimeValue*, BMDTimeValue*, BMDTimeValue*) override { return S_OK; }
    ~Card() override { StopStreams(); if (callback) callback->Release(); }
};

struct Cards : IDeckLinkIterator {
    REFCOUNTED NO_QUERY
    int n = 0;
    HRESULT Next(IDeckLink** out) override {
        if (n == 2) { *out = nullptr; return S_FALSE; }
        *out = new Card(n++ == 0);
        return S_OK;
    }
};

extern "C" IDeckLinkIterator* CreateDeckLinkIteratorInstance_0004() { return new Cards; }
