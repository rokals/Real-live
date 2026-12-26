//! Streams : un fil d'encodage par programme, quelles que soient ses destinations.
use crate::feed::{Feed, Shot};
use crate::model::Route;
use crossbeam_channel::{Receiver, Sender, unbounded};
use rl_audio::Frame;
use rl_core::{FrameRate, VideoFormat};
use rl_gpu::{Compositor, Target, nv12_size};
use rl_media::{Address, Broadcast, Link, LinkStatus, StreamSettings};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Attente avant de rouvrir un encodeur en panne.
const RETRY: Duration = Duration::from_secs(3);

/// Un programme en ligne, encodé une fois, et ses destinations.
#[derive(Clone, Debug, PartialEq)]
pub struct Streaming {
    pub route: Route,
    pub settings: StreamSettings,
    /// Hauteur de l'image envoyée, si elle est plus petite que le programme.
    pub height: Option<u32>,
    pub to: Vec<Address>,
}

impl Streaming {
    /// Même encodage, destinations mises à part.
    fn like(&self, other: &Self) -> bool {
        (self.route, self.settings, self.height) == (other.route, other.settings, other.height)
    }

    fn size(&self, format: VideoFormat) -> (u32, u32) {
        match self.height.filter(|h| *h < format.height) {
            Some(h) => nv12_size((h as f32 * format.aspect()).round() as u32, h),
            None => (format.width, format.height),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StreamingStatus {
    pub route: Route,
    /// Vide tant qu'aucun encodeur n'est ouvert.
    pub encoder: String,
    /// Panne de l'encodeur ; il sera rouvert.
    pub error: Option<String>,
    /// Images répétées, faute de temps pour les encoder.
    pub lost: u64,
    pub links: Vec<LinkStatus>,
}

enum Order {
    Shot(Shot),
    SendTo(Vec<Address>),
}

struct Shared {
    status: StreamingStatus,
    /// L'encodeur est ouvert : le compte des images commence.
    ready: bool,
}

pub(crate) struct Streamer {
    pub config: Streaming,
    /// Image réduite, quand le stream est plus petit que le programme.
    pub scaled: Option<Target>,
    feed: Feed,
    tx: Option<Sender<Order>>,
    shared: Arc<Mutex<Shared>>,
    thread: Option<JoinHandle<()>>,
}

impl Streamer {
    pub fn new(config: Streaming, comp: &Compositor, format: VideoFormat) -> Self {
        let (tx, rx) = unbounded();
        let status = StreamingStatus {
            route: config.route,
            encoder: String::new(),
            error: None,
            lost: 0,
            links: Vec::new(),
        };
        let shared = Arc::new(Mutex::new(Shared { status, ready: false }));
        let encoding = Encoding {
            settings: config.settings,
            to: config.to.clone(),
            shared: shared.clone(),
            cast: None,
            links: Vec::new(),
            before: 0,
            retry: None,
        };
        let (width, height) = config.size(format);
        let start = (nv12_size(width, height), format.rate);
        let thread = std::thread::Builder::new()
            .name("encodage".into())
            .spawn(move || encoding.run(rx, start))
            .map_err(|e| shared.lock().unwrap().status.error = Some(e.to_string()))
            .ok();
        let mut s = Self { config, scaled: None, feed: Feed::default(), tx: Some(tx), shared, thread };
        s.resize(comp, format);
        s
    }

    pub fn resize(&mut self, comp: &Compositor, format: VideoFormat) {
        let (w, h) = self.config.size(format);
        self.scaled = ((w, h) != (format.width, format.height)).then(|| comp.create_target(w, h));
    }

    /// Reprend un stream en cours s'il ne change que de destinations.
    pub fn accept(&mut self, new: &Streaming) -> bool {
        if !self.config.like(new) {
            return false;
        }
        if self.config.to != new.to {
            self.config.to = new.to.clone();
            if let Some(tx) = &self.tx {
                let _ = tx.send(Order::SendTo(new.to.clone()));
            }
        }
        true
    }

    fn ready(&self) -> bool {
        self.shared.lock().unwrap().ready
    }

    pub fn listen(&mut self, block: &[Frame], elapsed: u64) {
        if self.ready() {
            self.feed.listen(block, elapsed);
        }
    }

    pub fn push(&mut self, comp: &Compositor, program: &Target, rate: FrameRate) {
        let Some(tx) = self.tx.clone().filter(|_| self.ready()) else { return };
        let target = self.scaled.as_ref().unwrap_or(program);
        self.feed.push(comp, target, rate, move |shot| _ = tx.send(Order::Shot(shot)));
    }

    pub fn status(&self) -> StreamingStatus {
        self.shared.lock().unwrap().status.clone()
    }

    /// Ferme sans attendre ; à joindre plus tard.
    pub fn stop(mut self) -> Option<JoinHandle<()>> {
        self.tx = None;
        self.thread.take()
    }
}

struct Encoding {
    settings: StreamSettings,
    to: Vec<Address>,
    shared: Arc<Mutex<Shared>>,
    cast: Option<Open>,
    /// Destinations gardées pendant une panne de l'encodeur.
    links: Vec<Link>,
    /// Images répétées par les encodeurs précédents.
    before: u64,
    retry: Option<Instant>,
}

struct Open {
    cast: Broadcast,
    format: ((u32, u32), FrameRate),
    /// Numéro de sa première image.
    first: u64,
}

impl Encoding {
    fn run(mut self, rx: Receiver<Order>, format: ((u32, u32), FrameRate)) {
        let opened = self.open(format, 0);
        self.report(opened);
        self.shared.lock().unwrap().ready = true;
        for order in rx {
            let done = match order {
                Order::Shot(shot) => self.write(shot),
                Order::SendTo(to) => {
                    self.to = to;
                    if let Some(o) = &mut self.cast {
                        o.cast.send_to(&self.to);
                    }
                    Ok(())
                }
            };
            self.report(done);
        }
    }

    fn report(&mut self, done: Result<(), String>) {
        let failed = done.is_err();
        let mut shared = self.shared.lock().unwrap();
        let s = &mut shared.status;
        if let Err(e) = done {
            log::error!("stream : {e}");
            s.error = Some(e);
        }
        if let Some(o) = &self.cast {
            s.links = o.cast.status();
            s.lost = self.before + o.cast.lost();
            if !failed {
                s.error = None;
                s.encoder = o.cast.encoder();
            }
        }
        drop(shared);
        if failed {
            self.retry = Some(Instant::now());
            self.close();
        }
    }

    fn open(&mut self, format: ((u32, u32), FrameRate), first: u64) -> Result<(), String> {
        let (size, rate) = format;
        let links = std::mem::take(&mut self.links);
        match Broadcast::open(&self.settings, size, (rate.num, rate.den), links) {
            Ok(mut cast) => {
                cast.send_to(&self.to);
                self.cast = Some(Open { cast, format, first });
                Ok(())
            }
            Err((e, links)) => {
                self.links = links;
                Err(e)
            }
        }
    }

    fn close(&mut self) {
        if let Some(o) = self.cast.take() {
            self.before += o.cast.lost();
            self.links = o.cast.into_links();
        }
    }

    fn write(&mut self, shot: Shot) -> Result<(), String> {
        let p = &shot.picture;
        let format = ((p.width, p.height), shot.rate);
        if self.cast.as_ref().is_some_and(|o| o.format != format) {
            self.close();
        }
        if self.cast.is_none() {
            if self.retry.is_some_and(|t| t.elapsed() < RETRY) {
                return Ok(());
            }
            self.open(format, shot.index)?;
        }
        let Some(o) = &mut self.cast else { return Ok(()) };
        let index = shot.index - o.first;
        p.read(|data| o.cast.push(data, index, &shot.sound)).unwrap_or(Ok(()))
    }
}
