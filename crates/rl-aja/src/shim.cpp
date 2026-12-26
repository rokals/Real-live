// Pont minimal entre le SDK AJA et Rust : lister, ouvrir, lire ou écrire, fermer.
// Les suites d'appels suivent les exemples « ntv2capture » et « ntv2player »
// d'AJA (licence MIT).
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
    bool output = false;
    int queued = 0;
    NTV2AudioSystem audio = NTV2_AUDIOSYSTEM_INVALID;
    ULWord voices = 0;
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
        if (c->output) c->card.UnsubscribeOutputVerticalEvent(c->channel);
        else c->card.UnsubscribeInputVerticalEvent(c->channel);
        // En partage, les autres logiciels se servent peut-être encore du reste.
        if (c->multi) c->card.DisableChannel(c->channel);
    }
    if (c->owned) {
        c->card.SetTaskMode(c->saved);
        c->card.ReleaseStreamForApplication(kSignature, int32_t(AJAProcess::GetPid()));
    }
    delete c;
}

// Retrouve la carte ; rend le problème, ou nul.
const char* find(Capture* c, const std::string& wanted) {
    bool here = false;
    for (ULWord n = 0; !here && CNTV2DeviceScanner::GetDeviceAtIndex(n, c->card); n++)
        here = serial(c->card) == wanted;
    if (!here) return "carte introuvable";
    return c->card.IsDeviceReady(false) ? nullptr : "carte pas encore prête";
}

// Prend la carte, ou la partage si elle sait faire plusieurs choses à la fois.
bool reserve(Capture* c) {
    CNTV2Card& card(c->card);
    c->multi = card.features().CanDoMultiFormat();
    ULWord owner = 0;
    int32_t pid = 0;
    card.GetStreamingApplication(owner, pid);
    const bool ours = owner == kSignature && pid == int32_t(AJAProcess::GetPid());
    if (!ours) {
        card.GetTaskMode(c->saved);
        c->owned = card.AcquireStreamForApplication(kSignature, int32_t(AJAProcess::GetPid()));
        if (!c->owned && !c->multi) return false;
        if (c->owned) card.SetTaskMode(NTV2_OEM_TASKS);
    }
    if (c->multi) card.SetMultiFormatMode(true);
    return true;
}

