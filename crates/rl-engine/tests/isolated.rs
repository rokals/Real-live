//! Des lecteurs qui tombent sans arrêt pendant un show. Demande `REAL_LIVE_HOST`,
//! comme en intégration continue.
use rl_engine::*;
use std::process::Command as Process;
use std::time::{Duration, Instant};

fn kill(process: u32) {
    let id = process.to_string();
    // Il a pu finir entre-temps : peu importe.
    let _ = match cfg!(windows) {
        true => Process::new("taskkill").args(["/F", "/PID", &id]).output(),
        false => Process::new("kill").args(["-9", &id]).output(),
    };
}

#[test]
fn the_show_goes_on_whatever_falls() {
    if std::env::var_os("REAL_LIVE_HOST").is_none() {
        return eprintln!("REAL_LIVE_HOST absent : test ignoré");
    }
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("show.mov");
    let made = Process::new("ffmpeg")
        .args("-v error -f lavfi -i testsrc2=s=320x180:r=50:d=20 -f lavfi -i sine=d=20".split(' '))
        .args("-c:v mpeg4 -q:v 5 -c:a aac".split(' '))
        .arg(&path)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        return eprintln!("ffmpeg absent : test ignoré");
    }
    let e = Engine::start(device, queue, VideoFormat::new(320, 180, 50, 1), |_| {});
    let camera = CaptureDevice {
        driver: Driver::Test,
        id: "testsrc2=s=320x180:r=50,realtime".into(),
        name: "Caméra".into(),
    };
    let inputs = [
        e.add(SourceSpec::File(path.clone())),
        e.add(SourceSpec::Capture(camera.into())),
        e.add(SourceSpec::File(path)),
    ];
    inputs.iter().for_each(|i| e.send(Command::Loop(*i, true)));
    std::thread::sleep(Duration::from_secs(1));
    let begun = Instant::now();
    let (mut frames, mut moved, mut worst) = (e.snapshot().stats.frames, Instant::now(), Duration::ZERO);
    for turn in 0.. {
        if turn % 20 == 0 {
            e.mix(0, Mix::Take(inputs[turn / 20 % 3], turn % 40 == 0));
            media::readers().iter().skip(turn / 20 % 2).step_by(2).for_each(|r| kill(r.0));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert!(e.is_alive());
        let now = e.snapshot().stats.frames;
        if std::mem::replace(&mut frames, now) != now {
            worst = worst.max(moved.elapsed());
            moved = Instant::now();
        }
        if begun.elapsed() > Duration::from_secs(12) {
            break;
        }
    }
    // Un gel de la machine d'essai compte aussi : la limite est large.
    assert!(worst < Duration::from_millis(700), "programme figé {worst:?}");
    // Dès que cela cesse, la caméra revient ; un fichier qui n'a cessé de tomber est
    // déclaré illisible, un autre joue encore.
    let t = Instant::now();
    loop {
        let s = e.snapshot();
        let camera = s.inputs[1].live.as_ref().is_some_and(|l| l.signal == Signal::Live && l.fps > 20.0);
        let settled = |i: usize| match s.inputs[i].media.as_ref().map(|m| &m.phase) {
            Some(Phase::Failed(e)) => e.contains("plante"),
            Some(Phase::Ready) => true,
            _ => false,
        };
        if camera && settled(0) && settled(2) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "{:?}", s.inputs[1].live);
        std::thread::sleep(Duration::from_millis(20));
    }
}
