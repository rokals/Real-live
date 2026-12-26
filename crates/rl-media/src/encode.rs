//! Encodeurs vidéo : la carte graphique d'abord, quelle que soit sa marque, et
//! le processeur en dernier recours.
use crate::isolated::{Answer, Question, ask};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::{Dictionary, Error, Packet, Rational, codec, color, encoder, ffi, frame};
use serde::{Deserialize, Serialize};
use std::ffi::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Codec {
    /// Lu partout.
    #[default]
    H264,
    /// Un tiers plus léger à qualité égale.
    Hevc,
    /// Deux fois plus léger ; cartes récentes seulement.
    Av1,
}

impl Codec {
    pub const ALL: [Self; 3] = [Self::H264, Self::Hevc, Self::Av1];

    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC (H.265)",
            Self::Av1 => "AV1",
        }
    }

    /// Débit pour une même qualité, comparé au H.264.
    pub fn weight(self) -> f32 {
        match self {
            Self::H264 => 1.0,
            Self::Hevc => 0.65,
            Self::Av1 => 0.5,
        }
    }
}

/// Qui encode, du plus souhaitable au dernier recours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Maker {
    Nvidia,
    Amd,
    Intel,
    Software,
}

impl Maker {
    pub const ALL: [Self; 4] = [Self::Nvidia, Self::Amd, Self::Intel, Self::Software];

    pub fn label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
            Self::Software => "CPU",
        }
    }
}

/// Un encodeur qui marche sur cette machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Encoder {
    pub codec: Codec,
    pub maker: Maker,
}

/// Noms donnés par FFmpeg, à essayer dans l'ordre.
fn names(codec: Codec, maker: Maker) -> &'static [&'static str] {
    use {Codec::*, Maker::*};
    match (maker, codec) {
        (Nvidia, H264) => &["h264_nvenc"],
        (Nvidia, Hevc) => &["hevc_nvenc"],
        (Nvidia, Av1) => &["av1_nvenc"],
        (Amd, H264) => &["h264_amf"],
        (Amd, Hevc) => &["hevc_amf"],
        (Amd, Av1) => &["av1_amf"],
        (Intel, H264) => &["h264_qsv"],
        (Intel, Hevc) => &["hevc_qsv"],
        (Intel, Av1) => &["av1_qsv"],
        // x264 n'est pas livré avec nous, mais il est meilleur s'il est là.
        (Software, H264) => &["libx264", "libopenh264"],
        // Trop lourds en direct pour un processeur.
        (Software, Hevc | Av1) => &[],
    }
}

/// Ce qu'il faut encoder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wanted {
    pub codec: Codec,
    /// Rien : le meilleur de la machine.
    pub maker: Option<Maker>,
    pub width: u32,
    pub height: u32,
    /// Images par seconde, en fraction.
    pub rate: (u32, u32),
    pub bits_per_second: u64,
    /// Débit constant, sans pointes : pour le réseau.
    pub live: bool,
}

/// Encodeurs qui marchent vraiment ici, et si une carte NVIDIA a un pilote trop
/// vieux pour notre FFmpeg.
static FOUND: OnceLock<(Vec<Encoder>, bool)> = OnceLock::new();
static OUTDATED: AtomicBool = AtomicBool::new(false);

fn found() -> &'static (Vec<Encoder>, bool) {
    FOUND.get_or_init(|| {
        // Un pilote qui plante à l'essai n'est pas retenu, voilà tout.
        let found = match ask(Question::Encoders, |_| true) {
            Ok(Answer::Encoders { found, outdated }) => (found, outdated),
            Err(true) => encoders_here(),
            _ => (vec![Encoder { codec: Codec::H264, maker: Maker::Software }], false),
        };
        log::info!("encodeurs : {:?}", found.0);
        found
    })
}

/// Le premier appel les essaie un par un : à faire hors de l'interface.
pub fn encoders() -> &'static [Encoder] {
    &found().0
}

pub fn nvidia_outdated() -> bool {
    found().1
}

