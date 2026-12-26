//! Piste son d'un fichier. Elle a son propre fil et suit la position de
//! l'image : c'est toujours l'image qui commande.
use crate::bell::Bell;
use crate::isolated::{self, Outlet, Wanted};
use crate::player::Range;
use ffmpeg_next::software::resampling;
use ffmpeg_next::{Error, Packet, codec, ffi, format, frame, media};
use rl_audio::{Declick, Frame, RATE, SILENCE};
use rl_core::Hold;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// Son décodé d'avance, en échantillons.
const AHEAD: usize = RATE as usize * 6 / 10;
/// Écart toléré entre le son et l'image avant de recaler, en secondes. En
/// dessous, personne ne le remarque ; recaler sans cesse s'entendrait.
const TOLERANCE: f64 = 0.045;

pub(crate) struct Chunk {
    /// Instant dans le média.
    pub time: f64,
    pub frames: Vec<Frame>,
}

impl Chunk {
    fn end(&self) -> f64 {
        self.time + self.frames.len() as f64 / RATE as f64
    }
}

#[derive(Default)]
struct State {
    queue: VecDeque<Chunk>,
    generation: u64,
    seek_to: f64,
    range: Range,
    looping: bool,
    stop: bool,
    /// Le fichier a bien une piste son.
    present: bool,
    /// Fin du son dans le média, une fois atteinte.
    end: Option<f64>,
    /// Jusqu'où le décodeur est allé.
    tail: f64,
    /// Dernière demande transmise à un autre processus.
    served: u64,
    /// La file vient d'être vidée sous le lecteur.
    broken: bool,
}

impl State {
    fn ahead(&self) -> usize {
        self.queue.iter().map(|c| c.frames.len()).sum()
    }
}

#[derive(Default)]
pub(crate) struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    /// Pour le fil qui fait le lien avec un processus de lecture.
    bell: Arc<Bell>,
    /// Présent dans ce processus-là : le son part par ici.
    outlet: Option<Arc<Outlet>>,
}

/// De quoi piloter un son décodé dans un autre processus.
impl Shared {
    pub fn new(bell: Arc<Bell>) -> Self {
        Self { bell, ..Default::default() }
    }

    pub fn remote(outlet: Arc<Outlet>) -> Self {
        Self { outlet: Some(outlet), ..Default::default() }
    }

    fn notify(&self) {
        self.wake.notify_all();
        self.bell.ring();
    }

    pub fn wanted(&self) -> Wanted {
        let mut s = self.state.hold();
        if s.generation != s.served {
            // Ce que ferait le décodeur en voyant une nouvelle demande.
            s.served = s.generation;
            (s.tail, s.end) = (s.seek_to, None);
        }
        let (generation, seek_to, range, looping) = (s.generation, s.seek_to, s.range, s.looping);
        Wanted { generation, seek_to, range, reduce: 1, looping }
    }

    pub fn order(&self, generation: u64, seek_to: f64, range: Range, looping: bool) {
        let mut s = self.state.hold();
        (s.generation, s.seek_to, s.range, s.looping) = (generation, seek_to, range, looping);
        drop(s);
        self.wake.notify_all();
    }

    /// Vrai si la suite est attendue, ou si elle n'intéresse plus personne.
    pub fn has_room(&self, generation: u64) -> bool {
        let s = self.state.hold();
        s.generation != generation || s.ahead() < AHEAD
    }

    pub fn set_present(&self) {
        self.state.hold().present = true;
    }

    pub fn store(&self, generation: u64, chunk: Chunk) {
        let mut s = self.state.hold();
        if s.generation == generation {
            s.tail = chunk.end();
            s.queue.push_back(chunk);
        }
    }

    pub fn ended(&self, generation: u64, at: f64) {
        let mut s = self.state.hold();
        if s.generation == generation {
            s.end = Some(at);
        }
    }

    /// Le décodeur est tombé : le suivant reprendra ici.
    pub fn restart(&self, to: f64) {
        let mut s = self.state.hold();
        s.generation += 1;
        s.seek_to = to;
        s.queue.clear();
        s.broken = true;
    }
}

pub(crate) struct Track {
    shared: Arc<Shared>,
    /// Échantillons déjà lus du premier bloc de la file.
    used: usize,
    /// Prochain instant à lire ; `None` après un silence.
    cursor: Option<f64>,
    /// Instant demandé au décodeur, tant que rien n'en est arrivé.
    waiting: Option<f64>,
    /// Début de ce qui est décodé en ce moment.
    base: f64,
    declick: Declick,
}

