// Pont minimal entre le SDK AJA et Rust : lister les entrées, ouvrir, lire, fermer.
// La suite d'appels suit l'exemple « ntv2capture » d'AJA (licence MIT).
#include "ntv2card.h"
#include "ntv2devicescanner.h"
#include "ntv2signalrouter.h"
#include "ntv2utils.h"
#include "ajabase/system/process.h"
#include <cstdio>
#include <cstring>
#include <string>

namespace {

const ULWord kSignature = NTV2_FOURCC('R', 'l', 'i', 'v');
const NTV2FrameBufferFormat kPixels = NTV2_FBF_8BIT_YCBCR;  // UYVY

struct Capture {
    CNTV2Card card;
    NTV2InputSource source = NTV2_INPUTSOURCE_INVALID;
    NTV2Channel channel = NTV2_CHANNEL_INVALID;
    NTV2VideoFormat format = NTV2_FORMAT_UNKNOWN;
    NTV2FormatDescriptor layout;
    NTV2TaskMode saved = NTV2_TASK_MODE_INVALID;
    bool multi = false;
    bool owned = false;
    bool running = false;
};

std::string serial(CNTV2Card& card) {
    std::string s;
    if (!card.GetSerialNumberString(s) || s.empty())
        s = "index-" + std::to_string(card.GetIndexNumber());
    return s;
}

void fail(char* error, int size, const char* text) { snprintf(error, size, "%s", text); }

void shut(Capture* c) {
    if (c->running) c->card.AutoCirculateStop(c->channel);
    if (NTV2_IS_VALID_CHANNEL(c->channel)) {
        c->card.UnsubscribeInputVerticalEvent(c->channel);
        // En partage, les autres logiciels se servent peut-être encore du reste.
        if (c->multi) c->card.DisableChannel(c->channel);
    }
    if (c->owned) {
        c->card.SetTaskMode(c->saved);
        c->card.ReleaseStreamForApplication(kSignature, int32_t(AJAProcess::GetPid()));
    }
    delete c;
}

}  // namespace

