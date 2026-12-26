//! Envoie de vrais streams à un serveur joué par `ffmpeg`.
use rl_media::*;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SIZE: (u32, u32) = (320, 180);
const BLOCK: usize = 960;

/// Voir `streaming.rs` dans `rl-engine`.
static ALONE: Mutex<()> = Mutex::new(());

struct Server(Child);

impl Server {
    /// Il s'arrête de lui-même quand nous raccrochons ; son fichier est alors complet.
    fn finish(mut self) {
        let t = Instant::now();
        while self.0.try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(15), "le serveur attend encore la suite");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Reçoit un stream et l'écrit tel quel.
fn server(url: &str, to: &Path) -> Option<Server> {
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y"]);
    if url.starts_with("rtmp") {
        c.args(["-listen", "1"]);
    }
    c.args(["-analyzeduration", "1000000", "-i", url, "-c", "copy", "-flush_packets", "1", "-f", "mpegts"])
        .arg(to);
    c.stdin(std::process::Stdio::null()).spawn().ok().map(Server)
}

/// Un programme qui tourne à 50 images par seconde.
struct Show {
    cast: Broadcast,
    begun: Instant,
    next: u64,
}

impl Show {
    fn new(to: &[Address]) -> Self {
        let settings = StreamSettings { maker: Some(Maker::Software), kilobits: 500 };
        let mut cast = Broadcast::open(&settings, SIZE, (50, 1), Vec::new()).map_err(|e| e.0).unwrap();
        cast.send_to(to);
        Self { cast, begun: Instant::now(), next: 0 }
    }