impl Track {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self { shared, used: 0, cursor: None, waiting: None, base: 0.0, declick: Declick::default() }
    }

    pub fn present(&self) -> bool {
        self.shared.state.hold().present
    }

    pub fn set_looping(&self, on: bool) {
        self.shared.state.hold().looping = on;
        self.shared.notify();
    }

    /// À suivre d'un `cue`, qui l'applique.
    pub fn set_range(&self, range: Range) {
        self.shared.state.hold().range = range;
    }

    /// Prépare le son à cet endroit, pour qu'il parte sans délai.
    pub fn cue(&mut self, to: f64) {
        let mut s = self.shared.state.hold();
        s.generation += 1;
        s.seek_to = to;
        s.queue.clear();
        drop(s);
        self.shared.notify();
        (self.used, self.cursor, self.waiting, self.base) = (0, None, Some(to), to);
    }

    /// Remplit `out` avec le son qui commence à l'instant `at` du média, ou
    /// s'éteint en douceur si `at` est absent. Rend faux si tout est silencieux.
    pub fn read(&mut self, at: Option<f64>, out: &mut [Frame]) -> bool {
        out.fill(SILENCE);
        let playing = self.cursor.is_some();
        let (filled, jumped) = at.map_or((0, true), |at| self.fill(at, out));
        if filled < out.len() {
            self.cursor = None;
            // Fin du son au milieu du bloc.
            let fade = filled.min(96);
            for (n, f) in out[filled - fade..filled].iter_mut().enumerate() {
                *f = f.map(|v| v * (1.0 - n as f32 / fade as f32));
            }
        }
        if filled == 0 && !playing && self.declick.quiet() {
            return false;
        }
        // Départ, arrêt et recalage : jamais de claquement.
        self.declick.run(out, jumped);
        true
    }

    /// Rend le nombre d'échantillons trouvés, et vrai si le son ne suit pas
    /// directement ce qui précède.
    fn fill(&mut self, at: f64, out: &mut [Frame]) -> (usize, bool) {
        let shared = self.shared.clone();
        let mut s = shared.state.hold();
        if !s.present || self.waiting.is_some() && s.queue.is_empty() {
            return (0, true);
        }
        if std::mem::take(&mut s.broken) {
            (self.used, self.cursor) = (0, None);
        }
        self.waiting = None;
        let (want, jumped) = match self.cursor {
            Some(c) if (c - at).abs() < TOLERANCE => (c, false),
            _ => (at, true),
        };
        let slack = 0.5 / RATE as f64;
        let found = if jumped {
            s.queue.iter().position(|c| c.time - 0.002 <= want && want < c.end())
        } else {
            (!s.queue.is_empty()).then_some(0)
        };
        let Some(n) = found else {
            let last = s.queue.back().map(|c| c.end());
            let soon = |t: f64| want >= t && want - t < 1.0;
            let over = s.end.is_some_and(|e| want + slack >= e);
            // Encore en route, dans un trou du fichier, ou après la fin du son.
            if over || last.map_or(soon(s.tail), soon) {
                if last.is_some_and(|l| want >= l) && !over {
                    s.queue.clear();
                    self.used = 0;
                    shared.notify();
                }
            } else if want < self.base || s.queue.front().is_none_or(|c| c.time <= want) {
                drop(s);
                self.cue(want);
            }
            return (0, true);
        };
        if jumped {
            s.queue.drain(..n);
            let c = &s.queue[0];
            self.used = (((want - c.time) * RATE as f64).round().max(0.0) as usize).min(c.frames.len());
        }
        let mut done = 0;
        let mut cursor = want;
        while done < out.len() {
            let Some(c) = s.queue.front() else { break };
            let from = &c.frames[self.used..];
            let count = from.len().min(out.len() - done);
            out[done..done + count].copy_from_slice(&from[..count]);
            (done, self.used) = (done + count, self.used + count);
            cursor = c.time + self.used as f64 / RATE as f64;
            if self.used == c.frames.len() {
                s.queue.pop_front();
                self.used = 0;
                let Some(next) = s.queue.front() else { break };
                if next.time < cursor - TOLERANCE {
                    // Tour de boucle suivant : on enchaîne sans blanc.
                    self.base = s.range.start;
                } else if next.time > cursor + 0.002 {
                    break;
                }
                cursor = next.time;
            }
        }
        self.cursor = Some(cursor);
        shared.notify();
        (done, jumped)
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        self.shared.state.hold().stop = true;
        self.shared.notify();
    }
}

/// Ramène n'importe quel son décodé en 48 kHz stéréo.
#[derive(Default)]
pub(crate) struct Resampler {
    context: Option<((format::Sample, u32, i32), resampling::Context)>,
}

