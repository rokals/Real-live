//! Sans carte sous la main, on parle à un faux pilote bâti sur le SDK officiel.
#![cfg(target_os = "linux")]
use rl_media::*;
use std::process::Command;
use std::time::{Duration, Instant};

/// Écoute à la vraie cadence jusqu'à entendre ces valeurs, stables sur tout un bloc.
fn hear(live: &mut Live, wanted: [f32; 2]) {
    let t = Instant::now();
    loop {
        live.advance();
        let mut block = [[9.0; 2]; 960];
        let near = |f: &[f32; 2]| f.iter().zip(wanted).all(|(v, w)| (v - w).abs() < 0.003);
        if live.sound(&mut block) && block.iter().all(near) {
            return;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "{:?} au lieu de {wanted:?}", block[900]);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn captures_and_follows_the_signal() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("libfake.so");
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-decklink/fake.cpp");
    let built = Command::new("g++")
        .args(["-shared", "-fPIC", "-std=c++17", "-O1", "-w", "-pthread", source, "-o"])
        .arg(&library)
        .status();
    let Ok(built) = built else { return eprintln!("g++ absent : test ignoré") };
    assert!(built.success());
    // SAFETY: seul test de ce programme, aucun autre fil n'est encore lancé.
    unsafe { std::env::set_var("REAL_LIVE_DECKLINK", &library) };
    init();

    let found: Vec<_> = devices().into_iter().filter(|d| d.driver == Driver::DeckLink).collect();
    // La carte de sortie seule n'est pas proposée.
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].name.as_str(), found[0].id.as_str()), ("Fausse DeckLink (1)", "cafe"));

    for _ in 0..3 {
        assert_eq!(channels(&found[0]), 16);
        let voices = Channels { first: 2, mono: false };
        let mut live = Live::open(CaptureSpec { channels: voices, ..found[0].clone().into() });
        let t = Instant::now();
        let mut last = None;
        while !live.status().interlaced || live.status().fps < 45.0 {
            assert!(t.elapsed() < Duration::from_secs(10), "{:?}", live.status());
            last = live.advance().or(last);
            std::thread::sleep(Duration::from_millis(4));
        }
        let s = live.status();
        assert_eq!((s.width, s.height, &s.signal), (1920, 1080, &Signal::Live));
        assert!((s.aspect - 16.0 / 9.0).abs() < 0.01);
        let f = last.expect("une image");
        let img = f.image();
        assert_eq!(img.matrix, rl_gpu::Matrix::Bt709);
        // Orange, jusqu'au bord droit.
        for (plane, x, expected) in [(0, 1919, 150), (1, 959, 64), (2, 959, 190)] {
            let p = img.planes[plane].unwrap();
            let got = p.data[p.stride as usize * 500 + x] as i32;
            assert!((got - expected).abs() <= 2, "plan {plane} : {got}");
        }
        // La carte refuse 16 voies : 8 suffisent. On écoute les voies 3 et 4.
        hear(&mut live, [3.0 / 16.0, 4.0 / 16.0]);
        drop(live);
        // Le temps que la carte soit rendue avant de la rouvrir.
        std::thread::sleep(Duration::from_millis(300));
    }
}
