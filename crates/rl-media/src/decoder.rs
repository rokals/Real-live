use crate::convert::Converter;
use crate::deinterlace::{Deinterlacer, is_interlaced};
use crate::frame::VideoFrame;
use crate::hardware;
use crate::player::{MediaInfo, MediaKind, Phase, Queued, Range, Shared, SoundInfo, State};
use ffmpeg_next::{Error, Packet, Rational, codec, ffi, format, frame, media};
use rl_core::Hold;
use rl_core::{MemoryBudget, Permit};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Images gardées d'avance : de quoi absorber un pic pendant la lecture, le
/// strict nécessaire pour démarrer sans délai à l'arrêt.
const AHEAD_PLAYING: usize = 8;
const AHEAD_PAUSED: usize = 3;
/// Toujours accordées, même budget épuisé : sinon la source se figerait.
const GUARANTEED: usize = 2;
/// Erreurs d'affilée tolérées du décodeur matériel avant de l'abandonner.
const MAX_HARDWARE_ERRORS: u32 = 8;
/// Plus grand côté envoyé au GPU. Les photos sont réduites avant : inutile
/// d'occuper 100 Mo pour une image affichée en 1080p.
const MAX_VIDEO_SIDE: u32 = 8192;
const MAX_IMAGE_SIDE: u32 = 4096;

pub(crate) fn run(path: &Path, hardware: bool, shared: &Arc<Shared>) {
    match Decoder::open(path, hardware) {
        Ok(Opened::Audio(info)) => ready(path, shared, weigh(path, info)),
        Ok(Opened::Picture(mut d)) => {
            d.info = weigh(path, d.info.clone());
            ready(path, shared, d.info.clone());
            match d.serve(shared) {
                Err(e) if d.info.hardware => {
                    log::warn!("{} : {e}, reprise en décodage logiciel", path.display());
                    drop(d);
                    shared.state.hold().queue.clear();
                    run(path, false, shared);
                }
                Err(e) => fail(path, shared, e),
                Ok(()) => {}
            }
        }
        Err(e) => fail(path, shared, e),
    }
}

fn weigh(path: &Path, info: MediaInfo) -> MediaInfo {
    MediaInfo { bytes: path.metadata().map_or(0, |m| m.len()), ..info }
}

fn ready(path: &Path, shared: &Shared, info: MediaInfo) {
    log::info!("{} : {info:?}", path.display());
    if let Some(o) = &shared.outlet {
        o.opened(info.clone());
    }
    let mut s = shared.state.hold();
    s.info = Some(info);
    s.phase = Phase::Ready;
    s.resync = true;
}

fn fail(path: &Path, shared: &Shared, e: Error) {
    log::error!("{} : {e}", path.display());
    if let Some(o) = &shared.outlet {
        o.failed(e.to_string());
    }
    shared.state.hold().phase = Phase::Failed(e.to_string());
}

enum Opened {
    Picture(Box<Decoder>),
    Audio(MediaInfo),
}

struct Decoder {
    input: format::context::Input,
    decoder: codec::decoder::Video,
    converter: Converter,
    stream: usize,
    time_base: f64,
    start: f64,
    frame_time: f64,
    stream_base: Rational,
    deinterlacer: Option<Deinterlacer>,
    /// Images désentrelacées en attente : il en sort deux par image lue.
    fields: VecDeque<Decoded>,
    info: MediaInfo,
    draining: bool,
    errors: u32,
    /// Fin de la dernière image sortie, en temps du média.
    end: f64,
}

struct Decoded {
    frame: frame::Video,
    time: f64,
    end: f64,
}

/// Raison d'interrompre la production d'images.
pub(crate) enum Interrupt {
    Stop,
    Seek,
}

