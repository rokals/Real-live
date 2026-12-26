//! Côté logiciel : fait le lien entre un lecteur et son processus, et le relance
//! s'il tombe.
use super::process::{Orders, Process, Reports, Unusable, program};
use super::slots::Slots;
use super::wire::{Answer, Job, News, Order, Question, Wanted};
use crate::capture::CaptureSpec;
use crate::decoder;
use crate::frame::VideoFrame;
use crate::live::{Signal, Sink};
use crate::player::{Phase, Queued, Range, Shared, State};
use crate::sound::{self, Chunk};
use rl_core::Hold;
use rl_core::Permit;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Au-delà de tant de chutes aussitôt relancé, un fichier est déclaré illisible.
const FALLS: usize = 4;
const EARLY: Duration = Duration::from_secs(5);
const CLOSE: Duration = Duration::from_secs(30);
/// Saut par-dessus le passage qui fait tomber le décodeur.
const SKIP: f64 = 1.0;
/// Places d'avance pour une source en direct.
const GRANTS: usize = 3;

/// Demandes du processus, en attente de réponse.
#[derive(Default)]
struct Asked {
    picture: Option<(usize, u64)>,
    sound: Option<u64>,
    /// Mémoire réservée pour chaque place confiée.
    permits: HashMap<u32, Permit>,
    over: bool,
    done: bool,
}

/// Lit un fichier à part. Rend la main quand le lecteur est fermé, ou quand il
/// n'y a plus rien à lire. `Err` : à lire dans ce processus.
pub(crate) fn file(
    path: &Path,
    hardware: bool,
    shared: &Arc<Shared>,
    voice: &Arc<sound::Shared>,
) -> Result<(), ()> {
    if program().is_none() {
        return Err(());
    }
    let name = path.display().to_string();
    let mut falls = 0;
    // Une carte graphique qui fait tomber le décodeur n'a pas de seconde chance.
    let mut hardware = hardware;
    loop {
        let job = Job::File { path: path.to_path_buf(), hardware };
        let begun = Instant::now();
        let Ok((mut process, orders, reports)) = Process::start(job, &name) else { return Err(()) };
        let (asked, slots) = (Arc::new(Mutex::new(Asked::default())), Slots::default());
        let reader = {
            let (shared, voice) = (shared.clone(), voice.clone());
            let (asked, slots) = (asked.clone(), slots.clone());
            std::thread::Builder::new()
                .name("relais".into())
                .spawn(move || listen(reports, &shared, &voice, &asked, &slots))
        };
        if reader.is_err() {
            return Err(());
        }
        let stopped = steer(shared, voice, &asked, &slots, &orders);
        orders.close();
        if stopped || asked.hold().done {
            process.stop();
            return Ok(());
        }
        let crash = process.crashed();
        // Tombé après avoir bien tourné : ce n'est pas le fichier.
        falls = if begun.elapsed() < EARLY { falls + 1 } else { 1 };
        hardware = false;
        let mut s = shared.state.hold();
        if falls >= FALLS {
            s.phase = Phase::Failed(format!("le décodeur plante sur ce fichier : {}", crash.reason));
            return Ok(());
        }
        // Reprise là où en était l'image, un peu plus loin s'il retombe.
        let to = s.at + if falls > 1 { SKIP } else { 0.0 };
        s.generation += 1;
        (s.seek_to, s.eof, s.resync) = (to, false, s.info.is_some());
        let old = std::mem::take(&mut s.queue);
        drop(s);
        drop(old);
        voice.restart(to);
    }
}

fn wanted(s: &State) -> Wanted {
    Wanted {
        generation: s.generation,
        seek_to: s.seek_to,
        range: s.range,
        reduce: s.reduce,
        looping: s.looping,
    }
}

