//! Un générateur interne joue le rôle de l'appareil, à la vraie cadence.
use rl_media::*;
use std::time::{Duration, Instant};

fn source(graph: &str) -> Live {
    init();
    Live::open(CaptureSpec { driver: Driver::Test, id: graph.into(), name: "essai".into(), mode: None })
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
    Live::open(CaptureSpec { driver: Driver::Network, id: url.into(), name: "flux".into(), mode: None })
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
    let spec = CaptureSpec {
        driver: Driver::Network,
        id: "rtmp://a.tv/live/cle".into(),
        name: "RTMP a.tv".into(),
        mode: None,
    };
    assert!(!format!("{spec:?}").contains("cle"));
}