impl Decoder {
    fn open(path: &Path, hardware: bool) -> Result<Opened, Error> {
        let mut input = format::input(path)?;
        // La pochette d'un morceau est rangée comme une piste vidéo.
        let cover = format::stream::Disposition::ATTACHED_PIC;
        let picture = input.streams().best(media::Type::Video).filter(|s| !s.disposition().contains(cover));
        let Some(stream) = picture else { return audio(&input).map(Opened::Audio) };
        let index = stream.index();
        let time_base = f64::from(stream.time_base());
        let stream_base = stream.time_base();
        let start = match stream.start_time() {
            ffi::AV_NOPTS_VALUE => 0.0,
            t => t as f64 * time_base,
        };
        let rate = Some(stream.avg_frame_rate()).filter(|r| r.numerator() > 0 && r.denominator() > 0);
        let fps = rate.map_or(25.0, f64::from);
        let duration = match (stream.duration(), input.duration()) {
            (d, _) if d > 0 => d as f64 * time_base,
            (_, d) if d > 0 => d as f64 / ffi::AV_TIME_BASE as f64,
            _ => 0.0,
        };
        let quarter_turns = rotation(&stream);

        let mut context = codec::context::Context::from_parameters(stream.parameters())?;
        // Chaque fil de décodage garde une image de plus en mémoire : on n'en
        // ouvre que ce que la définition réclame.
        // SAFETY: lecture d'un champ du contexte tout juste créé.
        let pixels = unsafe { (*context.as_ptr()).width as i64 * (*context.as_ptr()).height as i64 };
        let wanted = if pixels > 2_100_000 { 8 } else { 4 };
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        context.set_threading(codec::threading::Config {
            kind: codec::threading::Type::Frame,
            count: wanted.min(cores),
        });
        // SAFETY: contexte valide, ouvert à la ligne suivante.
        let hardware = hardware && unsafe { hardware::attach(context.as_mut_ptr()) };
        let decoder = context.decoder().video()?;

        let (w, h) = (decoder.width(), decoder.height());
        if w == 0 || h == 0 {
            return Err(Error::InvalidData);
        }
        let sar = Some(decoder.aspect_ratio())
            .filter(|r| r.numerator() > 0 && r.denominator() > 0)
            .map_or(1.0, |r: Rational| f64::from(r) as f32);
        let mut aspect = w as f32 * sar / h as f32;
        if quarter_turns % 2 == 1 {
            aspect = 1.0 / aspect;
        }
        // `image2`, `png_pipe`, `jpeg_pipe`… : les lecteurs d'images de FFmpeg.
        let demuxer = input.format().name().to_string();
        let still = demuxer.starts_with("image2") || demuxer.ends_with("_pipe");
        let info = MediaInfo {
            kind: if still { MediaKind::Image } else { MediaKind::Video },
            width: w,
            height: h,
            fps,
            duration: if still { 0.0 } else { duration },
            aspect,
            quarter_turns,
            hardware,
            codec: decoder.codec().map(|c| c.name().to_string()).unwrap_or_default(),
            container: container(&input),
            bitrate: if still { 0 } else { input.bit_rate().max(0) as u64 },
            bytes: 0,
            pixels: decoder.format().descriptor().map(|d| d.name().to_string()).unwrap_or_default(),
            sound: sound_info(&input),
        };
        // Ne pas lire pour rien le son et les autres pistes.
        for mut s in input.streams_mut() {
            if s.index() != index {
                // SAFETY: champ prévu pour être écrit par l'appelant.
                unsafe { (*s.as_mut_ptr()).discard = ffi::AVDiscard::AVDISCARD_ALL };
            }
        }
        Ok(Opened::Picture(Box::new(Self {
            input,
            decoder,
            converter: Converter::default(),
            stream: index,
            time_base,
            start,
            frame_time: 1.0 / fps,
            stream_base,
            deinterlacer: None,
            fields: VecDeque::new(),
            info,
            draining: false,
            errors: 0,
            end: 0.0,
        })))
    }

