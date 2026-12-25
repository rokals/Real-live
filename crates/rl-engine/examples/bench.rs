//! Mesure le moteur sans interface : `cargo run --release --example bench -- 20 a.mp4 b.mp4`
use rl_engine::*;
use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).expect("durée en secondes, puis fichiers");
    // `BENCH_FORMAT=1280x720x50` pour une autre sortie que 1080p50.
    let format = std::env::var("BENCH_FORMAT").ok().map_or(VideoFormat::default(), |f| {
        let v: Vec<u32> = f.split('x').map(|n| n.parse().expect("LxHxFPS")).collect();
        VideoFormat::new(v[0], v[1], v[2], 1)
    });
    let (device, queue) = rl_gpu::headless_device().expect("GPU");
    let e = Engine::start(device, queue, format, || {});
    let ids: Vec<_> = args.map(|f| e.add(SourceSpec::File(f.into()))).collect();
    for id in &ids {
        e.send(Command::Loop(*id, true));
        e.send(Command::Play(*id, true));
    }
    // La première est à l'antenne : c'est le rendu pleine résolution qui coûte.
    e.send(Command::CutTo(ids.first().copied()));
    let start = Instant::now();
    let ram = || memory_stats::memory_stats().map_or(0, |m| m.physical_mem >> 20);
    while start.elapsed() < Duration::from_secs(seconds) {
        std::thread::sleep(Duration::from_secs(seconds.div_ceil(10)));
        let snap = e.snapshot();
        let s = snap.stats;
        let late: u64 = snap.inputs.iter().filter_map(|i| i.media.as_ref()).map(|m| m.late).sum();
        println!(
            "{:4} s  {:6.2} i/s  {:4} perdues  {late:4} en retard  {:5.1} ms  file {:3} Mo  RAM {:4} Mo",
            start.elapsed().as_secs(),
            s.fps,
            s.dropped,
            s.work_ms,
            s.buffered >> 20,
            ram()
        );
    }
}
