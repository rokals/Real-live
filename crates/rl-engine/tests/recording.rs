//! Enregistre pour de vrai, puis relit avec `ffprobe`.
use rl_engine::media::{Container, Maker, RecordSettings};
use rl_engine::*;
use std::path::Path;
use std::process::Command as Process;
use std::time::{Duration, Instant};

/// Images (décodées une à une), secondes de son, largeur, cadence.
fn probe(path: &Path) -> Option<(u32, f64, u32, String)> {
    let ask = |stream: &str, entries: &str| {
        let out = Process::new("ffprobe")
            .args(["-v", "error", "-count_frames", "-select_streams", stream, "-show_entries", entries])
            .args(["-of", "default=nw=1:nk=1"])
            .arg(path)
            .output()
            .ok()?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8(out.stdout).unwrap();
        Some(text.lines().map(str::to_string).collect::<Vec<_>>())
    };
    let v = ask("v", "stream=width,r_frame_rate,nb_read_frames")?;
    let a = ask("a", "stream=nb_read_frames")?;
    let samples = a[0].parse::<f64>().unwrap() * 1024.0;
    Some((v[2].parse().unwrap(), samples / 48_000.0, v[0].parse().unwrap(), v[1].clone()))
}

fn until(what: &str, e: &Engine, ok: impl Fn(&Snapshot) -> bool) {
    let t = Instant::now();
    while !ok(&e.snapshot()) {
        assert!(t.elapsed() < Duration::from_secs(30), "{what} : {:?}", e.snapshot().recordings);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settings() -> RecordSettings {
    RecordSettings {
        maker: Some(Maker::Software),
        megabits: 1.0,
        container: Container::Mkv,
        ..Default::default()
    }
}

fn engine() -> Option<Engine> {
    let (device, queue) = rl_gpu::headless_device()?;
    Some(Engine::start(device, queue, VideoFormat::new(320, 180, 50, 1), |_| {}))
}

#[test]
fn each_program_goes_to_its_file() {
    let Some(e) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let bars = e.add(SourceSpec::Bars);
    e.mix(0, Mix::CutTo(Some(bars)));
    let file = |n: usize| Recording {
        // Un dossier qui n'existe pas encore.
        path: dir.path().join("Direct").join(format!("P{}.mkv", n + 1)),
        route: Route::Program(n),
        settings: settings(),
    };
    e.send(Command::Record(vec![file(0), file(1)]));
    until("départ", &e, |s| s.recordings.len() == 2 && s.recordings.iter().all(|r| r.seconds > 1.0));
    // Le premier s'arrête, l'autre continue sans rien voir.
    e.send(Command::Record(vec![file(1)]));
    until("premier refermé", &e, |s| s.recordings.len() == 1);
    // La cadence change : la suite va dans un autre fichier.
    e.send(Command::SetFormat(VideoFormat::new(640, 360, 25, 1)));
    until("second fichier", &e, |s| s.recordings[0].files == 2);
    let before = e.snapshot().recordings[0].seconds;
    until("suite", &e, |s| s.recordings[0].seconds > before + 1.0);
    // Quitter le logiciel referme proprement.
    let last = e.snapshot().recordings[0].clone();
    assert_eq!((last.state, last.route), (RecordingState::Running, Route::Program(1)));
    drop(e);
    let folder = dir.path().join("Direct");
    let check = |name: &str, width: u32, fps: f64, rate: &str| {
        let Some((images, sound, w, r)) = probe(&folder.join(name)) else { return };
        assert_eq!((w, r.as_str()), (width, rate), "{name}");
        // Des images perdues seraient remplacées : la durée est toujours celle du son.
        let picture = images as f64 / fps;
        assert!(picture >= 1.0 && (picture - sound).abs() < 0.1, "{name} : {picture} s, son {sound} s");
    };
    check("P1.mkv", 320, 50.0, "50/1");
    check("P2.mkv", 320, 50.0, "50/1");
    check("P2_2.mkv", 640, 25.0, "25/1");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
}

#[test]
fn an_impossible_place_is_reported() {
    let Some(e) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    // Un fichier là où il faudrait un dossier.
    let wall = dir.path().join("mur");
    std::fs::write(&wall, "").unwrap();
    let r = Recording { path: wall.join("essai.mkv"), route: Route::Program(0), settings: settings() };
    e.send(Command::Record(vec![r]));
    until("échec", &e, |s| {
        s.recordings.first().is_some_and(|r| matches!(r.state, RecordingState::Failed(_)))
    });
    e.send(Command::Record(Vec::new()));
    until("oubli", &e, |s| s.recordings.is_empty());
}