    /// Alimente la file jusqu'à l'arrêt du lecteur.
    fn serve(&mut self, shared: &Shared) -> Result<(), Error> {
        let mut generation = 0;
        // Décalage ajouté à chaque tour de boucle : la ligne de temps de sortie
        // avance toujours, le passage de la boucle est donc invisible.
        let mut offset = 0.0;
        let mut target = 0.0;
        // Dernière image passée pendant une recherche, au cas où rien ne suit.
        let mut skipped: Option<Decoded> = None;
        let mut emitted = 0u64;
        // Recul supplémentaire si la recherche a atterri après la cible.
        let mut back = 0.0;
        let mut range = Range::default();
        loop {
            {
                let mut s = shared.state.hold();
                if s.stop {
                    return Ok(());
                }
                if s.generation != generation {
                    generation = s.generation;
                    target = s.seek_to;
                    range = s.range;
                    drop(s);
                    self.seek(target)?;
                    (offset, skipped, emitted, back) = (0.0, None, 0, 0.0);
                    s = shared.state.hold();
                    if s.generation != generation {
                        continue;
                    }
                }
            }
            // Au-delà du point de fin, le fichier est fini pour nous.
            let next = self.next()?.filter(|d| d.time < range.end - 1e-6);
            let next = match next {
                // Les conteneurs MPEG visent mal : on repart de plus en plus tôt.
                Some(d)
                    if emitted == 0
                        && skipped.is_none()
                        && d.time > target + self.frame_time * 1.5
                        && back < target =>
                {
                    back = (back * 2.0 + 1.0_f64).min(target);
                    self.seek(target - back)?;
                    continue;
                }
                Some(d) if d.end <= target + 1e-6 => {
                    skipped = Some(d);
                    continue;
                }
                Some(d) => Decoded { end: d.end.min(range.end), ..d },
                None => {
                    if let Some(last) = skipped.take().filter(|_| emitted == 0) {
                        // Recherche au-delà de la fin : on montre la dernière image.
                        emitted += 1;
                        match self.push(shared, last, offset, generation)? {
                            Ok(()) => {}
                            Err(Interrupt::Stop) => return Ok(()),
                            Err(Interrupt::Seek) => continue,
                        }
                    }
                    let still = emitted <= 1 && target == 0.0 && range == Range::default();
                    if still && self.info.kind == MediaKind::Video {
                        // Une seule image dans un conteneur vidéo : c'est une image.
                        self.info.kind = MediaKind::Image;
                        self.info.duration = 0.0;
                        self.publish(shared);
                    }
                    match self.wait_at_end(shared, generation, still) {
                        Some(Interrupt::Stop) => return Ok(()),
                        Some(Interrupt::Seek) => continue,
                        None => {
                            offset += self.end.min(range.end) - range.start;
                            target = range.start;
                            self.seek(target)?;
                            if target > 0.0 {
                                (skipped, emitted, back) = (None, 0, 0.0);
                            }
                            continue;
                        }
                    }
                }
            };
            skipped = None;
            emitted += 1;
            if self.info.kind == MediaKind::Image {
                self.orient(&next.frame);
                self.publish(shared);
                // Une fois l'image livrée, le décodeur ne sert plus : autant le libérer.
                return self.push(shared, next, offset, generation).map(|_| ());
            }
            if let Err(Interrupt::Stop) = self.push(shared, next, offset, generation)? {
                return Ok(());
            }
        }
    }

    fn publish(&self, shared: &Shared) {
        if let Some(o) = &shared.outlet {
            o.corrected(self.info.clone());
        }
        let mut s = shared.state.hold();
        s.info = Some(self.info.clone());
        s.info_changed = true;
    }

    /// Redresse une photo selon l'orientation notée par l'appareil.
    fn orient(&mut self, frame: &frame::Video) {
        let turns = photo_turns(frame);
        if turns % 2 == 1 {
            self.info.aspect = 1.0 / self.info.aspect;
        }
        self.info.quarter_turns = (self.info.quarter_turns + turns) % 4;
    }

    /// Image suivante, `None` en fin de fichier.
    fn next(&mut self) -> Result<Option<Decoded>, Error> {
        if let Some(d) = self.fields.pop_front() {
            self.end = d.end;
            return Ok(Some(d));
        }
        let mut out = frame::Video::empty();
        loop {
            match self.decoder.receive_frame(&mut out) {
                Ok(()) => {
                    self.errors = 0;
                    let out = hardware::fetch(out)?;
                    if self.info.kind == MediaKind::Video
                        && (self.deinterlacer.is_some() || is_interlaced(&out))
                    {
                        self.split_fields(&out)?;
                        return self.next();
                    }
                    let time = out
                        .timestamp()
                        .map_or(self.end, |t| (t as f64 * self.time_base - self.start).max(0.0));
                    self.end = time + self.frame_time;
                    return Ok(Some(Decoded { frame: out, time, end: self.end }));
                }
                Err(Error::Eof) => {
                    // La toute dernière image attendait encore dans le filtre.
                    if let Some(mut d) = self.deinterlacer.take() {
                        self.queue_fields(d.finish());
                        return self.next();
                    }
                    return Ok(None);
                }
                // Image abîmée : on continue, un direct ne s'arrête pas pour ça.
                Err(e) if !again(&e) => {
                    log::warn!("décodage : {e}");
                    self.errors += 1;
                    if self.info.hardware && self.errors > MAX_HARDWARE_ERRORS {
                        return Err(e);
                    }
                }
                Err(_) => {}
            }
            if self.draining && self.deinterlacer.is_none() {
                return Ok(None);
            }
            let mut packet = Packet::empty();
            match packet.read(&mut self.input) {
                Ok(()) if packet.stream() == self.stream => {
                    if let Err(e) = self.decoder.send_packet(&packet)
                        && !again(&e)
                    {
                        log::warn!("paquet ignoré : {e}");
                        self.errors += 1;
                        if self.info.hardware && self.errors > MAX_HARDWARE_ERRORS {
                            return Err(e);
                        }
                    }
                }
                Ok(()) => {}
                Err(e) => {
                    if e != Error::Eof {
                        log::warn!("lecture interrompue : {e}");
                    }
                    self.draining = true;
                    self.decoder.send_eof()?;
                }
            }
        }
    }

