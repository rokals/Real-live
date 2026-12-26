//! Un programme part vers un serveur joué par `ffmpeg`.
use rl_engine::media::{Address, LinkState, Maker, StreamSettings};
use rl_engine::*;
use std::path::Path;
use std::process::{Child, Command as Process};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Sous Windows, un programme lancé pendant un stream hérite de sa connexion et
/// la garde ouverte : un seul essai à la fois, serveurs lancés d'abord.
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

fn server(port: u32, to: &Path) -> Option<Server> {
    let url = format!("rtmp://127.0.0.1:{port}/live/cle");
    let mut c = Process::new("ffmpeg");
    c.args(["-v", "error", "-y", "-listen", "1", "-analyzeduration", "1000000", "-i", &url, "-c", "copy"])
        .args(["-flush_packets", "1", "-f", "mpegts"])
        .arg(to);
    c.stdin(std::process::Stdio::null()).spawn().ok().map(Server)
}

fn until(what: &str, e: &Engine, ok: impl Fn(&Snapshot) -> bool) {
    let t = Instant::now();
    while !ok(&e.snapshot()) {
        assert!(t.elapsed() < Duration::from_secs(40), "{what} : {:?}", e.snapshot().streams);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn live(s: &Snapshot, n: usize, seconds: u64) -> bool {
    let link = s.streams.first().and_then(|s| s.links.get(n));
    link.is_some_and(|l| matches!(l.state, LinkState::Live(t) if t >= seconds))
}

fn width(path: &Path) -> String {
    let out = Process::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v", "-show_entries", "stream=width,height"])
        .args(["-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines().next().unwrap_or_default().trim_end_matches(',').to_string()
}

/// Largeur, hauteur, couleur du milieu de la première image.
fn picture(path: &Path) -> (String, [u8; 3]) {
    let out = Process::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=160:90:in_color_matrix=bt709",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .output()
        .unwrap();
    (width(path), out.stdout[..3].try_into().unwrap())
}

#[test]
fn a_smaller_picture_goes_to_several_platforms() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let dir = tempfile::tempdir().unwrap();
    let file = |n: &str| dir.path().join(n);
    let Some(a) = server(23491, &file("a.ts")) else { return eprintln!("ffmpeg absent : test ignoré") };
    let b = server(23492, &file("b.ts")).unwrap();
    let e = Engine::start(device, queue, VideoFormat::new(640, 360, 50, 1), |_| {});
    let green = e.add(SourceSpec::Color([0, 255, 0]));
    e.mix(1, Mix::CutTo(Some(green)));
    let to = |id| Address::rtmp(id, &format!("rtmp://127.0.0.1:{}/live", 23490 + id), "cle");
    let stream = |to: Vec<Address>| Streaming {
        route: Route::Program(1),
        settings: StreamSettings { maker: Some(Maker::Software), kilobits: 500 },
        height: Some(180),
        to,
    };
    e.send(Command::Stream(vec![stream(vec![to(1)])]));
    until("première", &e, |s| live(s, 0, 2));
    // Une seconde destination rejoint la première sans la couper.
    e.send(Command::Stream(vec![stream(vec![to(1), to(2)])]));
    until("seconde", &e, |s| live(s, 1, 2));
    let snap = e.snapshot();
    let (status, stats) = (&snap.streams[0], &snap.streams[0].links[0]);
    assert!(live(&snap, 0, 4) && stats.drops == 0 && status.error.is_none(), "{status:?}");
    // Le serveur analyse un moment de flux avant d'écrire.
    let begun = Instant::now();
    while ["a.ts", "b.ts"].iter().any(|n| width(&file(n)).is_empty()) {
        assert!(begun.elapsed() < Duration::from_secs(30), "aucune image reçue");
        std::thread::sleep(Duration::from_millis(200));
    }
    // Quitter le logiciel dit au revoir aux serveurs, sans traîner.
    let t = Instant::now();
    drop(e);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    a.finish();
    b.finish();
    for name in ["a.ts", "b.ts"] {
        let (size, [r, g, b]) = picture(&file(name));
        assert_eq!(size, "320,180", "{name}");
        assert!(r < 8 && g > 245 && b < 8, "{name} : {r} {g} {b}");
    }
}

/// Changer de format relance l'encodeur : le stream repart tout seul.
#[test]
fn a_new_format_reconnects() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(a) = server(23495, &dir.path().join("a.ts")) else { return };
    let e = Engine::start(device, queue, VideoFormat::new(320, 180, 50, 1), |_| {});
    let settings = StreamSettings { maker: Some(Maker::Software), kilobits: 500 };
    let to = vec![Address::rtmp(1, "rtmp://127.0.0.1:23495/live", "cle")];
    e.send(Command::Stream(vec![Streaming { route: Route::Program(0), settings, height: None, to }]));
    until("en ligne", &e, |s| live(s, 0, 2));
    e.send(Command::SetFormat(VideoFormat::new(640, 360, 25, 1)));
    until("coupure", &e, |s| !live(s, 0, 0));
    drop(a);
    let _b = server(23495, &dir.path().join("b.ts")).unwrap();
    until("retour", &e, |s| live(s, 0, 2));
    // Le serveur analyse quelques secondes de flux avant d'écrire. On n'attend pas
    // sa fin : sous Windows, il a pu hériter d'une reconnexion déjà en cours.
    let begun = Instant::now();
    while width(&dir.path().join("b.ts")) != "640,360" {
        assert!(begun.elapsed() < Duration::from_secs(30), "aucune image reçue");
        std::thread::sleep(Duration::from_millis(200));
    }
}
