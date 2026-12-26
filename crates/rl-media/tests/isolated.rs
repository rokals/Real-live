//! Fait tomber pour de bon les processus de lecture, et vérifie qu'on continue.
use rl_core::MemoryBudget;
use rl_media::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

const DT: f64 = 1.0 / 50.0;
static CRASHES: Mutex<Vec<Crash>> = Mutex::new(Vec::new());

fn setup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: avant tout autre fil de ce programme qui lirait l'environnement.
        unsafe { std::env::set_var("REAL_LIVE_CRASH", "piege") };
        isolate(PathBuf::from(env!("CARGO_BIN_EXE_rl-host")), &[]);
        on_crash(|c| CRASHES.lock().unwrap().push(c.clone()));
        init();
    });
}

fn make(dir: &Path, name: &str) -> Option<PathBuf> {
    let out = dir.join(name);
    let made = Command::new("ffmpeg")
        .args("-v error -f lavfi -i testsrc2=s=640x360:r=50:d=20 -f lavfi -i sine=d=20".split(' '))
        .args("-c:v mpeg4 -q:v 5 -g 25 -c:a aac".split(' '))
        .arg(&out)
        .status();
    made.ok().filter(|s| s.success()).map(|_| out)
}

fn reader(of: &str) -> Option<u32> {
    readers().into_iter().find(|r| r.1.contains(of)).map(|r| r.0)
}

fn kill(process: u32) {
    let id = process.to_string();
    let done = match cfg!(windows) {
        true => Command::new("taskkill").args(["/F", "/PID", &id]).output(),
        false => Command::new("kill").args(["-9", &id]).output(),
    };
    assert!(done.unwrap().status.success());
}

fn crashes(of: &str) -> usize {
    CRASHES.lock().unwrap().iter().filter(|c| c.source.contains(of)).count()
}

/// À la vraie cadence, jusqu'à ce que ce soit vrai.
fn play(p: &mut Player, what: &str, mut ok: impl FnMut(&Player, bool, bool) -> bool) {
    let start = Instant::now();
    for n in 1.. {
        let picture = p.advance(DT).is_some();
        let mut block = [[0.0; 2]; 960];
        let sound = p.sound(&mut block) && block.iter().any(|f| f[0].abs() > 0.01);
        if ok(p, picture, sound) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(15), "{what} : {:?}", p.status());
        let due = start + Duration::from_secs_f64(DT) * n;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
    }
}

#[test]
fn a_video_survives_its_decoder() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = make(dir.path(), "show.mov") else { return eprintln!("ffmpeg absent : test ignoré") };
    let mut p = Player::open(path, MemoryBudget::new(64 << 20), false);
    p.set_playing(true);
    play(&mut p, "départ", |p, _, sound| p.status().position > 2.0 && sound);
    for turn in 1..=2 {
        let before = p.status().position;
        kill(reader("show.mov").unwrap());
        play(&mut p, "chute", |_, _, _| crashes("show.mov") == turn);
        // L'image et le son reviennent d'eux-mêmes, là où ils en étaient.
        play(&mut p, "reprise", |p, picture, sound| picture && sound && p.status().position > before);
        let after = p.status().position;
        assert!(after - before < 2.5, "de {before} à {after}");
        assert_eq!(p.status().phase, Phase::Ready);
        assert!(p.status().playing);
    }
    let end = p.status().position + 1.0;
    let mut pictures = 0;
    play(&mut p, "suite", |p, picture, _| {
        pictures += picture as u32;
        p.status().position > end
    });
    assert!(pictures > 40, "{pictures} images en une seconde");
    // Une fois fermé, plus aucun processus.
    drop(p);
    let t = Instant::now();
    while reader("show.mov").is_some() {
        assert!(t.elapsed() < Duration::from_secs(5), "processus oublié");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Un vrai accès mémoire interdit, à chaque lecture de ce fichier.
#[test]
fn a_poisoned_file_is_given_up() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = make(dir.path(), "piege.mov") else { return };
    let mut p = Player::open(path.clone(), MemoryBudget::new(64 << 20), false);
    p.set_playing(true);
    play(&mut p, "abandon", |p, _, _| matches!(p.status().phase, Phase::Failed(_)));
    let seen = CRASHES.lock().unwrap().iter().find(|c| c.source.contains("piege")).cloned().unwrap();
    assert!(seen.reason.contains("mémoire interdit"), "{seen:?}");
    assert!(seen.lines.iter().any(|l| l.contains("plantage demandé")), "{seen:?}");
}

#[test]
fn a_camera_survives_its_driver() {
    setup();
    let device = CaptureDevice {
        driver: Driver::Test,
        id: "testsrc2=s=320x180:r=50".into(),
        name: "Fausse caméra".into(),
    };
    let mut live = Live::open(device.into());
    let mut watch = |what: &str, ok: &dyn Fn(&LiveStatus, u32) -> bool| {
        let (t, mut pictures) = (Instant::now(), 0);
        while !ok(&live.status(), pictures) {
            assert!(t.elapsed() < Duration::from_secs(10), "{what} : {:?}", live.status());
            pictures += live.advance().is_some() as u32;
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    watch("départ", &|s, n| s.signal == Signal::Live && n > 20);
    kill(reader("Fausse caméra").unwrap());
    watch("chute", &|s, _| matches!(&s.signal, Signal::Lost(e) if e.contains("planté")));
    watch("retour", &|s, n| s.signal == Signal::Live && n > 20);
}

#[test]
fn questions_are_answered_from_outside() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = make(dir.path(), "niveau.mov") else { return };
    let mut steps = 0;
    let found = measure_loudness(&path, Range::default(), |_| {
        steps += 1;
        true
    });
    let (lufs, _) = found.unwrap().unwrap();
    assert!((-30.0..-10.0).contains(&lufs) && steps > 100, "{lufs} LUFS, {steps}");
    assert!(measure_loudness(&path, Range::default(), |_| false).is_err());
    assert!(measure_loudness(&dir.path().join("rien.mov"), Range::default(), |_| true).is_err());
    assert!(encoders().iter().any(|e| e.maker == Maker::Software));
}