    fn split_fields(&mut self, raw: &frame::Video) -> Result<(), Error> {
        if self.deinterlacer.as_ref().is_none_or(|d| !d.fits(raw)) {
            self.deinterlacer = Some(Deinterlacer::new(raw, self.stream_base)?);
        }
        let mut raw = raw.clone();
        let pts = raw.timestamp();
        raw.set_pts(pts);
        let ready = self.deinterlacer.as_mut().unwrap().feed(&raw)?;
        self.queue_fields(ready);
        Ok(())
    }

    fn queue_fields(&mut self, frames: Vec<(frame::Video, f64)>) {
        let half = self.frame_time / 2.0;
        for (frame, time) in frames {
            let time = (time - self.start).max(0.0);
            self.fields.push_back(Decoded { frame, time, end: time + half });
        }
    }

    fn seek(&mut self, to: f64) -> Result<(), Error> {
        let ts = ((to + self.start) * ffi::AV_TIME_BASE as f64) as i64;
        // Une image fixe ou un flux non indexé refuse : on relit depuis le début.
        if self.input.seek(ts, ..ts + 1).is_err()
            && let Err(e) = self.input.seek(0, ..)
        {
            log::warn!("retour au début impossible : {e}");
        }
        self.decoder.flush();
        self.deinterlacer = None;
        self.fields.clear();
        self.draining = false;
        self.end = 0.0;
        Ok(())
    }

    fn push(
        &mut self,
        shared: &Shared,
        decoded: Decoded,
        offset: f64,
        generation: u64,
    ) -> Result<Result<(), Interrupt>, Error> {
        let limit = if self.info.kind == MediaKind::Image {
            MAX_IMAGE_SIDE
        } else {
            let side = self.info.width.max(self.info.height);
            match shared.state.hold().reduce {
                0 | 1 => MAX_VIDEO_SIDE,
                by => (side / by).clamp(320, MAX_VIDEO_SIDE),
            }
        };
        let frame = match self.converter.run(decoded.frame, limit) {
            Ok(f) => f,
            Err(e) => {
                log::warn!("conversion : {e}");
                return Ok(Ok(()));
            }
        };
        if let Some(o) = &shared.outlet {
            let times = [decoded.time, decoded.time + offset, decoded.end + offset];
            let wanted = o.picture(&frame, generation, times);
            // Le refus vient toujours d'une recherche, dont l'ordre est déjà arrivé.
            return Ok(if wanted { Ok(()) } else { Err(Interrupt::Seek) });
        }
        let permit = match wait_for_room(shared, &frame, generation) {
            Ok(p) => p,
            Err(i) => return Ok(Err(i)),
        };
        let mut s = shared.state.hold();
        if s.generation != generation {
            return Ok(Err(Interrupt::Seek));
        }
        s.queue.push_back(Queued {
            frame,
            time: decoded.time,
            start: decoded.time + offset,
            end: decoded.end + offset,
            _permit: permit,
        });
        Ok(Ok(()))
    }

    /// Attend en fin de fichier. `None` : repartir du début (boucle).
    fn wait_at_end(&self, shared: &Shared, generation: u64, still: bool) -> Option<Interrupt> {
        let mut s = shared.state.hold();
        loop {
            if s.stop {
                return Some(Interrupt::Stop);
            }
            if s.generation != generation {
                return Some(Interrupt::Seek);
            }
            if s.looping && !still {
                return None;
            }
            if !s.eof {
                s.eof = true;
                if let Some(o) = &shared.outlet {
                    o.end(generation);
                }
            }
            s = shared.wake.wait(s).unwrap();
        }
    }
}

fn wait_for_room(shared: &Shared, frame: &VideoFrame, generation: u64) -> Result<Permit, Interrupt> {
    let bytes = frame.bytes();
    let mut s = shared.state.hold();
    loop {
        if let Some(answer) = room_in(&s, &shared.budget, bytes, generation) {
            return answer;
        }
        s = if ahead(&s) {
            // Le budget peut être libéré par une autre source, sans nous réveiller.
            shared.wake.wait_timeout(s, Duration::from_millis(5)).unwrap().0
        } else {
            shared.wake.wait(s).unwrap()
        };
    }
}

