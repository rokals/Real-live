//! Un programme encodé, image et son ensemble : la base commune aux
//! enregistrements et aux streams.
use crate::encode::{Codec, VideoEncoder, Wanted};
use ffmpeg_next::format::sample;
use ffmpeg_next::{ChannelLayout, Error, Packet, Rational, codec, encoder, ffi, format, frame};
use rl_audio::{Frame, RATE};
use std::collections::VecDeque;

pub(crate) const PICTURE: usize = 0;
pub(crate) const SOUND: usize = 1;

/// Description des deux pistes, pour ouvrir un fichier ou une connexion.
#[derive(Clone)]
pub(crate) struct Tracks {
    parameters: [codec::Parameters; 2],
    pub codec: Codec,
    /// Pas de temps de chaque piste à la sortie des encodeurs.
    pub bases: [Rational; 2],
}

impl Tracks {
    /// Crée les pistes. `hvc1` : étiquette du HEVC que lisent les logiciels d'Apple.
    pub fn add_to(&self, output: &mut format::context::Output, hvc1: bool) -> Result<(), Error> {
        for (n, base) in self.bases.into_iter().enumerate() {
            let mut stream = output.add_stream(None::<ffmpeg_next::Codec>)?;
            stream.set_parameters(self.parameters[n].clone());
            stream.set_time_base(base);
            if n == PICTURE {
                stream.set_rate(base.invert());
                stream.set_avg_frame_rate(base.invert());
            }
            // SAFETY: piste neuve ; le conteneur choisit lui-même son étiquette.
            unsafe {
                (*(*stream.as_mut_ptr()).codecpar).codec_tag =
                    if n == PICTURE && hvc1 { u32::from_le_bytes(*b"hvc1") } else { 0 };
            }
        }
        Ok(())
    }

    /// Écrit un paquet, une fois l'en-tête écrit.
    pub fn write(&self, output: &mut format::context::Output, mut p: Packet, n: usize) -> Result<(), Error> {
        let to = output.stream(n).map_or(self.bases[n], |s| s.time_base());
        p.set_stream(n);
        if p.duration() == 0 && n == PICTURE {
            p.set_duration(1);
        }
        p.rescale_ts(self.bases[n], to);
        p.set_position(-1);
        p.write_interleaved(output)
    }
}

pub(crate) struct ProgramEncoder {
    video: VideoEncoder,
    codec: Codec,
    sound: encoder::audio::Encoder,
    /// Dernière image, répétée quand il en manque une : la cadence reste fixe.
    last: Option<frame::Video>,
    /// Prochaine image à encoder.
    next: i64,
    /// Son en attente d'un bloc complet.
    waiting: VecDeque<Frame>,
    samples: i64,
    /// Images répétées faute de mieux.
    pub lost: u64,
    /// Paquets prêts, avec leur piste.
    pub ready: Vec<(usize, Packet)>,
}

impl ProgramEncoder {
    pub fn open(wanted: &Wanted, sound_bits: u64) -> Result<Self, String> {
        let video = VideoEncoder::open(wanted)?;
        let sound = open_sound(sound_bits).map_err(|e| format!("AAC : {e}"))?;
        Ok(Self {
            video,
            codec: wanted.codec,
            sound,
            last: None,
            next: 0,
            waiting: VecDeque::new(),
            samples: 0,
            lost: 0,
            ready: Vec::new(),
        })
    }

    pub fn tracks(&self) -> Tracks {
        let mut parameters = [codec::Parameters::from(self.video.inner()), (&self.sound).into()];
        // SAFETY: copie qui nous appartient. `drain_sound` retire l'amorce du son.
        unsafe { (*parameters[SOUND].as_mut_ptr()).initial_padding = 0 };
        let bases = [self.video.inner().time_base(), Rational::new(1, RATE as i32)];
        Tracks { parameters, codec: self.codec, bases }
    }

    /// « NVIDIA · H.264 ».
    pub fn label(&self) -> String {
        self.video.label(self.codec)
    }

