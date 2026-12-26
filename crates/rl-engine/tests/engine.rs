use rl_engine::*;
use std::time::{Duration, Instant};

fn wait_for(engine: &Engine, what: &str, ok: impl Fn(&Snapshot) -> bool) {
    let t = Instant::now();
    while !ok(&engine.snapshot()) {
        assert!(engine.is_alive(), "le moteur s'est arrêté");
        assert!(t.elapsed() < Duration::from_secs(10), "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn cut_format_change_and_remove() {
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let small = VideoFormat::new(320, 180, 50, 1);
    let e = Engine::start(device.clone(), queue.clone(), small, |_| {});
    let red = e.add(SourceSpec::Color([255, 0, 0]));
    let bars = e.add(SourceSpec::Bars);
    e.mix(0, Mix::CutTo(Some(red)));
    wait_for(&e, "entrées", |s| s.inputs.len() == 2 && s.mixes[0].program == Some(red));
    let frames = e.snapshot().stats.frames;
    wait_for(&e, "rendu", |s| s.stats.frames > frames + 2);
    let px = rl_gpu::read_rgba(&device, &queue, &e.snapshot().mixes[0].program_target);
    assert_eq!(px[..4], [255, 0, 0, 255]);

    // Une entrée inconnue ne doit pas couper l'antenne.
    e.mix(0, Mix::CutTo(Some(InputId(99))));
    e.send(Command::SetFormat(VideoFormat::new(640, 360, 25, 1)));
    wait_for(&e, "format", |s| s.format.width == 640);
    assert_eq!(e.snapshot().mixes[0].program, Some(red));

    e.send(Command::Remove(red));
    wait_for(&e, "retrait", |s| s.inputs.len() == 1);
    assert_eq!(e.snapshot().mixes[0].program, None);
    assert_eq!(e.snapshot().inputs[0].id, bars);
}

#[test]
fn video_plays_on_air_and_pauses_off_air() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rouge.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(
            "-v error -f lavfi -i color=red:s=320x240:r=25:d=3 -c:v mpeg4 -q:v 1 -pix_fmt yuv420p".split(' '),
        )
        .arg(&path)
        .status();
    if made.is_err() {
        return;
    }
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let e = Engine::start(device.clone(), queue.clone(), VideoFormat::new(320, 180, 50, 1), |_| {});
    let video = e.add(SourceSpec::File(path));
    let media = |s: &Snapshot| s.inputs.first().and_then(|i| i.media.clone());
    wait_for(&e, "ouverture", |s| media(s).is_some_and(|m| m.phase == Phase::Ready));
    assert!(!media(&e.snapshot()).unwrap().playing);

    e.mix(0, Mix::CutTo(Some(video)));
    let t = Instant::now();
    wait_for(&e, "lecture", |s| media(s).is_some_and(|m| m.position >= 1.0));
    // Temps réel : ni accéléré, ni ralenti (large tolérance pour la CI).
    let took = t.elapsed().as_secs_f64();
    assert!((0.9..2.0).contains(&took), "{took}");

    let px = rl_gpu::read_rgba(&device, &queue, &e.snapshot().mixes[0].program_target);
    let at = |x: usize, y: usize| &px[(y * 320 + x) * 4..][..3];
    let c = at(160, 90);
    assert!(c[0] > 245 && c[1] < 10 && c[2] < 10, "{c:?}");
    // 4/3 dans du 16/9 : bandes noires sur les côtés.
    assert_eq!(at(5, 90), [0, 0, 0]);

    e.mix(0, Mix::CutTo(None));
    wait_for(&e, "pause", |s| media(s).is_some_and(|m| !m.playing));
    e.send(Command::Remove(video));
    wait_for(&e, "mémoire rendue", |s| s.inputs.is_empty() && s.stats.buffered == 0);
}

/// Ajouter et retirer des vidéos toute une soirée ne doit rien laisser derrière.
#[test]
fn no_leak_when_inputs_come_and_go() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args("-v error -f lavfi -i testsrc2=s=1280x720:r=25:d=2 -c:v mpeg4 -pix_fmt yuv420p".split(' '))
        .arg(&path)
        .status();
    if made.is_err() {
        return;
    }
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let e = Engine::start(device, queue, VideoFormat::new(320, 180, 50, 1), |_| {});
    let ram = || memory_stats::memory_stats().unwrap().physical_mem >> 20;
    let mut warm = 0;
    for round in 0..60 {
        let id = e.add(SourceSpec::File(path.clone()));
        e.mix(0, Mix::CutTo(Some(id)));
        wait_for(&e, "lecture", |s| {
            s.inputs.first().and_then(|i| i.media.as_ref()).is_some_and(|m| m.position > 0.0)
        });
        e.send(Command::Remove(id));
        wait_for(&e, "retrait", |s| s.inputs.is_empty() && s.stats.buffered == 0);
        if round == 19 {
            warm = ram();
        }
    }
    let end = ram();
    eprintln!("RAM : {warm} Mo après 20 tours, {end} Mo après 60");
    assert!(end < warm + 40, "{warm} → {end} Mo");
}
