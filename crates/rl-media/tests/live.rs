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