impl Resampler {
    pub fn run(&mut self, frame: &mut frame::Audio) -> Result<Vec<Frame>, Error> {
        let channels = frame.channels() as i32;
        if frame.channel_layout().is_empty() {
            frame.set_channel_layout(ffmpeg_next::ChannelLayout::default(channels));
        }
        let key = (frame.format(), frame.rate(), channels);
        if self.context.as_ref().is_none_or(|c| c.0 != key) {
            let to = format::Sample::F32(format::sample::Type::Packed);
            let stereo = ffmpeg_next::ChannelLayout::STEREO;
            let layout = frame.channel_layout();
            let context = resampling::Context::get(key.0, layout, key.1, to, stereo, RATE)?;
            self.context = Some((key, context));
        }
        let Some((_, context)) = &mut self.context else { return Err(Error::Bug) };
        let stereo = ffmpeg_next::ChannelLayout::STEREO;
        // SAFETY: contexte et images valides. La place est calculée par FFmpeg,
        // reste du bloc précédent compris : rien ne s'accumule dedans.
        let out = unsafe {
            let room = ffi::swr_get_out_samples(context.as_mut_ptr(), frame.samples() as i32).max(1);
            let packed = format::Sample::F32(format::sample::Type::Packed);
            let mut out = frame::Audio::new(packed, room as usize, stereo);
            out.set_rate(RATE);
            let r = ffi::swr_convert_frame(context.as_mut_ptr(), out.as_mut_ptr(), frame.as_ptr());
            if r < 0 {
                return Err(Error::from(r));
            }
            out
        };
        let bytes = &out.data(0)[..out.samples() * 8];
        let value = |b: &[u8]| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]);
        Ok(bytes.as_chunks::<8>().0.iter().map(|b| [value(&b[..4]), value(&b[4..])]).collect())
    }
}

/// Niveau d'un fichier, ou d'un morceau : (LUFS, crête en facteur). Lit tout le son :
/// à faire sur un fil à part. `progress` reçoit l'instant atteint et rend faux
/// pour abandonner.
pub fn measure(
    path: &Path,
    range: Range,
    mut progress: impl FnMut(f64) -> bool,
) -> Result<Option<(f32, f32)>, String> {
    let apart = isolated::measure(path, range, &mut progress);
    apart.unwrap_or_else(|| measure_here(path, range, progress))
}

pub(crate) fn measure_here(
    path: &Path,
    range: Range,
    progress: impl FnMut(f64) -> bool,
) -> Result<Option<(f32, f32)>, String> {
    scan(path, range, progress).map_err(|e| e.to_string())
}

fn scan(
    path: &Path,
    range: Range,
    mut progress: impl FnMut(f64) -> bool,
) -> Result<Option<(f32, f32)>, Error> {
    let mut input = format::input(path)?;
    let stream = input.streams().best(media::Type::Audio).ok_or(Error::StreamNotFound)?;
    let (index, base) = (stream.index(), f64::from(stream.time_base()));
    let mut decoder = codec::context::Context::from_parameters(stream.parameters())?.decoder().audio()?;
    for mut s in input.streams_mut() {
        if s.index() != index {
            // SAFETY: champ prévu pour être écrit par l'appelant.
            unsafe { (*s.as_mut_ptr()).discard = ffi::AVDiscard::AVDISCARD_ALL };
        }
    }
    if range.start > 0.0 {
        rewind(&mut input, &mut decoder, range.start);
    }
    let (mut resampler, mut loudness) = (Resampler::default(), rl_audio::Loudness::default());
    let mut raw = frame::Audio::empty();
    loop {
        let mut packet = Packet::empty();
        let ended = match packet.read(&mut input) {
            Ok(()) if packet.stream() == index => {
                let _ = decoder.send_packet(&packet);
                false
            }
            Ok(()) => continue,
            Err(_) => decoder.send_eof().map(|_| true).unwrap_or(true),
        };
        let mut over = ended;
        while decoder.receive_frame(&mut raw).is_ok() {
            let time = raw.timestamp().map_or(range.start, |t| t as f64 * base);
            let frames = resampler.run(&mut raw)?;
            if time >= range.end || !progress(time) {
                over = true;
                break;
            }
            if time >= range.start {
                loudness.feed(&frames);
            }
        }
        if over {
            return Ok(loudness.integrated().map(|l| (l, loudness.peak)));
        }
    }
}

/// Décode ici, sur son propre fil.
pub(crate) fn spawn(path: PathBuf, shared: Arc<Shared>) {
    if let Err(e) = std::thread::Builder::new().name("son".into()).spawn(move || run(&path, &shared)) {
        log::error!("fil du son : {e}");
    }
}

pub(crate) fn run(path: &Path, shared: &Shared) {
    if let Err(e) = decode(path, shared)
        && e != Error::StreamNotFound
    {
        log::warn!("son de {} : {e}", path.display());
    }
}

