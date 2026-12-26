//! Envoi d'un programme vers des plateformes de stream. Il n'est encodé qu'une
//! fois ; chaque destination a son fil, sa file d'attente et ses reconnexions,
//! et une connexion qui flanche ne gêne ni les autres, ni l'antenne.
use crate::encode::{Codec, Maker, Wanted};
use crate::program::{PICTURE, ProgramEncoder, Tracks};
use ffmpeg_next::{Dictionary, Error, Packet, Rational, Rescale, ffi, format};
use rl_audio::{Frame, RATE};
use std::collections::VecDeque;
use std::ffi::{CString, c_int, c_void};
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Sans réponse pendant ce temps, la connexion est considérée comme perdue.
const PATIENCE: Duration = Duration::from_secs(8);
/// Pour dire au revoir au serveur à l'arrêt.
const GOODBYE: Duration = Duration::from_secs(2);
/// Retard toléré avant de sauter à une image plus récente.
const LATE: f64 = 4.0;
/// Une connexion qui a tenu ce temps était bonne : on repart d'une courte attente.
const STABLE: Duration = Duration::from_secs(20);
const MEASURE: Duration = Duration::from_secs(2);

/// Débit du son : au-delà, les plateformes le réduisent de toute façon.
pub const STREAM_SOUND_BITS: u64 = 160_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamSettings {
    /// Rien : le meilleur de la machine.
    pub maker: Option<Maker>,
    /// Débit de l'image.
    pub kilobits: u32,
}

/// Où envoyer. L'adresse et les options contiennent des clés secrètes : elles ne
/// s'affichent jamais, pas même dans le journal.
#[derive(Clone, PartialEq)]
pub struct Address {
    pub id: u32,
    pub url: String,
    pub options: Vec<(String, String)>,
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "destination {}", self.id)
    }
}

impl Address {
    /// Serveur RTMP ou RTMPS, et clé de stream.
    pub fn rtmp(id: u32, server: &str, key: &str) -> Self {
        let (server, key) = (server.trim().trim_end_matches('/'), key.trim());
        let mut options = Vec::new();
        // Donnés à part : FFmpeg couperait mal une adresse à plusieurs étages.
        let app = server.split_once("://").and_then(|(_, r)| r.split_once('/'));
        if let Some((_, app)) = app.filter(|_| !key.is_empty()) {
            options.push(("rtmp_app".into(), app.into()));
            options.push(("rtmp_playpath".into(), key.into()));
        }
        Self { id, url: server.into(), options }
    }

    fn is_srt(&self) -> bool {
        self.url.starts_with("srt:")
    }