    pub fn name(&self) -> &'static str {
        self.video.name
    }

    pub fn seconds(&self) -> f64 {
        self.next as f64 * f64::from(self.video.inner().time_base())
    }

    /// Ajoute une image NV12, `index` images après la première, et le son écoulé
    /// depuis la précédente. S'il en manque, la dernière est répétée.
    pub fn push(&mut self, nv12: &[u8], index: u64, sound: &[Frame]) -> Result<(), String> {
        let picture = self.video.picture(nv12).ok_or("image d'une taille inattendue")?;
        let index = index as i64;
        // L'image présente bouche aussi un trou de départ.
        let filler = self.last.take().unwrap_or_else(|| picture.clone());
        self.lost += (index - self.next).max(0) as u64;
        let mut encode = || -> Result<(), Error> {
            while self.next < index {
                self.encode(&filler)?;
            }
            if index == self.next {
                self.encode(&picture)?;
            }
            self.waiting.extend(sound);
            self.encode_sound(false)
        };
        encode().map_err(|e| format!("{} : {e}", self.video.name))?;
        self.last = Some(picture);
        Ok(())
    }

    fn encode(&mut self, picture: &frame::Video) -> Result<(), Error> {
        match self.video.send(picture, self.next) {
            // File pleine : elle se vide, et l'image repasse.
            Err(Error::Other { errno }) if errno == ffi::EAGAIN => {
                self.drain_video();
                self.video.send(picture, self.next)?;
            }
            sent => sent?,
        }
        self.next += 1;
        self.drain_video();
        Ok(())
    }

    fn drain_video(&mut self) {
        while let Some(packet) = self.video.receive() {
            self.ready.push((PICTURE, packet));
        }
    }

    fn encode_sound(&mut self, last: bool) -> Result<(), Error> {
        let block = (self.sound.frame_size() as usize).max(1);
        while self.waiting.len() >= block || last && !self.waiting.is_empty() {
            let count = self.waiting.len().min(block);
            let planar = format::Sample::F32(sample::Type::Planar);
            let mut f = frame::Audio::new(planar, count, ChannelLayout::STEREO);
            f.set_rate(RATE);
            f.set_pts(Some(self.samples));
            for c in 0..2 {
                let plane = f.plane_mut::<f32>(c);
                plane.iter_mut().zip(&self.waiting).for_each(|(to, from)| *to = from[c]);
            }
            self.waiting.drain(..count);
            self.samples += count as i64;
            self.sound.send_frame(&f)?;
            self.drain_sound();
        }
        Ok(())
    }

    fn drain_sound(&mut self) {
        let mut packet = Packet::empty();
        while self.sound.receive_packet(&mut packet).is_ok() {
            // L'encodeur commence par un bloc d'amorce, vide, avant zéro : sans lui,
            // image et son démarrent ensemble sans rien avoir à corriger.
            let packet = std::mem::replace(&mut packet, Packet::empty());
            if packet.pts().is_none_or(|t| t >= 0) {
                self.ready.push((SOUND, packet));
            }
        }
    }

    /// Sort tout ce qui reste dans les encodeurs.
    pub fn finish(&mut self) -> Result<(), Error> {
        self.video.finish()?;
        self.drain_video();
        self.encode_sound(true)?;
        self.sound.send_eof()?;
        self.drain_sound();
        Ok(())
    }
}

fn open_sound(bits: u64) -> Result<encoder::audio::Encoder, Error> {
    let aac = encoder::find(codec::Id::AAC).ok_or(Error::EncoderNotFound)?;
    let mut sound = codec::context::Context::new_with_codec(aac).encoder().audio()?;
    sound.set_rate(RATE as i32);
    sound.set_format(format::Sample::F32(sample::Type::Planar));
    sound.set_channel_layout(ChannelLayout::STEREO);
    sound.set_bit_rate(bits as usize);
    sound.set_time_base((1, RATE as i32));
    sound.set_flags(codec::Flags::GLOBAL_HEADER);
    sound.open_as(aac)
}