    /// Avance jusqu'à ce que ce soit vrai.
    fn until(&mut self, what: &str, ok: impl Fn(&[LinkStatus]) -> bool) {
        let t = Instant::now();
        while !ok(&self.cast.status()) {
            assert!(t.elapsed() < Duration::from_secs(40), "{what} : {:?}", self.cast.status());
            let mut picture = vec![if flash(self.next) { 235 } else { 16 }; (SIZE.0 * SIZE.1) as usize];
            picture.resize(picture.len() * 3 / 2, 128);
            let beep = |n: usize| if flash(self.next) { (n as f32 * 0.13).sin() * 0.5 } else { 0.0 };
            let sound: [_; BLOCK] = std::array::from_fn(|n| [beep(n); 2]);
            self.cast.push(&picture, self.next, &sound).unwrap();
            self.next += 1;
            let due = self.begun + Duration::from_millis(20) * self.next as u32;
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
    }
}

fn live(s: &LinkStatus, seconds: u64) -> bool {
    matches!(s.state, LinkState::Live(t) if t >= seconds)
}

/// L'éclair et le bip tombent ensemble, une fois par seconde.
fn flash(n: u64) -> bool {
    n % 50 == 25
}

fn check(path: &Path, images: usize) {
    let run = |program: &str, before: &[&str], after: &[&str]| {
        let out = Command::new(program).args(["-v", "error"]).args(before).arg(path).args(after).output();
        out.unwrap().stdout
    };
    let times = |stream| {
        let ask = ["-select_streams", stream, "-show_entries", "frame=pts_time", "-of", "csv=p=0"];
        let text = String::from_utf8(run("ffprobe", &ask, &[])).unwrap();
        text.lines().filter_map(|l| l.trim_end_matches(',').parse().ok()).collect::<Vec<f64>>()
    };
    let (video, sound) = (times("v"), times("a"));
    assert!(video.len() >= images, "{} images", video.len());
    // Ni trou, ni accélération.
    assert!(video.windows(2).all(|w| (w[1] - w[0] - 0.02).abs() < 0.002), "cadence irrégulière");
    let gray = ["-map", "v", "-fps_mode", "passthrough", "-vf", "scale=1:1", "-f", "rawvideo"];
    let light = run("ffmpeg", &["-i"], &[&gray[..], &["-pix_fmt", "gray", "-"]].concat());
    let wave = run("ffmpeg", &["-i"], &["-map", "a", "-af", "pan=mono|c0=c0", "-f", "f32le", "-"]);
    let wave: Vec<f32> = wave.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let flashes = light.iter().zip(&video).filter(|(l, _)| **l > 128).map(|(_, t)| *t);
    let mut heard = 0;
    for t in flashes {
        let at = (t - sound[0]) * 48_000.0;
        // Juste avant, le silence ; pendant l'éclair, le bip.
        let peak = |from: f64| {
            let from = (from.max(0.0) as usize).min(wave.len());
            wave[from..(from + 400).min(wave.len())].iter().fold(0.0f32, |m, s| m.max(s.abs()))
        };
        if at > 2000.0 && at + 2000.0 < wave.len() as f64 {
            assert!(peak(at - 1600.0) < 0.1 && peak(at + 280.0) > 0.3, "décalé autour de {t} s");
            heard += 1;
        }
    }
    assert!(heard > 0, "aucun éclair sonore");
}

#[test]
fn a_lost_platform_comes_back_without_disturbing_the_other() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    init();
    let dir = tempfile::tempdir().unwrap();
    let file = |n: &str| dir.path().join(n);
    let first = "rtmp://127.0.0.1:23481/live/etage/cle";
    let Some(a) = server(first, &file("a.ts")) else { return eprintln!("ffmpeg absent : test ignoré") };
    let b = server("rtmp://127.0.0.1:23482/live/autre", &file("b.ts")).unwrap();
    let to = [
        Address::rtmp(1, "rtmp://127.0.0.1:23481/live/etage", "cle"),
        Address::rtmp(2, "rtmp://127.0.0.1:23482/live", "autre"),
    ];
    let mut show = Show::new(&to);
    show.until("en ligne", |s| s.iter().all(|l| live(l, 5)));
    let status = show.cast.status();
    assert!(status.iter().all(|l| l.kilobits > 20 && l.drops == 0), "{status:?}");
    drop(a);
    show.until("coupure", |s| matches!(&s[0].state, LinkState::Retrying(..)));
    let a = server(first, &file("c.ts")).unwrap();
    show.until("retour", |s| live(&s[0], 3));
    let status = show.cast.status();
    assert_eq!((status[0].drops, status[1].drops, status[1].skipped), (1, 0, 0), "{status:?}");
    assert!(live(&status[1], 6), "{status:?}");
    // On en retire une : l'autre continue.
    show.cast.send_to(&to[1..]);
    show.until("la dernière", |s| s.len() == 1 && live(&s[0], 8));
    drop(show);
    farewell();
    a.finish();
    b.finish();
    check(&file("a.ts"), 50);
    check(&file("b.ts"), 350);
    check(&file("c.ts"), 100);
}

#[test]
fn srt_calls_or_waits() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    init();
    let dir = tempfile::tempdir().unwrap();
    let file = |n: &str| dir.path().join(n);
    let options = |list: &[(&str, &str)]| list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let secret = "passphrase=motdepasse&latency=200000";
    let Some(a) = server(&format!("srt://127.0.0.1:23483?mode=listener&{secret}"), &file("a.ts")) else {
        return;
    };
    let calls = [("mode", "caller"), ("passphrase", "motdepasse"), ("latency", "200000")];
    let mut show = Show::new(&[
        Address { id: 1, url: "srt://127.0.0.1:23483".into(), options: options(&calls) },
        Address { id: 2, url: "srt://127.0.0.1:23484".into(), options: options(&[("mode", "listener")]) },
    ]);
    show.until("appel", |s| live(&s[0], 1));
    // Personne n'est encore venu : on attend, ce n'est pas une panne.
    assert_eq!(show.cast.status()[1].state, LinkState::Connecting);
    let b = server("srt://127.0.0.1:23484", &file("b.ts")).unwrap();
    show.until("les deux", |s| s.iter().all(|l| live(l, 3)));
    drop(show);
    farewell();
    a.finish();
    b.finish();
    check(&file("a.ts"), 100);
    check(&file("b.ts"), 80);
}

/// Un serveur qui accepte l'appel puis ne dit plus rien.
#[test]
fn a_silent_server_is_given_up() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    init();
    let _silent = std::net::TcpListener::bind("127.0.0.1:23485").unwrap();
    let mut show = Show::new(&[Address::rtmp(1, "rtmp://127.0.0.1:23485/live", "cle")]);
    let t = Instant::now();
    show.until("abandon", |s| matches!(&s[0].state, LinkState::Retrying(e, 1) if e.contains("répond pas")));
    assert!(t.elapsed() > Duration::from_secs(7));
    // L'arrêt ne traîne pas, même en pleine tentative.
    std::thread::sleep(Duration::from_millis(1500));
    let t = Instant::now();
    drop(show);
    farewell();
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
}
