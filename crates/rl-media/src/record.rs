//! Enregistrement d'un programme, image et son, dans un fichier qui reste
//! lisible même si la machine s'arrête en plein direct.
use crate::encode::{Codec, Maker, VideoEncoder, Wanted};
use ffmpeg_next::format::sample;
use ffmpeg_next::{ChannelLayout, Dictionary, Error, Packet, Rational, codec, encoder, ffi, format, frame};
use rl_audio::{Frame, RATE};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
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
    video: VideoEncoder,
    codec: Codec,
    sound: encoder::audio::Encoder,
    /// Pas de temps de chaque piste, encodeur puis fichier.
    bases: [(Rational, Rational); 2],
    /// Dernière image, répétée quand il en manque une : la cadence reste fixe.
    last: Option<frame::Video>,
    /// Prochaine image à écrire.
    next: i64,
    /// Son en attente d'un bloc complet.
    waiting: VecDeque<Frame>,
    samples: i64,
    /// Images répétées faute de mieux.
    pub lost: u64,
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
        };
        let video = VideoEncoder::open(&wanted)?;
        let error = |e: Error| format!("{} : {e}", path.display());
        let mut last = Error::Bug;
        // FFmpeg 7.1 et suivants savent réparer le fichier en le refermant ; avant,
        // il reste découpé en morceaux, ce que presque tout sait lire aussi.
        let safe: &[&str] = match settings.container {
            Container::Mp4 => &["+hybrid_fragmented", "+frag_keyframe+delay_moov"],
            Container::Mkv => &[""],
        };
        for flags in safe {
            match Self::start(path, settings.container, flags, &video) {
                Ok((output, sound, bases)) => {
                    log::info!("enregistrement {} : {width}x{height}, {}", path.display(), video.name);
                    return Ok(Self {
                        path: path.to_path_buf(),
                        output,
                        video,
                        codec: settings.codec,
                        sound,
                        bases,
                        last: None,
                        next: 0,
                        waiting: VecDeque::new(),
                        samples: 0,
                        lost: 0,
                    });
                }
                Err(e) => last = e,
            }
        }
        let _ = std::fs::remove_file(path);
        Err(error(last))
    }

    #[allow(clippy::type_complexity)] // Les trois moitiés d'un même objet.
    fn start(
        path: &Path,
        container: Container,
        flags: &str,
        video: &VideoEncoder,
    ) -> Result<(format::context::Output, encoder::audio::Encoder, [(Rational, Rational); 2]), Error> {
        let name = match container {
            Container::Mp4 => "mp4",
            Container::Mkv => "matroska",
        };
        let mut output = format::output_as(path, name)?;
        let aac = encoder::find(codec::Id::AAC).ok_or(Error::EncoderNotFound)?;
        let mut sound = codec::context::Context::new_with_codec(aac).encoder().audio()?;
        sound.set_rate(RATE as i32);
        sound.set_format(format::Sample::F32(sample::Type::Planar));
        sound.set_channel_layout(ChannelLayout::STEREO);
        sound.set_bit_rate(SOUND_BITS as usize);
        sound.set_time_base((1, RATE as i32));
        sound.set_flags(codec::Flags::GLOBAL_HEADER);
        let sound = sound.open_as(aac)?;
        let picture_base = video.inner().time_base();
        {
            let mut stream = output.add_stream(None::<ffmpeg_next::Codec>)?;
            stream.set_parameters(video.inner());
            stream.set_time_base(picture_base);
            stream.set_rate(picture_base.invert());
            stream.set_avg_frame_rate(picture_base.invert());
            // SAFETY: piste neuve ; le conteneur choisit lui-même son étiquette, HEVC à part :
            // les logiciels d'Apple ne lisent que « hvc1 ».
            unsafe {
                let p = (*stream.as_mut_ptr()).codecpar;
                let hevc = (*p).codec_id == ffi::AVCodecID::AV_CODEC_ID_HEVC;
                (*p).codec_tag =
                    if hevc && container == Container::Mp4 { u32::from_le_bytes(*b"hvc1") } else { 0 };
            }
        }
        {
            let mut stream = output.add_stream(None::<ffmpeg_next::Codec>)?;
            stream.set_parameters(&sound);
            stream.set_time_base((1, RATE as i32));
            // SAFETY: piste neuve. `drain_sound` retire l'amorce du son.
            unsafe { (*(*stream.as_mut_ptr()).codecpar).initial_padding = 0 };
        }
        // Une image fixe pèse si peu qu'elle attendrait longtemps en mémoire.
        // SAFETY: contexte valide, réglage prévu pour l'appelant.
        unsafe { (*output.as_mut_ptr()).flush_packets = 1 };
        let mut options = Dictionary::new();
        if !flags.is_empty() {
            options.set("movflags", flags);
        }
        output.write_header_with(options)?;
        let bases = [picture_base, Rational::new(1, RATE as i32)];
        let bases = std::array::from_fn(|n| (bases[n], output.stream(n).map_or(bases[n], |s| s.time_base())));
        Ok((output, sound, bases))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn encoder(&self) -> String {
        self.video.label(self.codec)
    }

    pub fn seconds(&self) -> f64 {
        self.next as f64 * f64::from(self.bases[0].0)
    }

    /// Octets écrits jusqu'ici.
    pub fn bytes(&self) -> u64 {
        // SAFETY: fichier ouvert tant que l'enregistrement vit ; simple lecture.
        unsafe {
            let io = (*self.output.as_ptr()).pb;
            if io.is_null() { 0 } else { (*io).pos.max(0) as u64 }
        }
    }

    /// Ajoute une image NV12, `index` images après la première, et le son écoulé
    /// depuis la précédente. S'il en manque, la dernière est répétée.
    pub fn push(&mut self, nv12: &[u8], index: u64, sound: &[Frame]) -> Result<(), String> {
        let picture = self.video.picture(nv12).ok_or("image d'une taille inattendue")?;
        let index = index as i64;
        // L'image présente bouche aussi un trou de départ.
        let filler = self.last.take().unwrap_or_else(|| picture.clone());
        self.lost += (index - self.next).max(0) as u64;
        let write = |me: &mut Self| -> Result<(), Error> {
            while me.next < index {
                let n = me.next;
                me.encode(&filler, n)?;
            }
            if index == me.next {
                me.encode(&picture, index)?;
            }
            me.waiting.extend(sound);
            me.encode_sound(false)
        };
        write(self).map_err(|e| self.explain(e))?;
        self.last = Some(picture);
        Ok(())
    }

    fn explain(&self, e: Error) -> String {
        match e {
            Error::Other { errno } if errno == NO_SPACE => DISK_FULL.into(),
            e => format!("{} : {e}", self.path.display()),
        }
    }

    fn encode(&mut self, picture: &frame::Video, index: i64) -> Result<(), Error> {
        match self.video.send(picture, index) {
            // File pleine : elle se vide, et l'image repasse.
            Err(Error::Other { errno }) if errno == ffi::EAGAIN => {
                self.drain_video()?;
                self.video.send(picture, index)?;
            }
            sent => sent?,
        }
        self.next = index + 1;
        self.drain_video()
    }

    fn drain_video(&mut self) -> Result<(), Error> {
        while let Some(packet) = self.video.receive() {
            self.write(packet, 0)?;
        }
        Ok(())
    }

    fn write(&mut self, mut packet: Packet, stream: usize) -> Result<(), Error> {
        let (from, to) = self.bases[stream];
        packet.set_stream(stream);
        if packet.duration() == 0 && stream == 0 {
            packet.set_duration(1);
        }
        packet.rescale_ts(from, to);
        packet.set_position(-1);
        packet.write_interleaved(&mut self.output)
    }

    fn encode_sound(&mut self, last: bool) -> Result<(), Error> {
        let block = (self.sound.frame_size() as usize).max(1);
        while self.waiting.len() >= block || last && !self.waiting.is_empty() {
            let count = self.waiting.len().min(block);
            let mut f =
                frame::Audio::new(format::Sample::F32(sample::Type::Planar), count, ChannelLayout::STEREO);
            f.set_rate(RATE);
            f.set_pts(Some(self.samples));
            for c in 0..2 {
                let plane = f.plane_mut::<f32>(c);
                plane.iter_mut().zip(&self.waiting).for_each(|(to, from)| *to = from[c]);
            }
            self.waiting.drain(..count);
            self.samples += count as i64;
            self.sound.send_frame(&f)?;
            self.drain_sound()?;
        }
        Ok(())
    }

    fn drain_sound(&mut self) -> Result<(), Error> {
        let mut packet = Packet::empty();
        while self.sound.receive_packet(&mut packet).is_ok() {
            // L'encodeur commence par un bloc d'amorce, vide, avant zéro : sans lui,
            // image et son démarrent ensemble sans rien avoir à corriger.
            let packet = std::mem::replace(&mut packet, Packet::empty());
            if packet.pts().is_none_or(|t| t >= 0) {
                self.write(packet, 1)?;
            }
        }
        Ok(())
    }

    /// Referme le fichier. Sans cet appel il reste lisible, mais sans index complet.
    pub fn finish(mut self) -> Result<(), String> {
        let close = |me: &mut Self| -> Result<(), Error> {
            me.video.finish()?;
            me.drain_video()?;
            me.encode_sound(true)?;
            me.sound.send_eof()?;
            me.drain_sound()
        };
        // Même après une erreur, on tente de refermer ce qui est écrit.
        let drained = close(&mut self);
        let closed = self.output.write_trailer();
        drained.and(closed).map_err(|e| self.explain(e))
    }
}

/// Seule panne pour laquelle réessayer ne sert à rien.
pub const DISK_FULL: &str = "le disque est plein";

/// ENOSPC, le même numéro partout.
const NO_SPACE: c_int = 28;
