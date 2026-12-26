//! Enregistrement d'un programme, image et son, dans un fichier qui reste
//! lisible même si la machine s'arrête en plein direct.
use crate::encode::{Codec, Maker, Wanted};
use crate::program::{ProgramEncoder, Tracks};
use ffmpeg_next::{Dictionary, Error, format};
use rl_audio::Frame;
use serde::{Deserialize, Serialize};
use std::ffi::c_int;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    /// Accepté par tous les logiciels de montage.
    #[default]
    Mp4,
    Mkv,
}

impl Container {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordSettings {
    pub codec: Codec,
    /// Rien : le meilleur de la machine.
    pub maker: Option<Maker>,
    /// Débit de l'image, en mégabits par seconde.
    pub megabits: f32,
    pub container: Container,
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self { codec: Codec::H264, maker: None, megabits: 25.0, container: Container::Mp4 }
    }
}

/// Débit du son, sans perte audible.
pub const SOUND_BITS: u64 = 320_000;

pub struct Recorder {
    path: PathBuf,
    output: format::context::Output,
    program: ProgramEncoder,
    tracks: Tracks,
}

impl Recorder {
    /// `size` : dimensions des images NV12 qui viendront.
    pub fn create(
        path: &Path,
        settings: &RecordSettings,
        (width, height): (u32, u32),
        rate: (u32, u32),
    ) -> Result<Self, String> {
        let wanted = Wanted {
            codec: settings.codec,
            maker: settings.maker,
            width,
            height,
            rate,
            bits_per_second: (settings.megabits.clamp(0.5, 500.0) * 1e6) as u64,
            live: false,
        };
        let program = ProgramEncoder::open(&wanted, SOUND_BITS)?;
        let tracks = program.tracks();
        let mut last = Error::Bug;
        // FFmpeg 7.1 et suivants savent réparer le fichier en le refermant ; avant,
        // il reste découpé en morceaux, ce que presque tout sait lire aussi.
        let safe: &[&str] = match settings.container {
            Container::Mp4 => &["+hybrid_fragmented", "+frag_keyframe+delay_moov"],
            Container::Mkv => &[""],
        };
        for flags in safe {
            match start(path, settings.container, flags, &tracks) {
                Ok(output) => {
                    log::info!("enregistrement {} : {width}x{height}, {}", path.display(), program.name());
                    return Ok(Self { path: path.to_path_buf(), output, program, tracks });
                }
                Err(e) => last = e,
            }
        }
        let _ = std::fs::remove_file(path);
        Err(format!("{} : {last}", path.display()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn encoder(&self) -> String {
        self.program.label()
    }

    pub fn seconds(&self) -> f64 {
        self.program.seconds()
    }

    /// Images répétées faute de mieux.
    pub fn lost(&self) -> u64 {
        self.program.lost
    }

    /// Octets écrits jusqu'ici.
    pub fn bytes(&self) -> u64 {
        // SAFETY: fichier ouvert tant que l'enregistrement vit ; simple lecture.
        unsafe {
            let io = (*self.output.as_ptr()).pb;
            if io.is_null() { 0 } else { (*io).pos.max(0) as u64 }
        }
    }

    /// Voir `ProgramEncoder::push`.
    pub fn push(&mut self, nv12: &[u8], index: u64, sound: &[Frame]) -> Result<(), String> {
        self.program.push(nv12, index, sound)?;
        self.write().map_err(|e| self.explain(e))
    }

    fn write(&mut self) -> Result<(), Error> {
        for (n, packet) in self.program.ready.drain(..) {
            self.tracks.write(&mut self.output, packet, n)?;
        }
        Ok(())
    }

    fn explain(&self, e: Error) -> String {
        match e {
            Error::Other { errno } if errno == NO_SPACE => DISK_FULL.into(),
            e => format!("{} : {e}", self.path.display()),
        }
    }

    /// Referme le fichier. Sans cet appel il reste lisible, mais sans index complet.
    pub fn finish(mut self) -> Result<(), String> {
        let drained = self.program.finish().and_then(|()| self.write());
        // Même après une erreur, on tente de refermer ce qui est écrit.
        let closed = self.output.write_trailer();
        drained.and(closed).map_err(|e| self.explain(e))
    }
}

fn start(
    path: &Path,
    container: Container,
    flags: &str,
    tracks: &Tracks,
) -> Result<format::context::Output, Error> {
    let name = match container {
        Container::Mp4 => "mp4",
        Container::Mkv => "matroska",
    };
    let mut output = format::output_as(path, name)?;
    tracks.add_to(&mut output, container == Container::Mp4 && tracks.codec == Codec::Hevc)?;
    // Une image fixe pèse si peu qu'elle attendrait longtemps en mémoire.
    // SAFETY: contexte valide, réglage prévu pour l'appelant.
    unsafe { (*output.as_mut_ptr()).flush_packets = 1 };
    let mut options = Dictionary::new();
    if !flags.is_empty() {
        options.set("movflags", flags);
    }
    output.write_header_with(options)?;
    Ok(output)
}

/// Seule panne pour laquelle réessayer ne sert à rien.
pub const DISK_FULL: &str = "le disque est plein";

/// ENOSPC, le même numéro partout.
const NO_SPACE: c_int = 28;