extern "C" {

typedef void (*rl_aja_found)(void* context, const char* id, const char* name);

void rl_aja_list(rl_aja_found found, void* context) {
    CNTV2Card card;
    for (ULWord n = 0; CNTV2DeviceScanner::GetDeviceAtIndex(n, card); n++) {
        if (!card.IsDeviceReady(false) || !card.features().CanDoCapture()) continue;
        for (int i = 0; i < int(NTV2_NUM_INPUTSOURCES); i++) {
            const NTV2InputSource s = NTV2InputSource(i);
            if (!card.features().CanDoInputSource(s)) continue;
            if (!NTV2_INPUT_SOURCE_IS_SDI(s) && !NTV2_INPUT_SOURCE_IS_HDMI(s)) continue;
            const std::string id(serial(card) + "/" + std::to_string(int(s)));
            const std::string name("AJA " + card.GetModelName() + " · " + NTV2InputSourceToString(s, true));
            found(context, id.c_str(), name.c_str());
        }
    }
}

// Nul en cas d'échec, `error` dit pourquoi. `*silent` : la carte va bien, mais
// aucun signal n'arrive sur cette entrée.
Capture* rl_aja_open(const char* id, int* silent, char* error, int size) {
    *silent = 0;
    const char* slash = strrchr(id, '/');
    if (!slash) return fail(error, size, "identifiant invalide"), nullptr;
    const std::string wanted(id, slash - id);
    Capture* c = new Capture;
    c->source = NTV2InputSource(atoi(slash + 1));
    bool here = false;
    for (ULWord n = 0; !here && CNTV2DeviceScanner::GetDeviceAtIndex(n, c->card); n++)
        here = serial(c->card) == wanted;
    if (!here) return fail(error, size, "carte introuvable"), shut(c), nullptr;
    if (!c->card.IsDeviceReady(false)) return fail(error, size, "carte pas encore prête"), shut(c), nullptr;
    if (!c->card.features().CanDoInputSource(c->source))
        return fail(error, size, "entrée absente de cette carte"), shut(c), nullptr;

    CNTV2Card& card(c->card);
    c->channel = NTV2InputSourceToChannel(c->source);
    // Plusieurs entrées d'une même carte à la fois : c'est le mode partagé.
    c->multi = card.features().CanDoMultiFormat();
    ULWord owner = 0;
    int32_t pid = 0;
    card.GetStreamingApplication(owner, pid);
    const bool ours = owner == kSignature && pid == int32_t(AJAProcess::GetPid());
    if (!ours) {
        card.GetTaskMode(c->saved);
        c->owned = card.AcquireStreamForApplication(kSignature, int32_t(AJAProcess::GetPid()));
        if (!c->owned && !c->multi)
            return fail(error, size, "carte occupée par un autre logiciel"), shut(c), nullptr;
        if (c->owned) card.SetTaskMode(NTV2_OEM_TASKS);
    }
    if (c->multi) card.SetMultiFormatMode(true);

    card.EnableChannel(c->channel);
    card.EnableInputInterrupt(c->channel);
    card.SubscribeInputVerticalEvent(c->channel);
    card.SubscribeOutputVerticalEvent(NTV2_CHANNEL1);
    const bool sdi = NTV2_INPUT_SOURCE_IS_SDI(c->source);
    if (sdi && card.features().HasBiDirectionalSDI()) {
        bool sending = true;
        card.GetSDITransmitEnable(c->channel, sending);
        if (sending) {
            card.SetSDITransmitEnable(c->channel, false);
            card.WaitForOutputVerticalInterrupt(NTV2_CHANNEL1, 10);
        }
    }
    c->format = card.GetInputVideoFormat(c->source);
    if (c->format == NTV2_FORMAT_UNKNOWN) {
        *silent = 1;
        return fail(error, size, "pas de signal"), shut(c), nullptr;
    }
    if (!card.features().CanDoVideoFormat(c->format))
        return fail(error, size, "format non pris en charge par la carte"), shut(c), nullptr;
    if (NTV2_IS_4K_VIDEO_FORMAT(c->format) || NTV2_IS_QUAD_QUAD_FORMAT(c->format))
        return fail(error, size, "UHD pas encore prise en charge sur AJA : règle la source en 1080p"), shut(c), nullptr;

    if (!c->multi) card.SetReference(NTV2_REFERENCE_FREERUN);
    card.SetVideoFormat(c->format, false, false, c->channel);
    card.SetVANCMode(NTV2_VANCMODE_OFF, c->channel);
    card.SetFrameBufferFormat(c->channel, kPixels);
    c->layout = NTV2FormatDescriptor(c->format, kPixels);

    NTV2LHIHDMIColorSpace space(NTV2_LHIHDMIColorSpaceYCbCr);
    if (!sdi) card.GetHDMIInputColor(space, c->channel);
    const bool rgb = !sdi && space == NTV2_LHIHDMIColorSpaceRGB;
    const NTV2OutputXptID from(GetInputSourceOutputXpt(c->source, false, rgb, 0));
    const NTV2InputXptID store(GetFrameStoreInputXptFromChannel(c->channel));
    bool routed;
    if (rgb) {
        // Un ordinateur en HDMI envoie du RVB : la carte le convertit elle-même.
        routed = card.Connect(GetCSCInputXptFromChannel(c->channel), from)
              && card.Connect(store, GetCSCOutputXptFromChannel(c->channel, false, false));
    } else {
        routed = card.Connect(store, from);
    }
    if (!routed) return fail(error, size, "liaison interne refusée par la carte"), shut(c), nullptr;

    card.AutoCirculateStop(c->channel);
    // Peu d'images dans la carte : chacune ajoute du retard.
    if (!card.AutoCirculateInitForInput(c->channel, 4) || !card.AutoCirculateStart(c->channel))
        return fail(error, size, "la capture n'a pas démarré"), shut(c), nullptr;
    c->running = true;
    return c;
}

struct Info {
    int width, height, stride;
    int interlaced, top_first;
};

void rl_aja_info(Capture* c, Info* out) {
    out->width = int(c->layout.GetRasterWidth());
    out->height = int(c->layout.GetVisibleRasterHeight());
    out->stride = int(c->layout.GetBytesPerRow());
    out->interlaced = !NTV2_VIDEO_FORMAT_HAS_PROGRESSIVE_PICTURE(c->format);
    // Seule la SD américaine commence par la trame du bas.
    out->top_first = c->format != NTV2_FORMAT_525_5994;
}

// 1 : une image copiée. 0 : rien de neuf. -1 : signal changé ou perdu, à rouvrir.
int rl_aja_read(Capture* c, unsigned char* to, int size) {
    AUTOCIRCULATE_STATUS status;
    if (!c->card.AutoCirculateGetStatus(c->channel, status)) return -1;
    if (status.IsRunning() && status.HasAvailableInputFrame()) {
        AUTOCIRCULATE_TRANSFER transfer;
        transfer.SetVideoBuffer(reinterpret_cast<ULWord*>(to), ULWord(size));
        return c->card.AutoCirculateTransfer(c->channel, transfer) ? 1 : -1;
    }
    c->card.WaitForInputVerticalInterrupt(c->channel);
    return c->card.GetInputVideoFormat(c->source) == c->format ? 0 : -1;
}

void rl_aja_close(Capture* c) { shut(c); }

}  // extern "C"
