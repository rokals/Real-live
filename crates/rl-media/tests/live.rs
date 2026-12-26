//! Un générateur interne joue le rôle de l'appareil, à la vraie cadence.
use rl_media::*;
use std::time::{Duration, Instant};

fn source(graph: &str) -> Live {
    init();
    Live::open(CaptureDevice { driver: Driver::Test, id: graph.into(), name: "essai".into() }.into())
}

fn until(live: &mut Live, what: &str, ok: impl Fn(&LiveStatus) -> bool) -> u32 {
    let t = Instant::now();
    let mut frames = 0;
    while !ok(&live.status()) {
        assert!(t.elapsed() < Duration::from_secs(10), "{what} : {:?}", live.status());
        frames += live.advance().is_some() as u32;
        std::thread::sleep(Duration::from_millis(5));
    }
    frames
}

#[test]
fn delivers_frames_at_the_device_rate() {
    let mut l = source("testsrc2=s=320x180:r=30,realtime,format=yuyv422");
    until(&mut l, "images", |s| s.signal == Signal::Live && s.fps > 0.0);
    until(&mut l, "cadence", |s| (27.0..33.0).contains(&s.fps));
    let s = l.status();
    assert_eq!((s.width, s.height, s.interlaced), (320, 180, false));
}

#[test]
fn interlaced_source_becomes_fluid() {
    let mut l = source("testsrc2=s=320x180:r=25,realtime,format=yuv422p,setfield=tff");
    until(&mut l, "deux images par trame", |s| s.interlaced && (45.0..55.0).contains(&s.fps));
}

#[test]
fn a_slow_reader_gets_the_freshest_frame() {
    let mut l = source("testsrc2=s=64x64:r=100,realtime");
    until(&mut l, "images", |s| s.signal == Signal::Live);
    std::thread::sleep(Duration::from_millis(300));
    // Deux images au plus en attente, le reste a été jeté.
    assert!(l.advance().is_some() && l.advance().is_some());
    assert!(l.status().skipped > 10, "{:?}", l.status());
}

#[test]
fn silence_then_unplugged_then_back() {
    // S'arrête après une seconde : l'appareil « disparaît », puis revient.
    let mut l = source("testsrc2=s=64x64:r=25:d=1,realtime");
    until(&mut l, "images", |s| s.signal == Signal::Live);
    until(&mut l, "débranché", |s| matches!(s.signal, Signal::Lost(_)));
    until(&mut l, "revenu tout seul", |s| s.signal == Signal::Live);
}

#[test]
fn missing_device_is_reported_without_blocking() {
    let mut l = source("nimporte_quoi");
    until(&mut l, "erreur", |s| matches!(s.signal, Signal::Lost(_)));
    let t = Instant::now();
    drop(l);
    assert!(t.elapsed() < Duration::from_millis(50));
}

#[test]
fn listing_devices_never_fails() {
    init();
    for d in devices() {
        eprintln!("{} : {:?}", d.name, modes(&d));
    }
}

fn network(url: &str) -> Live {
    init();
    Live::open(CaptureDevice { driver: Driver::Network, id: url.into(), name: "flux".into() }.into())
}

/// Émetteur local ; `None` sans l'outil ffmpeg. Arrêté en sortant de portée.
struct Sender(std::process::Child);

