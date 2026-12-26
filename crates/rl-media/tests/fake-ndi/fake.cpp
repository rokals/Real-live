// Faux runtime NDI, compilé avec les en-têtes officiels (licence MIT) : il
// annonce une source, envoie des images orange à moitié transparentes, et ne
// passe au vert qu'une fois prévenu (tally) qu'il est à l'antenne.
#include <cstddef>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <cstdio>
#include <string>
#include <atomic>
#include <chrono>
#include <thread>
#define PROCESSINGNDILIB_API extern "C"
#define PROCESSINGNDILIB_DEPRECATED
#define NDILIB_CPP_DEFAULT_CONSTRUCTORS 0
#define NDILIB_CPP_DEFAULT_VALUE(a) = (a)
#include "Processing.NDI.structs.h"
#include "Processing.NDI.Find.h"
#include "Processing.NDI.Recv.h"
#include "Processing.NDI.Send.h"

static std::atomic<bool> on_air{false};
static std::atomic<int> alive{0};
static int token;

extern "C" bool NDIlib_initialize(void) { return true; }
NDIlib_find_instance_t NDIlib_find_create_v2(const NDIlib_find_create_t* o) {
    return o && o->show_local_sources ? (NDIlib_find_instance_t)&token : nullptr;
}
const NDIlib_source_t* NDIlib_find_get_current_sources(NDIlib_find_instance_t, uint32_t* n) {
    static NDIlib_source_t s;
    s.p_ndi_name = "REGIE (Caméra 1)";
    s.p_url_address = "10.0.0.7:5961";
    *n = 1;
    return &s;
}
bool NDIlib_find_wait_for_sources(NDIlib_find_instance_t, uint32_t) { return true; }

NDIlib_recv_instance_t NDIlib_recv_create_v3(const NDIlib_recv_create_v3_t* o) {
    if (strcmp(o->source_to_connect_to.p_ndi_name, "REGIE (Caméra 1)") || strcmp(o->p_ndi_recv_name, "Real-Live")
        || strcmp(o->source_to_connect_to.p_url_address, "10.0.0.7:5961")
        || o->color_format != NDIlib_recv_color_format_UYVY_BGRA || o->bandwidth != NDIlib_recv_bandwidth_highest
        || o->allow_video_fields)
        return nullptr;
    alive++;
    return (NDIlib_recv_instance_t)&token;
}
void NDIlib_recv_destroy(NDIlib_recv_instance_t) { alive--; }
NDIlib_frame_type_e NDIlib_recv_capture_v2(NDIlib_recv_instance_t, NDIlib_video_frame_v2_t* v,
                                           NDIlib_audio_frame_v2_t* a, NDIlib_metadata_frame_t*, uint32_t) {
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
    static unsigned turn = 0;
    if (a && turn++ % 2) {
        // Trois voies en 44,1 kHz, espacées plus largement que nécessaire.
        const int n = 1764, wide = n + 16;
        memset(a, 0, sizeof(*a));
        a->sample_rate = 44100; a->no_channels = 3; a->no_samples = n;
        a->channel_stride_in_bytes = wide * sizeof(float);
        a->p_data = (float*)calloc(wide * 3, sizeof(float));
        const float value[3] = {0.3f, 0.6f, -0.2f};
        for (int c = 0; c < 3; c++)
            for (int i = 0; i < n; i++) a->p_data[c * wide + i] = value[c];
        return NDIlib_frame_type_audio;
    }
    const int w = 640, h = 480, stride = w * 4 + 32;
    memset(v, 0, sizeof(*v));
    v->xres = w; v->yres = h;
    v->FourCC = NDIlib_FourCC_type_BGRA;
    v->frame_rate_N = 50; v->frame_rate_D = 1;
    v->picture_aspect_ratio = 16.0f / 9.0f;  // pixels larges
    v->frame_format_type = NDIlib_frame_format_type_progressive;
    v->line_stride_in_bytes = stride;
    v->p_data = (uint8_t*)calloc(1, stride * h);
    for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++) {
            uint8_t* p = v->p_data + y * stride + x * 4;
            p[0] = 0; p[1] = on_air ? 255 : 128; p[2] = on_air ? 0 : 255; p[3] = 128;
        }
    return NDIlib_frame_type_video;
}
void NDIlib_recv_free_video_v2(NDIlib_recv_instance_t, const NDIlib_video_frame_v2_t* v) { free(v->p_data); }
void NDIlib_recv_free_audio_v2(NDIlib_recv_instance_t, const NDIlib_audio_frame_v2_t* a) { free(a->p_data); }
bool NDIlib_recv_set_tally(NDIlib_recv_instance_t, const NDIlib_tally_t* t) { on_air = t->on_program; return true; }
int NDIlib_recv_get_no_connections(NDIlib_recv_instance_t) { return 1; }

// Émission : la dernière image reçue de chaque sortie est résumée dans un
// fichier « <dossier>/<nom> », seul moyen simple de la montrer au test.
// Avec elle, le son : ses valeurs en millièmes et le nombre d'échantillons reçus.
struct NDIlib_send_instance_type { std::string file; int left = 0, right = 0; long samples = 0; };
NDIlib_send_instance_t NDIlib_send_create(const NDIlib_send_create_t* o) {
    if (o->clock_video || o->clock_audio || o->p_groups) return nullptr;
    return new NDIlib_send_instance_type{std::string(getenv("FAKE_NDI_OUT")) + "/" + o->p_ndi_name};
}
void NDIlib_send_destroy(NDIlib_send_instance_t s) { remove(s->file.c_str()); delete s; }
int NDIlib_send_get_no_connections(NDIlib_send_instance_t, uint32_t) { return 2; }
void NDIlib_send_send_video_v2(NDIlib_send_instance_t s, const NDIlib_video_frame_v2_t* v) {
    if (v->FourCC != NDIlib_FourCC_type_RGBX || v->timecode != NDIlib_send_timecode_synthesize
        || v->frame_format_type != NDIlib_frame_format_type_progressive || v->p_metadata) return;
    static std::atomic<unsigned> n{0};
    const uint8_t* p = v->p_data + v->yres / 2 * v->line_stride_in_bytes + v->xres / 2 * 4;
    std::string temporary = s->file + ".tmp";
    FILE* f = fopen(temporary.c_str(), "w");
    if (!f) return;  // Dossier déjà supprimé : l'essai est fini.
    fprintf(f, "%d %d %d %d %d %d %d %u %d %d %ld", v->xres, v->yres, v->frame_rate_N, v->frame_rate_D, p[0], p[1], p[2], ++n,
            s->left, s->right, s->samples);
    fclose(f);
    rename(temporary.c_str(), s->file.c_str());
}
void NDIlib_send_send_audio_v2(NDIlib_send_instance_t s, const NDIlib_audio_frame_v2_t* a) {
    if (a->sample_rate != 48000 || a->no_channels != 2 || a->p_metadata
        || a->channel_stride_in_bytes < a->no_samples * (int)sizeof(float)) return;
    s->left = int(a->p_data[0] * 1000);
    s->right = int(*(const float*)((const char*)a->p_data + a->channel_stride_in_bytes) * 1000);
    s->samples += a->no_samples;
}
