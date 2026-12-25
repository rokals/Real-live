use crate::convert::Converter;
use crate::frame::VideoFrame;
use crate::hardware;
use crate::player::{MediaInfo, Phase, Queued, Shared};
use ffmpeg_next::{Error, Packet, Rational, codec, ffi, format, frame, media};
use rl_core::Permit;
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

pub(crate) fn run(path: &Path, hardware: bool, shared: &Arc<Shared>) {
    match Decoder::open(path, hardware) {
        Ok(mut d) => {
            {
                let mut s = shared.state.lock().unwrap();
                log::info!("{} : {:?}", path.display(), d.info);
                s.info = Some(d.info.clone());
                s.phase = Phase::Ready;
                s.resync = true;
            }
            match d.serve(shared) {
                Err(e) if d.info.hardware => {
                    log::warn!("{} : {e}, reprise en décodage logiciel", path.display());
                    drop(d);
                    shared.state.lock().unwrap().queue.clear();
                    run(path, false, shared);
                }
                Err(e) => fail(path, shared, e),
                Ok(()) => {}
            }
        }
        Err(e) => fail(path, shared, e),
    }
}

fn fail(path: &Path, shared: &Shared, e: Error) {
    log::error!("{} : {e}", path.display());
    shared.state.lock().unwrap().phase = Phase::Failed(e.to_string());
}

struct Decoder {
    input: format::context::Input,
    decoder: codec::decoder::Video,
    converter: Converter,
    stream: usize,
    time_base: f64,
    start: f64,
    frame_time: f64,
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
enum Interrupt {
    Stop,
    Seek,
}

impl Decoder {
    fn open(path: &Path, hardware: bool) -> Result<Self, Error> {
        let mut input = format::input(path)?;
        let stream = input.streams().best(media::Type::Video).ok_or(Error::StreamNotFound)?;
        let index = stream.index();
        let time_base = f64::from(stream.time_base());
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
        let info = MediaInfo {
            width: w,
            height: h,
            fps,
            duration,
            aspect,
            quarter_turns,
            hardware,
            codec: decoder.codec().map(|c| c.name().to_string()).unwrap_or_default(),
        };
        // Ne pas lire pour rien le son et les autres pistes.
        for mut s in input.streams_mut() {
            if s.index() != index {
                // SAFETY: champ prévu pour être écrit par l'appelant.
                unsafe { (*s.as_mut_ptr()).discard = ffi::AVDiscard::AVDISCARD_ALL };
            }
        }
        Ok(Self {
            input,
            decoder,
            converter: Converter::default(),
            stream: index,
            time_base,
            start,
            frame_time: 1.0 / fps,
            info,
            draining: false,
            errors: 0,
            end: 0.0,
        })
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
        loop {
            {
                let mut s = shared.state.lock().unwrap();
                if s.stop {
                    return Ok(());
                }
                if s.generation != generation {
                    generation = s.generation;
                    target = s.seek_to;
                    drop(s);
                    self.seek(target)?;
                    (offset, skipped, emitted) = (0.0, None, 0);
                    s = shared.state.lock().unwrap();
                    if s.generation != generation {
                        continue;
                    }
                }
            }
            let next = match self.next()? {
                Some(d) if d.end <= target + 1e-6 => {
                    skipped = Some(d);
                    continue;
                }
                Some(d) => d,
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
                    let still = emitted <= 1 && target == 0.0;
                    match self.wait_at_end(shared, generation, still) {
                        Some(Interrupt::Stop) => return Ok(()),
                        Some(Interrupt::Seek) => continue,
                        None => {
                            offset += self.end;
                            target = 0.0;
                            self.seek(0.0)?;
                            continue;
                        }
                    }
                }
            };
            skipped = None;
            emitted += 1;
            if let Err(Interrupt::Stop) = self.push(shared, next, offset, generation)? {
                return Ok(());
            }
        }
    }

    /// Image suivante, `None` en fin de fichier.
    fn next(&mut self) -> Result<Option<Decoded>, Error> {
        let mut out = frame::Video::empty();
        loop {
            match self.decoder.receive_frame(&mut out) {
                Ok(()) => {
                    self.errors = 0;
                    let out = hardware::fetch(out)?;
                    let time = out
                        .timestamp()
                        .map_or(self.end, |t| (t as f64 * self.time_base - self.start).max(0.0));
                    self.end = time + self.frame_time;
                    return Ok(Some(Decoded { frame: out, time, end: self.end }));
                }
                Err(Error::Eof) => return Ok(None),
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
            if self.draining {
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

    fn seek(&mut self, to: f64) -> Result<(), Error> {
        let ts = ((to + self.start) * ffi::AV_TIME_BASE as f64) as i64;
        // Une image fixe ou un flux non indexé refuse : on relit depuis le début.
        if self.input.seek(ts, ..ts + 1).is_err()
            && let Err(e) = self.input.seek(0, ..)
        {
            log::warn!("retour au début impossible : {e}");
        }
        self.decoder.flush();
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
        let frame = match self.converter.run(decoded.frame) {
            Ok(f) => f,
            Err(e) => {
                log::warn!("conversion : {e}");
                return Ok(Ok(()));
            }
        };
        let permit = match wait_for_room(shared, &frame, generation) {
            Ok(p) => p,
            Err(i) => return Ok(Err(i)),
        };
        let mut s = shared.state.lock().unwrap();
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
        let mut s = shared.state.lock().unwrap();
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
            s.eof = true;
            s = shared.wake.wait(s).unwrap();
        }
    }
}

fn wait_for_room(shared: &Shared, frame: &VideoFrame, generation: u64) -> Result<Permit, Interrupt> {
    let bytes = frame.bytes();
    let mut s = shared.state.lock().unwrap();
    loop {
        if s.stop {
            return Err(Interrupt::Stop);
        }
        if s.generation != generation {
            return Err(Interrupt::Seek);
        }
        let ahead = if s.playing { AHEAD_PLAYING } else { AHEAD_PAUSED };
        if s.queue.len() < GUARANTEED {
            return Ok(shared.budget.reserve_forced(bytes));
        }
        if s.queue.len() < ahead {
            if let Some(p) = shared.budget.try_reserve(bytes) {
                return Ok(p);
            }
            // Le budget peut être libéré par une autre source, sans nous réveiller.
            s = shared.wake.wait_timeout(s, Duration::from_millis(5)).unwrap().0;
        } else {
            s = shared.wake.wait(s).unwrap();
        }
    }
}

fn again(e: &Error) -> bool {
    matches!(e, Error::Other { errno } if *errno == ffmpeg_next::error::EAGAIN)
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
        let degrees = ffi::av_display_rotation_get((*side).data as *const i32);
        if degrees.is_nan() { 0 } else { (-degrees / 90.0).round().rem_euclid(4.0) as u8 }
    }
}