pub(crate) fn encoders_here() -> (Vec<Encoder>, bool) {
    let mut list = Vec::new();
    for codec in Codec::ALL {
        for maker in Maker::ALL {
            let wanted = Wanted {
                codec,
                maker: Some(maker),
                width: 1280,
                height: 720,
                rate: (50, 1),
                bits_per_second: 8_000_000,
                live: false,
            };
            match VideoEncoder::open(&wanted).and_then(|mut e| e.trial()) {
                Ok(()) => list.push(Encoder { codec, maker }),
                Err(e) => log::debug!("{maker:?} {codec:?} : {e}"),
            }
        }
    }
    (list, OUTDATED.load(Relaxed))
}

pub(crate) struct VideoEncoder {
    encoder: encoder::video::Encoder,
    /// Nom de FFmpeg.
    pub name: &'static str,
    pub maker: Maker,
    pixel: Pixel,
    size: (u32, u32),
}

impl VideoEncoder {
    pub fn open(w: &Wanted) -> Result<Self, String> {
        let mut last = "aucun encodeur pour ce format".to_string();
        let makers: Vec<_> = match w.maker {
            Some(m) => vec![m],
            None => encoders().iter().filter(|e| e.codec == w.codec).map(|e| e.maker).collect(),
        };
        for maker in makers {
            for name in names(w.codec, maker) {
                match Self::try_open(w, name, maker) {
                    Ok(e) => return Ok(e),
                    // Un encodeur absent de FFmpeg n'apprend rien à personne.
                    Err(Error::EncoderNotFound) => {}
                    Err(Error::Other { errno }) if errno == ffi::ENOSYS && maker == Maker::Nvidia => {
                        OUTDATED.store(true, Relaxed);
                        last = "pilote NVIDIA trop ancien".into();
                    }
                    Err(e) => last = format!("{name} : {e}"),
                }
            }
        }
        Err(last)
    }

    fn try_open(w: &Wanted, name: &'static str, maker: Maker) -> Result<Self, Error> {
        let codec = encoder::find_by_name(name).ok_or(Error::EncoderNotFound)?;
        let mut video = codec::context::Context::new_with_codec(codec).encoder().video()?;
        let pixel = if maker == Maker::Software { Pixel::YUV420P } else { Pixel::NV12 };
        let rate = Rational::new(w.rate.0 as i32, w.rate.1.max(1) as i32);
        video.set_width(w.width);
        video.set_height(w.height);
        video.set_format(pixel);
        video.set_time_base(rate.invert());
        video.set_frame_rate(Some(rate));
        video.set_aspect_ratio((1, 1));
        video.set_bit_rate(w.bits_per_second as usize);
        let peak = if w.live { w.bits_per_second } else { w.bits_per_second * 3 / 2 };
        video.set_max_bit_rate(peak as usize);
        // Une image complète par seconde : on se déplace vite dans un fichier. Les
        // plateformes de stream en veulent une toutes les deux secondes.
        let second = (w.rate.0 as f64 / w.rate.1.max(1) as f64).round().max(1.0) as u32;
        video.set_gop(if w.live { second * 2 } else { second });
        // Des images dans l'ordre : le fichier démarre à zéro sans correction, que
        // certains logiciels de montage ignorent.
        video.set_max_b_frames(0);
        video.set_colorspace(color::Space::BT709);
        video.set_color_range(color::Range::MPEG);
        video.set_flags(codec::Flags::GLOBAL_HEADER);
        // SAFETY: contexte valide, pas encore ouvert ; champs prévus pour l'appelant.
        unsafe {
            let c = video.as_mut_ptr();
            (*c).color_primaries = ffi::AVColorPrimaries::AVCOL_PRI_BT709;
            (*c).color_trc = ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            (*c).chroma_sample_location = ffi::AVChromaLocation::AVCHROMA_LOC_LEFT;
            let buffer = if w.live { w.bits_per_second } else { w.bits_per_second * 2 };
            (*c).rc_buffer_size = buffer.min(c_int::MAX as u64) as c_int;
            if maker == Maker::Software {
                // L'image est partagée en tranches, une par fil.
                let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
                (*c).thread_count = (cores / 2).clamp(2, 8) as c_int;
                (*c).slices = (*c).thread_count;
            }
        }
        let mut o = Dictionary::new();
        let options: &[(&str, &str)] = match (maker, name) {
            (Maker::Nvidia, _) => &[("preset", "p5"), ("tune", "hq"), ("rc", "vbr"), ("spatial-aq", "1")],
            (Maker::Amd, _) => &[("usage", "transcoding"), ("quality", "balanced"), ("rc", "vbr_peak")],
            (Maker::Intel, _) => &[("preset", "medium")],
            (_, "libx264") => &[("preset", "veryfast")],
            _ => &[("rc_mode", "bitrate"), ("profile", "high")],
        };
        options.iter().for_each(|(k, v)| o.set(k, v));
        // Intel le comprend au débit maximal, égal au débit visé.
        if w.live && matches!(maker, Maker::Nvidia | Maker::Amd) {
            o.set("rc", "cbr");
        }
        let encoder = video.open_as_with(codec, o)?;
        Ok(Self { encoder, name, maker, pixel, size: (w.width, w.height) })
    }