/// Transmet les ordres et répond aux demandes. Vrai si le lecteur a été fermé.
fn steer(
    shared: &Shared,
    voice: &sound::Shared,
    asked: &Mutex<Asked>,
    slots: &Slots,
    orders: &Orders,
) -> bool {
    let (mut sent, mut heard) = (None, None);
    loop {
        let seen = shared.bell.count();
        // L'état part toujours avant une réponse : le processus sait pourquoi
        // une image est refusée.
        let now = {
            let s = shared.state.hold();
            if s.stop {
                return true;
            }
            wanted(&s)
        };
        if sent != Some(now) {
            orders.send(&Order::Picture(now));
            sent = Some(now);
        }
        let now = voice.wanted();
        if heard != Some(now) {
            orders.send(&Order::Sound(now));
            heard = Some(now);
        }
        let mut a = asked.hold();
        if a.over {
            return false;
        }
        let mut starved = false;
        if let Some((bytes, generation)) = a.picture {
            match decoder::room(shared, bytes, generation) {
                Some(Ok(permit)) => {
                    a.picture = None;
                    match slots.lend(bytes) {
                        Ok(place) => {
                            a.permits.insert(place.id, permit);
                            orders.send(&Order::Place(Some(place)));
                        }
                        Err(e) => {
                            log::error!("mémoire partagée : {e}");
                            orders.send(&Order::Place(None));
                        }
                    }
                }
                Some(Err(_)) => {
                    a.picture = None;
                    orders.send(&Order::Place(None));
                }
                None => starved = decoder::starved(shared),
            }
        }
        if a.sound.is_some_and(|g| voice.has_room(g)) {
            a.sound = None;
            orders.send(&Order::SoundPlace);
        }
        drop(a);
        for id in slots.trim() {
            orders.send(&Order::Forget(id));
        }
        // La mémoire peut être libérée par une autre source, sans nous réveiller.
        shared.bell.wait(seen, starved.then_some(Duration::from_millis(5)));
    }
}

/// Range ce que raconte le processus, jusqu'à sa fin.
fn listen(mut reports: Reports, shared: &Shared, voice: &sound::Shared, asked: &Mutex<Asked>, slots: &Slots) {
    while let Some((news, frames)) = reports.next() {
        match news {
            News::Info { info, opened } => {
                let mut s = shared.state.hold();
                // Au retour d'une chute, l'image reste celle d'avant.
                s.info_changed |= !opened;
                s.resync |= opened;
                s.info = Some(info);
                s.phase = Phase::Ready;
            }
            News::Failed(reason) => shared.state.hold().phase = Phase::Failed(reason),
            News::Room { bytes, generation } => {
                asked.hold().picture = Some((bytes, generation));
                shared.bell.ring();
            }
            News::Picture { place, shape, generation, time, start, end } => {
                let permit = asked.hold().permits.remove(&place);
                let (Some(slot), Some(permit)) = (slots.take(place), permit) else { continue };
                let Some(frame) = VideoFrame::shared(slot, shape) else {
                    log::error!("{} : image incohérente", reports.source());
                    continue;
                };
                let mut s = shared.state.hold();
                if s.generation == generation {
                    s.queue.push_back(Queued { frame, time, start, end, _permit: permit });
                }
            }
            News::End { generation } => {
                let mut s = shared.state.hold();
                s.eof |= s.generation == generation;
            }
            News::SoundPresent => voice.set_present(),
            News::SoundRoom { generation } => {
                asked.hold().sound = Some(generation);
                shared.bell.ring();
            }
            News::Sound { generation, time } => voice.store(generation, Chunk { time, frames }),
            News::SoundEnd { generation, at } => voice.ended(generation, at),
            News::Done => asked.hold().done = true,
            _ => {}
        }
    }
    asked.hold().over = true;
    shared.bell.ring();
}

