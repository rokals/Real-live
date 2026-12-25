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
    let e = Engine::start(device.clone(), queue.clone(), small, || {});
    let red = e.add(SourceSpec::Color([255, 0, 0]));
    let bars = e.add(SourceSpec::Bars);
    e.send(Command::Cut(Some(red)));
    wait_for(&e, "entrées", |s| s.inputs.len() == 2 && s.program == Some(red));
    let frames = e.snapshot().stats.frames;
    wait_for(&e, "rendu", |s| s.stats.frames > frames + 2);
    let px = rl_gpu::read_rgba(&device, &queue, &e.snapshot().program_target);
    assert_eq!(px[..4], [255, 0, 0, 255]);

    // Une entrée inconnue ne doit pas couper l'antenne.
    e.send(Command::Cut(Some(InputId(99))));
    e.send(Command::SetFormat(VideoFormat::new(640, 360, 25, 1)));
    wait_for(&e, "format", |s| s.format.width == 640);
    assert_eq!(e.snapshot().program, Some(red));

    e.send(Command::Remove(red));
    wait_for(&e, "retrait", |s| s.inputs.len() == 1);
    assert_eq!(e.snapshot().program, None);
    assert_eq!(e.snapshot().inputs[0].id, bars);
}