/// Place pour une image de plus ? Rien tant qu'il faut attendre.
pub(crate) fn room(shared: &Shared, bytes: usize, generation: u64) -> Option<Result<Permit, Interrupt>> {
    room_in(&shared.state.hold(), &shared.budget, bytes, generation)
}

fn room_in(
    s: &State,
    budget: &MemoryBudget,
    bytes: usize,
    generation: u64,
) -> Option<Result<Permit, Interrupt>> {
    if s.stop {
        return Some(Err(Interrupt::Stop));
    }
    if s.generation != generation {
        return Some(Err(Interrupt::Seek));
    }
    if s.queue.len() < GUARANTEED {
        return Some(Ok(budget.reserve_forced(bytes)));
    }
    if ahead(s) { budget.try_reserve(bytes).map(Ok) } else { None }
}

fn ahead(s: &State) -> bool {
    s.queue.len() < if s.playing { AHEAD_PLAYING } else { AHEAD_PAUSED }
}

/// C'est la mémoire qui manque : une autre source peut en rendre sans prévenir.
pub(crate) fn starved(shared: &Shared) -> bool {
    ahead(&shared.state.hold())
}

fn again(e: &Error) -> bool {
    matches!(e, Error::Other { errno } if *errno == ffmpeg_next::error::EAGAIN)
}

fn audio(input: &format::context::Input) -> Result<MediaInfo, Error> {
    let stream = input.streams().best(media::Type::Audio).ok_or(Error::StreamNotFound)?;
    Ok(MediaInfo {
        kind: MediaKind::Audio,
        width: 0,
        height: 0,
        fps: 0.0,
        duration: (input.duration().max(0)) as f64 / ffi::AV_TIME_BASE as f64,
        aspect: 1.0,
        quarter_turns: 0,
        codec: format!("{:?}", stream.parameters().id()).to_lowercase(),
        hardware: false,
        container: container(input),
        bitrate: input.bit_rate().max(0) as u64,
        bytes: 0,
        pixels: String::new(),
        sound: sound_info(input),
    })
}

fn container(input: &format::context::Input) -> String {
    // « mov,mp4,m4a,3gp » : le premier nom suffit.
    input.format().name().split(',').next().unwrap_or_default().to_string()
}

fn sound_info(input: &format::context::Input) -> Option<SoundInfo> {
    let stream = input.streams().best(media::Type::Audio)?;
    let tracks = input.streams().filter(|s| s.parameters().medium() == media::Type::Audio).count();
    // SAFETY: paramètres valides tant que le fichier est ouvert ; simple lecture.
    let (rate, channels) = unsafe {
        let p = stream.parameters();
        ((*p.as_ptr()).sample_rate, (*p.as_ptr()).ch_layout.nb_channels)
    };
    Some(SoundInfo {
        codec: format!("{:?}", stream.parameters().id()).to_lowercase(),
        rate: rate.max(0) as u32,
        channels: channels.max(0) as u32,
        tracks,
    })
}

fn photo_turns(frame: &frame::Video) -> u8 {
    // SAFETY: l'image est valide ; la matrice fait 9 entiers, vérifié par `size`.
    unsafe {
        let side = ffi::av_frame_get_side_data(
            frame.as_ptr(),
            ffi::AVFrameSideDataType::AV_FRAME_DATA_DISPLAYMATRIX,
        );
        if !side.is_null() && (*side).size >= 36 {
            return quarter_turns((*side).data as *const i32);
        }
    }
    // Avant FFmpeg 8, l'orientation EXIF n'est donnée qu'en texte.
    match frame.metadata().get("Orientation").map(str::trim) {
        Some("3") => 2,
        Some("6") => 1,
        Some("8") => 3,
        _ => 0,
    }
}

/// # Safety
/// `matrix` doit désigner 9 entiers lisibles.
unsafe fn quarter_turns(matrix: *const i32) -> u8 {
    let degrees = unsafe { ffi::av_display_rotation_get(matrix) };
    if degrees.is_nan() { 0 } else { (-degrees / 90.0).round().rem_euclid(4.0) as u8 }
}

/// Quarts de tour horaires demandés par le fichier (vidéos de téléphone).
fn rotation(stream: &format::stream::Stream) -> u8 {
    // SAFETY: les données annexes appartiennent au flux, vivant pendant l'appel ;
    // la matrice fait 9 entiers, ce que vérifie `size`.
    unsafe {
        let par = (*stream.as_ptr()).codecpar;
        let side = ffi::av_packet_side_data_get(
            (*par).coded_side_data,
            (*par).nb_coded_side_data,
            ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        );
        if side.is_null() || (*side).size < 36 {
            return 0;
        }
        quarter_turns((*side).data as *const i32)
    }
}
