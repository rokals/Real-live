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
        settings: Some(settings()),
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
    let r = Recording { path: wall.join("essai.mkv"), route: Route::Program(0), settings: Some(settings()) };
    e.send(Command::Record(vec![r]));
    until("échec", &e, |s| {
        s.recordings.first().is_some_and(|r| matches!(r.state, RecordingState::Failed(_)))
    });
    e.send(Command::Record(Vec::new()));
    until("oubli", &e, |s| s.recordings.is_empty());
}

/// Image `n` d'un fichier, en gris et en petit.
fn picture(path: &Path, n: u32) -> Vec<u8> {
    let filter = format!("select=eq(n\\,{n}),scale=16:9,format=gray");
    let out = Process::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-vf", &filter, "-frames:v", "1", "-f", "rawvideo", "-"])
        .output();
    out.unwrap().stdout
}

fn peak(path: &Path) -> f64 {
    let out = Process::new("ffmpeg")
        .args(["-v", "info", "-i"])
        .arg(path)
        .args(["-af", "volumedetect", "-vn", "-f", "null", "-"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    let line = text.lines().find(|l| l.contains("max_volume")).unwrap_or_else(|| panic!("{text}"));
    line.split_whitespace().rev().nth(1).unwrap().parse().unwrap()
}

/// Un clip rouge avec un son à -6 dB environ.
fn clip(dir: &Path, name: &str, args: &[&str]) -> Option<std::path::PathBuf> {
    let path = dir.join(name);
    let done = Process::new("ffmpeg").args(["-v", "error"]).args(args).arg(&path).status().ok()?;
    done.success().then_some(path)
}

#[test]
fn sources_are_recorded_as_they_come() {
    let Some(e) = engine() else { return };
    let dir = tempfile::tempdir().unwrap();
    let sine = "aevalsrc=0.5*sin(2*PI*440*t)|0.5*sin(2*PI*440*t):s=48000:d=30";
    let film = ["-f", "lavfi", "-i", "color=white:s=160x90:r=25:d=30", "-f", "lavfi", "-i", sine];
    let Some(film) =
        clip(dir.path(), "film.mkv", &[&film[..], &["-c:v", "mpeg4", "-c:a", "pcm_s16le"]].concat())
    else {
        return;
    };
    let voice = clip(dir.path(), "voix.wav", &["-f", "lavfi", "-i", sine]).unwrap();
    let bars = e.add(SourceSpec::Bars);
    let (film, voice) = (e.add(SourceSpec::File(film)), e.add(SourceSpec::File(voice)));
    until("ouverture", &e, |s| s.inputs.iter().filter_map(|i| i.media.as_ref()?.info.as_ref()).count() == 2);
    // Tout ce qui pourrait abîmer la prise : rien ne doit s'y voir ni s'y entendre.
    for id in [film, voice] {
        let mut c = InputConfig { placement: Placement::at(0.0, 0.0, 0.1), ..Default::default() };
        c.adjust.brightness = -1.0;
        (c.sound.mute, c.sound.gain_db) = (true, -40.0);
        e.send(Command::Configure(id, Box::new(c)));
    }
    e.send(Command::Play(film, true));
    e.send(Command::Play(voice, true));
    // Un son qui démarre se raccorde au silence : on enregistre après.
    let moved = |i: &InputInfo| i.media.as_ref().is_none_or(|m| m.position > 0.3);
    until("lecture", &e, |s| s.inputs.iter().all(moved));
    e.mix(0, Mix::CutTo(Some(bars)));
    let to = |name: &str, route, settings| Recording { path: dir.path().join(name), route, settings };
    let list = vec![
        to("programme.mkv", Route::Program(0), Some(settings())),
        to("mire.mkv", Route::Clean(bars), Some(settings())),
        to("film_iso.mkv", Route::Clean(film), Some(settings())),
        to("voix_iso.wav", Route::Clean(voice), None),
    ];
    e.send(Command::Record(list));
    until("prises", &e, |s| s.recordings.len() == 4 && s.recordings.iter().all(|r| r.seconds > 1.5));
    let lost: u64 = e.snapshot().recordings.iter().map(|r| r.lost).sum();
    let on_air = |id| e.snapshot().inputs.iter().any(|i| i.id == id && i.on_air);
    assert!(on_air(bars) && !on_air(film) && !on_air(voice), "enregistrer n'est pas diffuser");
    e.send(Command::Record(Vec::new()));
    until("fermeture", &e, |s| s.recordings.is_empty());
    let file = |name: &str| dir.path().join(name);
    let (program, bars, film) =
        (probe(&file("programme.mkv")), probe(&file("mire.mkv")), probe(&file("film_iso.mkv")));
    let (Some(program), Some(bars), Some(film)) = (program, bars, film) else { return };
    // Même départ, même arrivée.
    let gap = |n: u32| n.abs_diff(program.0);
    assert!(gap(bars.0) < 3 && gap(film.0) < 3, "{program:?} {bars:?} {film:?}");
    let wave = std::fs::metadata(file("voix_iso.wav")).unwrap().len();
    let seconds = (wave - 80) as f64 / 288_000.0;
    assert!((seconds - program.0 as f64 / 50.0).abs() < 0.05, "{seconds} s, {} images", program.0);
    // Une machine à la traîne répète des images, pas les mêmes dans chaque fichier.
    for n in [3, 40, 70].into_iter().filter(|_| lost == 0) {
        // La barre de la mire bouge : au même numéro, la même image.
        let (a, b) = (picture(&file("programme.mkv"), n), picture(&file("mire.mkv"), n));
        let gap = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(gap < 12, "image {n} : écart {gap}");
    }
    let whole = picture(&file("film_iso.mkv"), 40);
    assert!(whole.iter().all(|v| *v > 225), "{whole:?}");
    for name in ["film_iso.mkv", "voix_iso.wav"] {
        let peak = peak(&file(name));
        assert!((peak + 6.0).abs() < 0.7, "{name} : {peak} dB");
    }
}