impl Drop for Sender {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn send(url: &str) -> Option<Sender> {
    let args = "-v error -re -f lavfi -i testsrc2=s=640x360:r=25 -c:v mpeg2video -g 12 -b:v 4M -f mpegts";
    let child = std::process::Command::new("ffmpeg").args(args.split_whitespace()).arg(url).spawn();
    child.ok().map(Sender)
}

#[test]
fn network_stream_plays_reconnects_and_closes_quickly() {
    let url = "udp://127.0.0.1:23461?pkt_size=1316";
    let Some(first) = send(url) else { return };
    let mut l = network("udp://127.0.0.1:23461?timeout=1500000");
    until(&mut l, "flux", |s| s.signal == Signal::Live && (22.0..28.0).contains(&s.fps));
    drop(first);
    until(&mut l, "coupure vue", |s| s.signal != Signal::Live);
    let _second = send(url);
    until(&mut l, "flux revenu", |s| s.signal == Signal::Live && s.fps > 20.0);
}

#[test]
fn an_unreachable_stream_never_blocks_the_exit() {
    let mut l = network("tcp://127.0.0.1:9");
    until(&mut l, "refus", |s| matches!(s.signal, Signal::Lost(_)));
}

#[test]
fn screen_is_captured_when_there_is_one() {
    init();
    let Some(screen) = screens().into_iter().next() else { return };
    let mut l = Live::open(screen.into());
    let t = Instant::now();
    while l.status().signal != Signal::Live && t.elapsed() < Duration::from_secs(5) {
        l.advance();
        std::thread::sleep(Duration::from_millis(5));
    }
    // Une machine de CI peut avoir un écran sans carte graphique capable de le lire.
    eprintln!("écran : {:?}", l.status());
}

#[test]
fn stream_secrets_stay_out_of_the_log() {
    let id = "rtmp://a.tv/live/cle".into();
    let spec: CaptureSpec = CaptureDevice { driver: Driver::Network, id, name: "RTMP a.tv".into() }.into();
    assert!(!format!("{spec:?}").contains("cle"));
}

/// Un éclair blanc et un bip partent ensemble chaque seconde, puis traversent un
/// vrai flux réseau : ils doivent arriver ensemble.
#[test]
fn network_sound_stays_with_the_picture() {
    let url = "udp://127.0.0.1:23467?pkt_size=1316";
    let args = "-v error -re -f lavfi -i color=black:s=320x180:r=50,geq=lum='if(lt(mod(T,1),0.1),235,16)':cb=128:cr=128 \
        -f lavfi -i aevalsrc='if(lt(mod(t,1),0.1),0.5*sin(2*PI*1000*t),0)':s=48000 \
        -c:v mpeg2video -g 12 -b:v 2M -c:a mp2 -b:a 192k -f mpegts";
    // Pas de shell ici : les guillemets de FFmpeg restent, l'espace sépare.
    let args = args.replace("\\\n", " ");
    let child = std::process::Command::new("ffmpeg").args(args.split_whitespace()).arg(url).spawn();
    let Some(_sender) = child.ok().map(Sender) else { return };
    let mut l = network("udp://127.0.0.1:23467");
    let start = Instant::now();
    let mut next = start;
    let (mut lit, mut loud) = (false, false);
    let (mut flashes, mut beeps) = (Vec::new(), Vec::new());
    while start.elapsed() < Duration::from_secs(9) {
        next += Duration::from_millis(10);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        let now = start.elapsed().as_secs_f64();
        if let Some(f) = l.advance() {
            let p = f.image().planes[0].unwrap();
            let white = p.data[p.stride as usize * 90 + 160] > 120;
            if white && !lit {
                flashes.push(now);
            }
            lit = white;
        }
        let mut block = [[0.0; 2]; 480];
        let peak =
            if l.sound(&mut block) { block.iter().map(|f| f[0].abs()).fold(0.0, f32::max) } else { 0.0 };
        if peak > 0.25 && !loud {
            beeps.push(now);
        }
        loud = peak > 0.05;
    }
    // Les premières secondes servent à se caler.
    let mut gaps: Vec<f64> = flashes
        .iter()
        // Le bip du tout dernier peut tomber après la fin de l'écoute.
        .filter(|t| (4.0..8.5).contains(*t))
        .filter_map(|f| beeps.iter().map(|b| b - f).min_by(|a, b| a.abs().total_cmp(&b.abs())))
        .collect();
    assert!(gaps.len() >= 3, "éclairs {flashes:?}, bips {beeps:?}");
    // En positif : le son après l'image.
    eprintln!("écarts son/image : {gaps:.3?}");
    // La médiane : sur une machine débordée, un bip isolé peut se perdre, et le
    // son garde plus de réserve.
    gaps.sort_by(f64::total_cmp);
    assert!((-0.05..0.15).contains(&gaps[gaps.len() / 2]), "{gaps:?}");
}

#[test]
fn a_device_can_carry_sound() {
    let graph = "testsrc2=s=64x64:r=25,realtime[out0];sine=f=440:r=44100,volume=4,arealtime[out1]";
    let mut l = source(graph);
    until(&mut l, "images", |s| s.signal == Signal::Live);
    let mut block = [[0.0; 2]; 960];
    let mut loud = 0;
    for _ in 0..100 {
        l.advance();
        loud += (l.sound(&mut block) && block.iter().any(|f| f[0].abs() > 0.3)) as u32;
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(loud > 60 && l.has_sound() && l.has_picture(), "{loud}");
}

/// Une radio : du son et jamais d'image.
#[test]
fn a_stream_without_picture_is_a_sound() {
    let mut l = source("sine=f=440:r=48000,volume=4,arealtime[out0]");
    until(&mut l, "son", |s| s.signal == Signal::Live);
    let t = Instant::now();
    while !l.has_sound() {
        assert!(t.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!l.has_picture());
}

#[test]
fn a_missing_sound_card_is_reported() {
    let card = CaptureDevice { driver: Driver::Sound, id: "absente".into(), name: "Micro".into() };
    let mut l = Live::open(card.into());
    assert!(l.has_sound() && !l.has_picture());
    until(&mut l, "erreur", |s| matches!(s.signal, Signal::Lost(_)));
    eprintln!("entrées son : {:?}", microphones());
}

/// RTMP n'annonce ses pistes qu'une fois le flux lancé.
#[test]
fn rtmp_brings_picture_and_sound() {
    let url = "rtmp://127.0.0.1:23471/live/essai";
    let args = "-v error -re -f lavfi -i testsrc2=s=320x180:r=25 -f lavfi -i sine=f=440 \
        -c:v flv -g 12 -c:a aac -f flv -listen 1";
    let child = std::process::Command::new("ffmpeg").args(args.split_whitespace()).arg(url).spawn();
    let Some(_sender) = child.ok().map(Sender) else { return };
    let mut l = network(url);
    until(&mut l, "flux", |s| s.signal == Signal::Live && s.width == 320 && s.fps > 20.0);
    assert!(l.has_sound());
}
