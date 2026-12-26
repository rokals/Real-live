//! Coût du moteur : `bench <vidéos> <secondes> fichier`. Pour nos mesures.
use rl_engine::*;
use std::time::Duration;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (count, seconds) = (a[1].parse::<u32>().unwrap(), a[2].parse().unwrap());
    let (device, queue) = rl_gpu::headless_device().unwrap();
    let e = Engine::start(device, queue, VideoFormat::new(640, 360, 50, 1), |_| {});
    let ids: Vec<_> = (0..count).map(|_| e.add(SourceSpec::File(a[3].clone().into()))).collect();
    std::thread::sleep(Duration::from_secs(2));
    ids.iter().for_each(|i| e.send(Command::Loop(*i, true)));
    ids.iter().for_each(|i| e.send(Command::Play(*i, true)));
    std::thread::sleep(Duration::from_secs(seconds));
    let s = e.snapshot();
    let late: u64 = s.inputs.iter().filter_map(|i| i.media.as_ref()).map(|m| m.late).sum();
    println!(
        "{:.1} i/s, {} perdues, {late} en retard, travail {:.2} ms",
        s.stats.fps, s.stats.dropped, s.stats.work_ms
    );
    std::thread::sleep(Duration::from_secs(4));
}