    /// Attend qu'on vienne le chercher, au lieu d'appeler.
    fn listens(&self) -> bool {
        self.options.iter().any(|(k, v)| k == "mode" && v == "listener")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LinkState {
    Connecting,
    /// En ligne depuis tant de secondes.
    Live(u64),
    /// Coupée : le motif, et le nombre d'essais depuis la dernière fois en ligne.
    Retrying(String, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkStatus {
    pub id: u32,
    pub state: LinkState,
    /// Débit réel, en kilobits par seconde.
    pub kilobits: u32,
    /// Images sautées parce que le réseau ne suivait pas.
    pub skipped: u64,
    /// Coupures depuis le départ.
    pub drops: u32,
}

/// Programme encodé et ses destinations.
pub struct Broadcast {
    program: ProgramEncoder,
    links: Vec<Link>,
}

impl Broadcast {
    /// `links` : destinations d'un encodage précédent, à reprendre.
    pub fn open(
        settings: &StreamSettings,
        (width, height): (u32, u32),
        rate: (u32, u32),
        links: Vec<Link>,
    ) -> Result<Self, (String, Vec<Link>)> {
        let wanted = Wanted {
            // Le seul format que toutes les plateformes acceptent.
            codec: Codec::H264,
            maker: settings.maker,
            width,
            height,
            rate,
            bits_per_second: settings.kilobits.clamp(200, 100_000) as u64 * 1000,
            live: true,
        };
        match ProgramEncoder::open(&wanted, STREAM_SOUND_BITS) {
            Ok(program) => {
                log::info!("stream : {width}x{height}, {} kbit/s, {}", settings.kilobits, program.name());
                links.iter().for_each(|l| l.queue.start(program.tracks()));
                Ok(Self { program, links })
            }
            Err(e) => Err((e, links)),
        }
    }

    /// Change les destinations. Celles qui restent ne sont pas interrompues.
    pub fn send_to(&mut self, list: &[Address]) {
        update(&mut self.links, list, &self.program.tracks());
    }

    pub fn into_links(self) -> Vec<Link> {
        self.links
    }

    pub fn encoder(&self) -> String {
        self.program.label()
    }

    /// Images répétées, faute de temps pour les encoder.
    pub fn lost(&self) -> u64 {
        self.program.lost
    }

    pub fn status(&self) -> Vec<LinkStatus> {
        self.links.iter().map(Link::status).collect()
    }

    /// Voir `ProgramEncoder::push`.
    pub fn push(&mut self, nv12: &[u8], index: u64, sound: &[Frame]) -> Result<(), String> {
        self.program.push(nv12, index, sound)?;
        for (n, packet) in self.program.ready.drain(..) {
            let packet = Arc::new(packet);
            self.links.iter().for_each(|l| l.queue.push(n, &packet));
        }
        Ok(())
    }
}

/// Garde les liens encore voulus et ouvre les nouveaux.
fn update(links: &mut Vec<Link>, list: &[Address], tracks: &Tracks) {
    let mut old = std::mem::take(links);
    for address in list {
        match old.iter().position(|l| l.address == *address) {
            Some(n) => links.push(old.swap_remove(n)),
            None => {
                let link = Link::new(address.clone());
                link.queue.start(tracks.clone());
                links.push(link);
            }
        }
    }
}

struct Inner {
    packets: VecDeque<(usize, Arc<Packet>)>,
    tracks: Option<Tracks>,
    /// Change avec l'encodeur : la connexion doit repartir avec le nouveau.
    generation: u64,
    /// Rien ne s'accumule tant que la connexion n'est pas prête.
    open: bool,
    /// On ne reprend que sur une image complète.
    need_key: bool,
    closed: bool,
    /// Au-delà, l'attente en cours est abandonnée.
    deadline: Option<Instant>,
}

struct Queue {
    inner: Mutex<Inner>,
    changed: Condvar,
    status: Mutex<LinkStatus>,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    fn start(&self, tracks: Tracks) {
        let mut q = self.lock();
        q.tracks = Some(tracks);
        q.generation += 1;
        q.packets.clear();
        q.open = false;
        self.changed.notify_all();
    }

    fn push(&self, n: usize, packet: &Arc<Packet>) {
        let mut q = self.lock();
        if !q.open {
            return;
        }
        let key = n == PICTURE && packet.is_key();
        // Le réseau ne suit plus : on saute à la prochaine image complète.
        if key && !q.need_key {
            let base = q.tracks.as_ref().map_or(0.0, |t| f64::from(t.bases[PICTURE]));
            let pictures = q.packets.iter().filter(|p| p.0 == PICTURE).count();
            if pictures as f64 * base > LATE {
                self.status.lock().unwrap().skipped += pictures as u64;
                q.packets.clear();
            }
        }
        if q.need_key && !key {
            return;
        }
        q.need_key = false;
        q.packets.push_back((n, packet.clone()));
        self.changed.notify_all();
    }

    fn patience(&self, limit: Option<Duration>) {
        let mut q = self.lock();
        // Une fois l'arrêt demandé, son délai ne s'allonge plus.
        if !q.closed {
            q.deadline = limit.map(|l| Instant::now() + l);
        }
    }

    fn set(&self, state: LinkState) {
        self.status.lock().unwrap().state = state;
    }
}

/// Une destination.
pub struct Link {
    address: Address,
    queue: Arc<Queue>,
    thread: Option<JoinHandle<()>>,
}

impl Link {
    fn new(address: Address) -> Self {
        let status =
            LinkStatus { id: address.id, state: LinkState::Connecting, kilobits: 0, skipped: 0, drops: 0 };
        let inner = Inner {
            packets: VecDeque::new(),
            tracks: None,
            generation: 0,
            open: false,
            need_key: true,
            closed: false,
            deadline: None,
        };
        let queue =
            Arc::new(Queue { inner: Mutex::new(inner), changed: Condvar::new(), status: Mutex::new(status) });
        let (shared, to) = (queue.clone(), address.clone());
        let thread = std::thread::Builder::new()
            .name("stream".into())
            .spawn(move || run(&shared, &to))
            .map_err(|e| queue.set(LinkState::Retrying(e.to_string(), 1)))
            .ok();
        Self { address, queue, thread }
    }

    pub fn status(&self) -> LinkStatus {
        self.queue.status.lock().unwrap().clone()
    }

    fn close(&self) {
        let mut q = self.queue.lock();
        q.closed = true;
        q.deadline = Some(Instant::now() + GOODBYE);
        self.queue.changed.notify_all();
    }
}

impl Drop for Link {
    /// N'attend pas : l'au revoir au serveur se fait derrière. Voir `farewell`.
    fn drop(&mut self) {
        self.close();
        if let Some(t) = self.thread.take() {
            let mut leaving = FAREWELL.lock().unwrap();
            leaving.retain(|t| !t.is_finished());
            leaving.push(t);
        }
    }
}

static FAREWELL: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// Attend que les connexions fermées aient dit au revoir : à appeler avant de
/// quitter, sinon la plateforme croit à une coupure.
pub fn farewell() {
    let threads = std::mem::take(&mut *FAREWELL.lock().unwrap());
    threads.into_iter().for_each(|t| _ = t.join());
}

fn run(queue: &Arc<Queue>, address: &Address) {
    let mut tries = 0;
    loop {
        let (tracks, generation) = {
            let mut q = queue.lock();
            loop {
                if q.closed {
                    return;
                }
                if let Some(t) = &q.tracks {
                    break (t.clone(), q.generation);
                }
                q = queue.changed.wait(q).unwrap();
            }
        };
        if tries == 0 {
            queue.set(LinkState::Connecting);
        }
        queue.patience((!address.listens()).then_some(PATIENCE));
        let begun = Instant::now();
        let ended = Connection::open(queue, address, tracks).and_then(|mut c| {
            log::info!("stream {} : en ligne", address.id);
            let sent = c.send(queue, generation);
            queue.patience(Some(GOODBYE));
            // Un au revoir raté n'est pas une panne.
            if sent.is_ok() {
                let _ = c.output.write_trailer();
            }
            sent
        });
        let mut q = queue.lock();
        q.open = false;
        q.packets.clear();
        if q.closed {
            return;
        }
        let Err(e) = ended else {
            // Changement de format : on repart aussitôt.
            tries = 0;
            continue;
        };
        if begun.elapsed() > STABLE {
            tries = 0;
        }
        tries += 1;
        let reason = explain(e);
        log::warn!("stream {} : {reason} ; essai {tries}", address.id);
        {
            let mut s = queue.status.lock().unwrap();
            // Une première connexion ratée n'est pas une coupure.
            s.drops += matches!(s.state, LinkState::Live(_)) as u32;
            s.state = LinkState::Retrying(reason, tries);
            s.kilobits = 0;
        }
        let wait = Duration::from_secs([1, 2, 4, 8][(tries as usize - 1).min(3)]);
        let _ = queue.changed.wait_timeout_while(q, wait, |q| !q.closed);
    }
}

fn explain(e: Error) -> String {
    match e {
        Error::Exit => "le serveur ne répond pas".into(),
        Error::Other { errno } if errno == ffi::ECONNREFUSED => "connexion refusée".into(),
        Error::Other { errno } if errno == ffi::EPIPE || errno == ffi::ECONNRESET => {
            "coupé par le serveur".into()
        }
        Error::Other { errno } if errno == ffi::EIO => "serveur injoignable ou connexion coupée".into(),
        Error::ProtocolNotFound => "adresse non reconnue".into(),
        e => e.to_string(),
    }
}

/// FFmpeg demande régulièrement s'il doit abandonner son attente.
unsafe extern "C" fn interrupted(queue: *mut c_void) -> c_int {
    // SAFETY: `Connection` garde la file en vie plus longtemps que FFmpeg.
    let queue = unsafe { &*(queue as *const Queue) };
    queue.lock().deadline.is_some_and(|d| Instant::now() > d) as c_int
}

struct Connection {
    output: format::context::Output,
    tracks: Tracks,
    /// Première image envoyée : la connexion démarre à zéro.
    origin: Option<i64>,
    /// Après `output`, qui s'en sert jusqu'à sa fermeture.
    _queue: Arc<Queue>,
}

impl Connection {
    fn open(queue: &Arc<Queue>, address: &Address, tracks: Tracks) -> Result<Self, Error> {
        let name = if address.is_srt() { c"mpegts" } else { c"flv" };
        let url = CString::new(address.url.as_str()).map_err(|_| Error::InvalidData)?;
        let mut options = Dictionary::new();
        address.options.iter().for_each(|(k, v)| options.set(k, v));
        let callback =
            ffi::AVIOInterruptCB { callback: Some(interrupted), opaque: Arc::as_ptr(queue) as *mut c_void };
        // SAFETY: le contexte est confié à `Output` dès sa création, qui le libère
        // quoi qu'il arrive ; le dictionnaire est repris par `Dictionary`.
        let mut output = unsafe {
            let mut context = std::ptr::null_mut();
            let (format, null) = (std::ptr::null(), std::ptr::null());
            match ffi::avformat_alloc_output_context2(&mut context, format, name.as_ptr(), null) {
                e if e < 0 => return Err(Error::from(e)),
                _ => {}
            }
            let output = format::context::Output::wrap(context);
            (*context).interrupt_callback = callback;
            (*context).flush_packets = 1;
            let mut raw = options.disown();
            let opened =
                ffi::avio_open2(&mut (*context).pb, url.as_ptr(), ffi::AVIO_FLAG_WRITE, &callback, &mut raw);
            drop(Dictionary::own(raw));
            if opened < 0 {
                return Err(Error::from(opened));
            }
            output
        };
        tracks.add_to(&mut output, false)?;
        let mut options = Dictionary::new();
        if !address.is_srt() {
            // On ne reviendra pas corriger la durée au début.
            options.set("flvflags", "no_duration_filesize");
        }
        output.write_header_with(options)?;
        let mut q = queue.lock();
        q.packets.clear();
        q.need_key = true;
        // L'encodeur a pu changer pendant la connexion : `send` le verra.
        q.open = true;
        drop(q);
        Ok(Self { output, tracks, origin: None, _queue: queue.clone() })
    }

    /// Envoie jusqu'à l'arrêt ou au changement d'encodeur ; une erreur sinon.
    fn send(&mut self, queue: &Queue, generation: u64) -> Result<(), Error> {
        let begun = Instant::now();
        let (mut since, mut bytes) = (begun, 0);
        queue.set(LinkState::Live(0));
        loop {
            let (n, packet) = {
                let mut q = queue.lock();
                loop {
                    if q.closed || q.generation != generation {
                        return Ok(());
                    }
                    if let Some(p) = q.packets.pop_front() {
                        break p;
                    }
                    q = queue.changed.wait(q).unwrap();
                }
            };
            let mut p = Packet::clone(&packet);
            if self.rebase(&mut p, n) {
                bytes += p.size() as u64;
                queue.patience(Some(PATIENCE));
                self.tracks.write(&mut self.output, p, n)?;
            }
            let mut s = queue.status.lock().unwrap();
            s.state = LinkState::Live(begun.elapsed().as_secs());
            if since.elapsed() >= MEASURE {
                s.kilobits = (bytes as f64 * 8.0 / 1000.0 / since.elapsed().as_secs_f64()) as u32;
                (since, bytes) = (Instant::now(), 0);
            }
        }
    }

    /// Ramène le début de la connexion à zéro. Faux pour un son d'avant l'image.
    fn rebase(&mut self, p: &mut Packet, n: usize) -> bool {
        if n == PICTURE && self.origin.is_none() {
            self.origin = p.pts();
        }
        let Some(origin) = self.origin else { return false };
        let start = match n {
            PICTURE => origin,
            _ => origin.rescale(self.tracks.bases[PICTURE], Rational::new(1, RATE as i32)),
        };
        p.set_pts(p.pts().map(|t| t - start));
        p.set_dts(p.dts().map(|t| t - start));
        p.pts().is_some_and(|t| t >= 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_never_shows_its_key() {
        let a = Address::rtmp(3, " rtmps://live.exemple.fr:443/rtmp/etage/ ", "cle-secrete?a=1 ");
        assert_eq!(a.url, "rtmps://live.exemple.fr:443/rtmp/etage");
        let options = [("rtmp_app", "rtmp/etage"), ("rtmp_playpath", "cle-secrete?a=1")];
        assert_eq!(a.options, options.map(|(k, v)| (k.to_string(), v.to_string())));
        assert_eq!(format!("{a:?}"), "destination 3");
        // Tout dans l'adresse : FFmpeg s'en débrouille.
        assert!(Address::rtmp(1, "rtmp://exemple.fr/live/cle", "").options.is_empty());
    }
}
