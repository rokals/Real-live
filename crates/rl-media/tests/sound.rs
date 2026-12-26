//! Le son des fichiers, comparé à ce qu'on y a mis.
use rl_core::MemoryBudget;
use rl_media::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const BLOCK: usize = 960;
const DT: f64 = 0.02;

fn make(dir: &Path, name: &str, args: &str) -> Option<PathBuf> {
    let path = dir.join(name);
    let s =
        Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args.split_whitespace()).arg(&path).status();
    match s {
        Ok(s) => {
            assert!(s.success(), "{args}");
            Some(path)
        }
        Err(_) => None,
    }
}

/// Un bip de 100 ms à chaque seconde pleine, avec une image blanche au même moment.
const FLASH: &str = "-f lavfi -i color=black:s=64x36:r=50:d=4,geq=lum='if(lt(mod(T,1),0.1),235,16)':cb=128:cr=128 \
    -f lavfi -i aevalsrc=exprs='if(lt(mod(t,1),0.1),0.5*sin(2*PI*1000*t),0)':s=48000:d=4:c=stereo";

fn open(path: PathBuf) -> Player {
    init();
    let mut p = Player::open(path, MemoryBudget::new(64 << 20), false);
    let t = Instant::now();
    while p.info().is_none() || !p.has_sound() {
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", p.status());
        p.advance(0.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(150));
    p
}

fn peak(block: &[[f32; 2]]) -> f32 {
    block.iter().fold(0.0, |m, f| m.max(f[0].abs()))
}

/// Pour chaque bloc : image claire (si elle change), crête, son.
type Moment = (Option<bool>, f32, Vec<[f32; 2]>);

fn play(p: &mut Player, seconds: f64) -> Vec<Moment> {
    let start = Instant::now();
    let mut out = Vec::new();
    for n in 0..(seconds / DT) as u32 {
        let bright = p.advance(DT).map(|f| {
            let img = f.image();
            img.planes[0].unwrap().data[32] > 120
        });
        let mut block = vec![[0.0; 2]; BLOCK];
        p.sound(&mut block);
        out.push((bright, peak(&block), block));
        let due = start + Duration::from_secs_f64((n + 1) as f64 * DT);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
    }
    out
}

/// Écart moyen, en blocs, entre les éclairs et les bips.
fn offset(run: &[Moment]) -> (usize, f64) {
    let mut bright = false;
    let (mut flashes, mut beeps) = (Vec::new(), Vec::new());
    for (n, (b, level, _)) in run.iter().enumerate() {
        let now = b.unwrap_or(bright);
        if now && !bright {
            flashes.push(n as f64);
        }
        bright = now;
        let before = if n > 0 { run[n - 1].1 } else { 0.0 };
        if *level > 0.2 && before < 0.2 {
            beeps.push(n as f64);
        }
    }
    let gap =
        |f: &f64| beeps.iter().map(|b| b - f).min_by(|a, b| a.abs().total_cmp(&b.abs())).unwrap_or(99.0);
    let sum: f64 = flashes.iter().map(gap).sum();
    (flashes.len(), sum / flashes.len().max(1) as f64)
}

#[test]
fn sound_follows_the_picture_through_seeks_and_loops() {
    let dir = tempfile::tempdir().unwrap();
    let Some(f) = make(dir.path(), "a.mov", &format!("{FLASH} -c:v mpeg4 -q:v 2 -c:a pcm_s16le")) else {
        return;
    };
    let mut p = open(f);
    // À l'arrêt, silence.
    assert!(play(&mut p, 0.1).iter().all(|b| b.1 == 0.0));
    p.set_looping(true);
    p.set_playing(true);
    // Deux tours de boucle : jamais décalé, jamais muet.
    let (count, gap) = offset(&play(&mut p, 9.0));
    assert!(count >= 8 && gap.abs() < 1.01, "{count} éclairs, écart {gap}");
    p.seek(2.5);
    let (count, gap) = offset(&play(&mut p, 2.0)[10..]);
    assert!(count >= 1 && gap.abs() < 1.01, "après recherche : {count}, {gap}");
    p.set_playing(false);
    let rest = play(&mut p, 0.4);
    assert!(rest[2..].iter().all(|b| b.1 < 0.01));
}

#[test]
fn sound_files_play_loop_and_stop_alone() {
    let dir = tempfile::tempdir().unwrap();
    let tone = "-f lavfi -i sine=frequency=440:sample_rate=44100:duration=1.5";
    let Some(f) = make(dir.path(), "a.mp3", &format!("{tone} -ac 1")) else { return };
    let mut p = open(f);
    assert_eq!(p.info().unwrap().kind, MediaKind::Audio);
    p.set_playing(true);
    let run = play(&mut p, 1.2);
    let quiet: Vec<_> = (5..run.len()).filter(|n| run[*n].1 < 0.05).collect();
    assert!(quiet.is_empty(), "{quiet:?}");
    // Aucun saut entre deux échantillons voisins : une note pure de 440 Hz.
    let all: Vec<f32> = run[5..].iter().flat_map(|b| b.2.iter().map(|f| f[0])).collect();
    let level = all.iter().fold(0f32, |m, v| m.max(v.abs()));
    let step = all.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step < level * 0.0576 * 1.15, "saut de {step} pour un niveau de {level}");
    play(&mut p, 0.6);
    assert!(p.status().ended && !p.status().playing);
    p.set_looping(true);
    p.set_playing(true);
    let run = play(&mut p, 3.0);
    assert!(run[10..].iter().filter(|b| b.1 < 0.05).count() <= 6, "blancs entre deux tours");
    assert!(p.status().playing && p.status().position < 1.7);
}

#[test]
fn sound_loops_with_its_part_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let Some(f) = make(dir.path(), "a.mov", &format!("{FLASH} -c:v mpeg4 -q:v 2 -g 12 -c:a pcm_s16le"))
    else {
        return;
    };
    let mut p = open(f);
    p.set_range(Range::new(0.7, 2.3));
    p.set_looping(true);
    // La première image du fichier est blanche elle aussi : on attend celle du morceau.
    let t = Instant::now();
    while p.advance(0.0).is_none() || p.status().position < 0.69 {
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", p.status());
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(200));
    p.set_playing(true);
    // Deux éclairs par tour de 1,6 s.
    let (count, gap) = offset(&play(&mut p, 6.4));
    assert!((7..=9).contains(&count) && gap.abs() < 1.01, "{count} éclairs, écart {gap}");
}

#[test]
fn loudness_of_a_file() {
    let dir = tempfile::tempdir().unwrap();
    // Cinq secondes à −20 dB puis cinq à −30, en 44,1 kHz.
    let tone = "-f lavfi -i aevalsrc='if(lt(t,5),0.1,0.0316228)*sin(2*PI*1000*t)':s=44100:d=10";
    let Some(f) = make(dir.path(), "a.wav", &format!("{tone} -af pan=stereo|c0=c0|c1=c0")) else { return };
    init();
    let all = measure_loudness(&f, Range::default(), |_| true).unwrap().unwrap();
    // Le passage à −30 est à la limite du seuil relatif : entre les deux.
    assert!((-23.1..-19.9).contains(&all.0) && (all.1 - 0.1).abs() < 0.005, "{all:?}");
    let end = measure_loudness(&f, Range::new(5.5, 9.0), |_| true).unwrap().unwrap();
    assert!((end.0 + 30.0).abs() < 0.2, "{end:?}");
}