/// Lit un appareil à part, jusqu'à la fermeture. `Err` : à lire dans ce processus.
pub(crate) fn live(spec: &CaptureSpec, sink: &Arc<Sink>) -> Result<(), ()> {
    if program().is_none() {
        return Err(());
    }
    let mut falls: Vec<Instant> = Vec::new();
    while !sink.stopped() {
        let Ok((mut process, orders, reports)) = Process::start(Job::Capture(spec.clone()), &spec.name)
        else {
            return Err(());
        };
        let over = Arc::new(Mutex::new(false));
        let reader = {
            let (sink, orders, over) = (sink.clone(), orders.clone(), over.clone());
            std::thread::Builder::new().name("relais".into()).spawn(move || {
                watch(reports, &sink, &orders);
                *over.hold() = true;
            })
        };
        if reader.is_err() {
            return Err(());
        }
        let mut tally = (false, false);
        while !sink.stopped() && !*over.hold() {
            let now = sink.tally();
            if std::mem::replace(&mut tally, now) != now {
                orders.send(&Order::Tally(now.0, now.1));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        orders.close();
        if sink.stopped() {
            process.stop();
            return Ok(());
        }
        let crash = process.crashed();
        sink.signal(Signal::Lost(format!("le pilote a planté : {}", crash.reason)));
        falls.retain(|t| t.elapsed() < CLOSE);
        falls.push(Instant::now());
        // Une source en direct n'est jamais abandonnée ; on la laisse souffler.
        let until = Instant::now() + Duration::from_millis(500) * (falls.len() as u32).min(10);
        while Instant::now() < until && !sink.stopped() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

fn watch(mut reports: Reports, sink: &Sink, orders: &Orders) {
    let slots = Slots::default();
    let mut size = 0;
    let grant = |bytes: usize| match slots.lend(bytes) {
        Ok(place) => orders.send(&Order::Grant(place)),
        Err(e) => log::error!("mémoire partagée : {e}"),
    };
    while let Some((news, frames)) = reports.next() {
        match news {
            News::Need { bytes } => {
                size = bytes;
                (0..GRANTS).for_each(|_| grant(bytes));
            }
            News::Live { place, shape, aspect, interlaced } => {
                if let Some(frame) = slots.take(place).and_then(|s| VideoFrame::shared(s, shape)) {
                    sink.store(frame, aspect, interlaced);
                }
                if size > 0 {
                    grant(size);
                }
                for id in slots.trim() {
                    orders.send(&Order::Forget(id));
                }
            }
            News::Signal(s) => sink.signal(s),
            News::OnlyChanges => sink.only_changes(),
            News::OnlySound => sink.only_sound(),
            News::Heard { rate } => sink.ear.push(rate, &frames),
            _ => {}
        }
    }
}

/// Pose une question à un processus à part. `Err(true)` : à faire ici ;
/// `Err(false)` : le processus est tombé.
pub(crate) fn ask(question: Question, mut each: impl FnMut(Answer) -> bool) -> Result<Answer, bool> {
    if program().is_none() {
        return Err(true);
    }
    let name = match &question {
        Question::Measure { path, .. } => format!("niveau de {}", path.display()),
        q => format!("{q:?}").split(['(', ' ']).next().unwrap_or_default().to_string(),
    };
    let started = Process::start(Job::Ask(question), &name);
    let (mut process, orders, mut reports) = started.map_err(|Unusable| true)?;
    while let Some((news, _)) = reports.next() {
        let News::Answer(answer) = news else { continue };
        if matches!(answer, Answer::Progress(_)) {
            if !each(answer) {
                orders.close();
                process.stop();
                return Err(false);
            }
        } else {
            orders.close();
            process.stop();
            return Ok(answer);
        }
    }
    process.crashed();
    Err(false)
}

/// Niveau d'un fichier ; `None` s'il faut le mesurer ici.
pub(crate) fn measure(
    path: &Path,
    range: Range,
    progress: &mut impl FnMut(f64) -> bool,
) -> Option<Result<Option<(f32, f32)>, String>> {
    let question = Question::Measure { path: path.to_path_buf(), range };
    match ask(question, |a| if let Answer::Progress(t) = a { progress(t) } else { true }) {
        Ok(Answer::Measure(found)) => Some(found),
        Err(true) => None,
        _ => Some(Err("mesure interrompue".into())),
    }
}
