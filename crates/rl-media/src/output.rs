//! Sorties vers le monde extérieur : NDI, cartes SDI et HDMI, caméra virtuelle.
use crate::isolated::{Answer, Question, ask};
use crate::{aja, camera, decklink, ndi};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{ffi, frame};
use rl_audio::Frame;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Destination {
    /// Nom de la source sur le réseau.
    Ndi(String),
    DeckLink {
        id: String,
        name: String,
    },
    Aja {
        id: String,
        name: String,
    },
    VirtualCamera,
}

/// Image RVBA opaque à envoyer.
#[derive(Clone, Copy)]
pub struct Shot<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// Octets par ligne.
    pub stride: u32,
    pub rate: (u32, u32),
    /// Son qui va avec, en 48 kHz. Sa longueur varie un peu d'une image à l'autre.
    pub sound: &'a [Frame],
}

impl Shot<'_> {
    pub(crate) fn valid(&self) -> bool {
        let row = self.width as usize * 4;
        row > 0
            && self.height > 0
            && self.stride as usize >= row
            && self.data.len() >= self.stride as usize * (self.height as usize - 1) + row
    }

    pub(crate) fn format(&self) -> Format {
        Format { width: self.width, height: self.height, rate: self.rate }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub width: u32,
    pub height: u32,
    pub rate: (u32, u32),
}

impl Format {
    pub fn fps(&self) -> f64 {
        self.rate.0 as f64 / self.rate.1.max(1) as f64
    }

    pub fn label(&self) -> String {
        format!("{}×{} à {:.2} i/s", self.width, self.height, self.fps())
    }
}

/// Une sortie ouverte. Elle vit sur un seul fil, celui qui l'a créée.
pub trait Output {
    /// Rend la main une fois l'image prise en charge. Une erreur demande de rouvrir.
    fn send(&mut self, shot: Shot) -> Result<(), String>;

    /// Récepteurs connectés, si la sortie sait les compter.
    fn viewers(&self) -> Option<u32> {
        None
    }
}

pub fn open(to: &Destination) -> Result<Box<dyn Output>, String> {
    Ok(match to {
        Destination::Ndi(name) => Box::new(ndi::Sender::open(name)?),
        Destination::DeckLink { id, .. } => Box::new(decklink::Playback::open(id)?),
        Destination::Aja { id, .. } => Box::new(aja::Playback::open(id)),
        Destination::VirtualCamera => Box::new(camera::Camera::open()?),
    })
}

/// Cartes de sortie présentes, et la caméra virtuelle si elle est installée.
/// Peut prendre un instant : à appeler hors de l'interface.
pub fn destinations() -> Vec<Destination> {
    match ask(Question::Destinations, |_| true) {
        Ok(Answer::Destinations(list)) => list,
        Err(true) => destinations_here(),
        _ => Vec::new(),
    }
}

pub(crate) fn destinations_here() -> Vec<Destination> {
    let mut list = decklink::outputs();
    list.extend(aja::outputs());
    list.extend(camera::available().then_some(Destination::VirtualCamera));
    list
}

/// Passe du RVB de l'ordinateur au YUV des cartes et des caméras.
#[derive(Default)]
pub(crate) struct Packer {
    scaler: Option<((Pixel, u32, u32), scaling::Context)>,
    source: Option<frame::Video>,
    out: Option<frame::Video>,
}

impl Packer {
    pub fn run(&mut self, shot: &Shot, to: Pixel) -> Result<&frame::Video, String> {
        if !shot.valid() {
            return Err("image invalide".into());
        }
        let (w, h) = (shot.width, shot.height);
        let key = (to, w, h);
        if self.scaler.as_ref().is_none_or(|s| s.0 != key) {
            let flags = scaling::Flags::BILINEAR;
            let mut ctx =
                scaling::Context::get(Pixel::RGBA, w, h, to, w, h, flags).map_err(|e| e.to_string())?;
            let space = if h >= 720 { ffi::SWS_CS_ITU709 } else { ffi::SWS_CS_ITU601 };
            // SAFETY: contexte valide, table statique de FFmpeg. Plage réduite
            // en sortie, comme l'attendent les cartes.
            unsafe {
                let table = ffi::sws_getCoefficients(space as _);
                ffi::sws_setColorspaceDetails(ctx.as_mut_ptr(), table, 1, table, 0, 0, 1 << 16, 1 << 16);
            }
            self.scaler = Some((key, ctx));
            self.source = Some(frame::Video::new(Pixel::RGBA, w, h));
            self.out = Some(frame::Video::new(to, w, h));
        }
        let (Some(source), Some(out), Some((_, scaler))) =
            (&mut self.source, &mut self.out, &mut self.scaler)
        else {
            unreachable!()
        };
        let (stride, row) = (source.stride(0), w as usize * 4);
        let rows = shot.data.chunks(shot.stride as usize);
        for (to, from) in source.data_mut(0).chunks_mut(stride).zip(rows).take(h as usize) {
            to[..row].copy_from_slice(&from[..row]);
        }
        scaler.run(source, out).map_err(|e| e.to_string())?;
        Ok(out)
    }
}

/// Recopie des lignes entre deux tampons aux pas différents.
pub(crate) fn copy_rows(from: &[u8], from_stride: usize, to: &mut [u8], to_stride: usize, row: usize) {
    for (to, from) in to.chunks_mut(to_stride).zip(from.chunks(from_stride)) {
        to[..row].copy_from_slice(&from[..row]);
    }
}

/// Échantillon en 32 bits, comme l'attendent les cartes.
pub(crate) fn to_int(v: f32) -> i32 {
    // La conversion de Rust s'arrête aux bornes : jamais de débordement.
    (v * (1u32 << 31) as f32) as i32
}