    /// Certains pilotes acceptent tout puis échouent à la première image.
    fn trial(&mut self) -> Result<(), String> {
        let (w, h) = self.size;
        let grey = vec![128u8; (w * h * 3 / 2) as usize];
        let picture = self.picture(&grey).ok_or("image refusée")?;
        let mut packets = 0;
        for n in 0..3 {
            self.send(&picture, n).map_err(|e| e.to_string())?;
            packets += std::iter::from_fn(|| self.receive()).count();
        }
        self.finish().map_err(|e| e.to_string())?;
        packets += std::iter::from_fn(|| self.receive()).count();
        if packets == 3 { Ok(()) } else { Err(format!("{packets} images sur 3")) }
    }

    /// Prépare une image à partir de données NV12 sans marge.
    pub fn picture(&self, nv12: &[u8]) -> Option<frame::Video> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        if nv12.len() < w * h * 3 / 2 {
            return None;
        }
        let (luma, chroma) = nv12.split_at(w * h);
        let mut f = frame::Video::new(self.pixel, self.size.0, self.size.1);
        f.set_color_space(color::Space::BT709);
        f.set_color_range(color::Range::MPEG);
        let stride = f.stride(0);
        for (to, from) in f.data_mut(0).chunks_mut(stride).zip(luma.chunks_exact(w)) {
            to[..w].copy_from_slice(from);
        }
        if self.pixel == Pixel::NV12 {
            let stride = f.stride(1);
            for (to, from) in f.data_mut(1).chunks_mut(stride).zip(chroma.chunks_exact(w)) {
                to[..w].copy_from_slice(from);
            }
        } else {
            for plane in 0..2 {
                let stride = f.stride(plane + 1);
                for (to, from) in f.data_mut(plane + 1).chunks_mut(stride).zip(chroma.chunks_exact(w)) {
                    for (t, pair) in to.iter_mut().zip(from.as_chunks::<2>().0) {
                        *t = pair[plane];
                    }
                }
            }
        }
        Some(f)
    }

    pub fn send(&mut self, picture: &frame::Video, index: i64) -> Result<(), Error> {
        // SAFETY: copie de l'en-tête seulement ; les pixels sont partagés et comptés
        // par FFmpeg, l'encodeur ne fait que les lire.
        let mut f = unsafe { frame::Video::wrap(ffi::av_frame_clone(picture.as_ptr())) };
        f.set_pts(Some(index));
        self.encoder.send_frame(&f)
    }

    pub fn finish(&mut self) -> Result<(), Error> {
        self.encoder.send_eof()
    }

    pub fn receive(&mut self) -> Option<Packet> {
        let mut packet = Packet::empty();
        self.encoder.receive_packet(&mut packet).is_ok().then_some(packet)
    }

    pub fn inner(&self) -> &encoder::video::Encoder {
        &self.encoder
    }

    /// « NVIDIA · HEVC (H.265) ».
    pub fn label(&self, codec: Codec) -> String {
        format!("{} · {}", self.maker.label(), codec.label())
    }
}