// Prépare le moteur son de la carte pour ce canal ; sans lui, l'image passe quand même.
void prepare_sound(Capture* c) {
    CNTV2Card& card(c->card);
    const int systems = int(card.features().GetNumAudioSystems());
    if (systems < 1) return;
    c->audio = systems > 1 && int(c->channel) < systems ? NTV2ChannelToAudioSystem(c->channel) : NTV2_AUDIOSYSTEM_1;
    c->voices = card.features().GetMaxAudioChannels() >= 16 ? 16 : 8;
    card.SetNumberAudioChannels(c->voices, c->audio);
    card.SetAudioRate(NTV2_AUDIO_48K, c->audio);
    card.SetAudioBufferSize(NTV2_AUDIO_BUFFER_BIG, c->audio);
    card.SetAudioLoopBack(NTV2_AUDIO_LOOPBACK_OFF, c->audio);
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
    if (const char* problem = find(c, wanted)) return fail(error, size, problem), shut(c), nullptr;
    if (!c->card.features().CanDoInputSource(c->source))
        return fail(error, size, "entrée absente de cette carte"), shut(c), nullptr;

    CNTV2Card& card(c->card);
    c->channel = NTV2InputSourceToChannel(c->source);
    if (!reserve(c)) return fail(error, size, "carte occupée par un autre logiciel"), shut(c), nullptr;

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
    prepare_sound(c);
    if (NTV2_IS_VALID_AUDIO_SYSTEM(c->audio)
        && !card.SetAudioSystemInputSource(c->audio, NTV2InputSourceToAudioSource(c->source),
                                           NTV2InputSourceToEmbeddedAudioInput(c->source)))
        c->audio = NTV2_AUDIOSYSTEM_INVALID;
    // Peu d'images dans la carte : chacune ajoute du retard.
    if (!card.AutoCirculateInitForInput(c->channel, 4, c->audio) || !card.AutoCirculateStart(c->channel))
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
// `sound` reçoit le son de cette image, `*heard` octets.
int rl_aja_read(Capture* c, unsigned char* to, int size, int* sound, int room, int* heard) {
    *heard = 0;
    AUTOCIRCULATE_STATUS status;
    if (!c->card.AutoCirculateGetStatus(c->channel, status)) return -1;
    if (status.IsRunning() && status.HasAvailableInputFrame()) {
        AUTOCIRCULATE_TRANSFER transfer;
        transfer.SetVideoBuffer(reinterpret_cast<ULWord*>(to), ULWord(size));
        if (status.WithAudio()) transfer.SetAudioBuffer(reinterpret_cast<ULWord*>(sound), ULWord(room));
        if (!c->card.AutoCirculateTransfer(c->channel, transfer)) return -1;
        if (status.WithAudio()) *heard = int(transfer.GetCapturedAudioByteCount());
        return 1;
    }
    c->card.WaitForInputVerticalInterrupt(c->channel);
    return c->card.GetInputVideoFormat(c->source) == c->format ? 0 : -1;
}

int rl_aja_voices(Capture* c) { return int(c->voices); }

void rl_aja_close(Capture* c) { shut(c); }

void rl_aja_outputs(rl_aja_found found, void* context) {
    CNTV2Card card;
    for (ULWord n = 0; CNTV2DeviceScanner::GetDeviceAtIndex(n, card); n++) {
        if (!card.IsDeviceReady(false) || !card.features().CanDoPlayback()) continue;
        for (int i = 0; i < int(NTV2_NUM_OUTPUTDESTINATIONS); i++) {
            const NTV2OutputDestination d = NTV2OutputDestination(i);
            if (!card.features().CanDoOutputDestination(d)) continue;
            if (!NTV2_OUTPUT_DEST_IS_SDI(d) && !NTV2_OUTPUT_DEST_IS_HDMI(d)) continue;
            const std::string id(serial(card) + "/" + std::to_string(int(d)));
            const std::string name("AJA " + card.GetModelName() + " · " + NTV2OutputDestinationToString(d, true));
            found(context, id.c_str(), name.c_str());
        }
    }
}

// Ouvre une sortie dans ce format exact, sans aucune conversion.
Capture* rl_aja_play(const char* id, int width, int height, int num, int den, char* error, int size) {
    const char* slash = strrchr(id, '/');
    if (!slash) return fail(error, size, "identifiant invalide"), nullptr;
    const NTV2OutputDestination to = NTV2OutputDestination(atoi(slash + 1));
    Capture* c = new Capture;
    c->output = true;
    if (const char* problem = find(c, std::string(id, slash - id)))
        return fail(error, size, problem), shut(c), nullptr;
    CNTV2Card& card(c->card);
    if (!card.features().CanDoOutputDestination(to))
        return fail(error, size, "sortie absente de cette carte"), shut(c), nullptr;

    c->format = NTV2_FORMAT_UNKNOWN;
    for (int i = 1; i < int(NTV2_NUM_FRAMERATES); i++) {
        ULWord n = 0, d = 0;
        const NTV2FrameRate rate = NTV2FrameRate(i);
        // Compare num/den à n/d sans division.
        if (GetFramesPerSecond(rate, n, d) && int64_t(n) * den == int64_t(num) * d)
            c->format = GetFirstMatchingVideoFormat(rate, UWord(height), UWord(width), false, false, false);
    }
    if (c->format == NTV2_FORMAT_UNKNOWN || NTV2_IS_4K_VIDEO_FORMAT(c->format)
        || NTV2_IS_QUAD_QUAD_FORMAT(c->format) || !card.features().CanDoVideoFormat(c->format)) {
        snprintf(error, size, "la carte ne sait pas sortir du %dx%d à %.2f i/s", width, height, double(num) / den);
        return shut(c), nullptr;
    }
    const bool sdi = NTV2_OUTPUT_DEST_IS_SDI(to);
    const NTV2Channel wanted = NTV2OutputDestinationToChannel(to);
    if (!reserve(c)) return fail(error, size, "carte occupée par un autre logiciel"), shut(c), nullptr;

    // Le HDMI accepte n'importe quelle mémoire d'image : on part de la dernière,
    // que les entrées et sorties SDI n'utilisent pas.
    const int stores = int(card.features().GetNumFrameStores());
    for (int i = sdi ? int(wanted) : stores - 1; i >= 0 && i < stores; i--) {
        AUTOCIRCULATE_STATUS status;
        const NTV2Channel channel = NTV2Channel(i);
        if (card.AutoCirculateGetStatus(channel, status) && status.IsStopped()) c->channel = channel;
        if (sdi || NTV2_IS_VALID_CHANNEL(c->channel)) break;
    }
    if (!NTV2_IS_VALID_CHANNEL(c->channel))
        return fail(error, size, "ce connecteur est déjà utilisé"), shut(c), nullptr;

    card.EnableChannel(c->channel);
    card.SetVANCMode(NTV2_VANCMODE_OFF, c->channel);
    card.SetVideoFormat(c->format, false, false, c->channel);
    card.SetFrameBufferFormat(c->channel, kPixels);
    card.SubscribeOutputVerticalEvent(c->channel);
    if (!c->multi) card.SetReference(NTV2_REFERENCE_FREERUN);
    c->layout = NTV2FormatDescriptor(c->format, kPixels);

    const NTV2OutputXptID from(GetFrameStoreOutputXptFromChannel(c->channel, false, false));
    if (sdi && card.features().HasBiDirectionalSDI()) card.SetSDITransmitEnable(wanted, true);
    const NTV2InputXptID connector(sdi ? GetSDIOutputInputXpt(wanted, false) : GetOutputDestInputXpt(to));
    if (!card.Connect(connector, from))
        return fail(error, size, "liaison interne refusée par la carte"), shut(c), nullptr;
    const NTV2Standard standard(GetNTV2StandardFromVideoFormat(c->format));
    if (sdi) {
        card.SetSDIOutputStandard(wanted, standard);
    } else {
        card.SetHDMIOutVideoStandard(standard);
        card.SetHDMIOutVideoFPS(GetNTV2FrameRateFromVideoFormat(c->format));
    }
    card.AutoCirculateStop(c->channel);
    card.WaitForOutputVerticalInterrupt(c->channel, 2);
    prepare_sound(c);
    if (NTV2_IS_VALID_AUDIO_SYSTEM(c->audio)) {
        if (sdi) {
            card.SetSDIOutputAudioSystem(wanted, c->audio);
            card.SetSDIOutputDS2AudioSystem(wanted, c->audio);
        } else {
            card.SetHDMIOutAudioRate(NTV2_AUDIO_48K);
            card.SetHDMIOutAudioFormat(NTV2_AUDIO_FORMAT_LPCM);
            card.SetHDMIOutAudioSource8Channel(NTV2_AudioChannel1_8, c->audio);
        }
    }
    // Peu d'images dans la carte : chacune ajoute du retard.
    if (!card.AutoCirculateInitForOutput(c->channel, 4, c->audio))
        return fail(error, size, "la sortie n'a pas démarré"), shut(c), nullptr;
    return c;
}

// `sound` : le son de cette image, voies entrelacées, `heard` octets.
// 1 : image prise. 0 : sautée, la carte est pleine. -1 : la carte ne répond plus.
int rl_aja_write(Capture* c, const unsigned char* from, int size, const int* sound, int heard) {
    AUTOCIRCULATE_STATUS status;
    for (int attempt = 0; attempt < 2; attempt++) {
        if (!c->card.AutoCirculateGetStatus(c->channel, status)) return -1;
        if (status.CanAcceptMoreOutputFrames()) {
            AUTOCIRCULATE_TRANSFER transfer;
            transfer.SetVideoBuffer(reinterpret_cast<ULWord*>(const_cast<unsigned char*>(from)), ULWord(size));
            if (heard > 0 && NTV2_IS_VALID_AUDIO_SYSTEM(c->audio))
                transfer.SetAudioBuffer(reinterpret_cast<ULWord*>(const_cast<int*>(sound)), ULWord(heard));
            if (!c->card.AutoCirculateTransfer(c->channel, transfer)) return -1;
            // Une image d'avance avant de partir, sinon la première manque.
            if (++c->queued == 2) c->running = c->card.AutoCirculateStart(c->channel);
            return 1;
        }
        c->card.WaitForOutputVerticalInterrupt(c->channel);
    }
    return 0;
}

}  // extern "C"