fn decode(path: &Path, shared: &Shared) -> Result<(), Error> {
    let mut input = format::input(path)?;
    let cover = format::stream::Disposition::ATTACHED_PIC;
    let begin = |s: &format::stream::Stream| match s.start_time() {
        ffi::AV_NOPTS_VALUE => 0.0,
        t => t as f64 * f64::from(s.time_base()),
    };
    // Le même zéro que pour l'image : les décalages voulus par le fichier restent.
    let picture = input.streams().best(media::Type::Video).filter(|s| !s.disposition().contains(cover));
    let stream = input.streams().best(media::Type::Audio).ok_or(Error::StreamNotFound)?;
    let start = picture.as_ref().map_or_else(|| begin(&stream), begin);
    let (index, base) = (stream.index(), f64::from(stream.time_base()));
    let mut decoder = codec::context::Context::from_parameters(stream.parameters())?.decoder().audio()?;
    for mut s in input.streams_mut() {
        if s.index() != index {
            // SAFETY: champ prévu pour être écrit par l'appelant.
            unsafe { (*s.as_mut_ptr()).discard = ffi::AVDiscard::AVDISCARD_ALL };
        }
    }
    shared.set_present();
    if let Some(o) = &shared.outlet {
        o.sound_present();
    }

    let mut resampler = Resampler::default();
    let mut generation = 0;
    let mut target = 0.0;
    let mut range = Range::default();
    // Instant de la suite ; suivi à l'échantillon près, les horodatages arrondis
    // de certains fichiers hacheraient le son.
    let mut next: Option<f64> = None;
    let mut raw = frame::Audio::empty();
    loop {
        // Place dans la file, ou nouvelle recherche.
        let restart = {
            let mut s = shared.state.hold();
            loop {
                if s.stop {
                    return Ok(());
                }
                if s.generation != generation {
                    generation = s.generation;
                    s.tail = s.seek_to;
                    s.end = None;
                    range = s.range;
                    break Some(s.seek_to);
                }
                if s.ahead() < AHEAD {
                    break None;
                }
                s = shared.wake.wait(s).unwrap();
            }
        };
        if let (Some(o), None) = (&shared.outlet, restart) {
            o.sound_room(generation);
            // Une recherche a pu arriver pendant l'attente.
            if shared.state.hold().generation != generation {
                continue;
            }
        }
        if let Some(to) = restart {
            rewind(&mut input, &mut decoder, to + start);
            (target, next) = (to, None);
        }
        let mut packet = Packet::empty();
        let mut ended = match packet.read(&mut input) {
            Ok(()) if packet.stream() == index => {
                if let Err(e) = decoder.send_packet(&packet) {
                    log::debug!("paquet son ignoré : {e}");
                }
                false
            }
            Ok(()) => continue,
            Err(_) => {
                let _ = decoder.send_eof();
                true
            }
        };
        while decoder.receive_frame(&mut raw).is_ok() {
            let stamp = raw.timestamp().map(|t| t as f64 * base - start);
            let time = match (next, stamp) {
                (Some(n), Some(t)) if (n - t).abs() > 0.03 => t,
                (Some(n), _) => n,
                (None, t) => t.unwrap_or(target),
            };
            let frames = resampler.run(&mut raw)?;
            let mut chunk = Chunk { time, frames };
            next = Some(chunk.end().min(range.end));
            // Au-delà du point de fin, le fichier est fini pour nous.
            let keep = ((range.end - time).max(0.0) * RATE as f64).round();
            if keep <= chunk.frames.len() as f64 {
                chunk.frames.truncate(keep as usize);
                ended = true;
            }
            if chunk.frames.is_empty() || chunk.end() <= target {
                continue;
            }
            // Le tour de boucle reprend pile au point de départ.
            if target == range.start && chunk.time < target {
                let extra = ((target - chunk.time) * RATE as f64).round() as usize;
                chunk.frames.drain(..extra.min(chunk.frames.len()));
                chunk.time = target;
            }
            match &shared.outlet {
                Some(o) => o.sound(generation, chunk.time, &chunk.frames),
                None => shared.store(generation, chunk),
            }
        }
        if !ended {
            continue;
        }
        // Fin du fichier : on attend, ou on repart pour un tour.
        let mut s = shared.state.hold();
        s.end = next.or(s.end).or(Some(target));
        if let (Some(o), Some(at)) = (&shared.outlet, s.end) {
            o.sound_end(generation, at);
        }
        let empty = next.is_none() && target == range.start;
        loop {
            if s.stop || s.generation != generation {
                break;
            }
            if s.looping && !empty {
                drop(s);
                target = range.start;
                rewind(&mut input, &mut decoder, target + start);
                next = None;
                break;
            }
            s = shared.wake.wait(s).unwrap();
        }
    }
}

fn rewind(input: &mut format::context::Input, decoder: &mut codec::decoder::Audio, to: f64) {
    let ts = (to * ffi::AV_TIME_BASE as f64) as i64;
    if input.seek(ts, ..ts + 1).is_err() {
        let _ = input.seek(0, ..);
    }
    decoder.flush();
}
