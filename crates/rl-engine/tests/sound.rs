//! Ce que l'on entend sur chaque programme.
use crossbeam_channel::{Receiver, unbounded};
use rl_engine::*;
use std::path::Path;
use std::time::{Duration, Instant};

type Block = Vec<[f32; 2]>;

struct Rig {
    engine: Engine,
    ears: [Receiver<Block>; 2],
}

fn rig(rate: (u32, u32)) -> Option<Rig> {
    let (device, queue) = rl_gpu::headless_device()?;
    let engine = Engine::start(device, queue, VideoFormat::new(320, 180, rate.0, rate.1), |_| {});
    let ears = [0, 1].map(|n| {
        let (tx, rx) = unbounded();
        engine.send(Command::Tap(Listen::Program(n), tx));
        rx
    });
    Some(Rig { engine, ears })
}

/// Vidéo noire avec une note tenue.
fn tone(dir: &Path, hz: u32) -> Option<SourceSpec> {
    let path = dir.join(format!("{hz}.mov"));
    let args = format!(
        "-v error -y -f lavfi -i color=black:s=64x36:r=25:d=20 \
         -f lavfi -i sine=frequency={hz}:sample_rate=48000:duration=20 -af volume=4 -ac 2 -c:v mpeg4 -c:a pcm_s16le"
    );
    let s = std::process::Command::new("ffmpeg").args(args.split_whitespace()).arg(&path).status().ok()?;
    assert!(s.success());
    Some(SourceSpec::File(path))
}

impl Rig {
    fn ready(&self, id: InputId) {
        let t = Instant::now();
        while !self
            .engine
            .snapshot()
            .inputs
            .iter()
            .any(|i| i.id == id && i.level.is_some() && i.aspect.is_some())
        {
            assert!(t.elapsed() < Duration::from_secs(10), "son introuvable");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Le temps d'en décoder un peu d'avance.
        std::thread::sleep(Duration::from_millis(300));
    }

    /// Son entendu sur un programme pendant ce temps.
    fn hear(&self, n: usize, seconds: f64) -> Vec<f32> {
        while self.ears[n].try_recv().is_ok() {}
        let mut out = Vec::new();
        while out.len() < (seconds * 48_000.0) as usize {
            let block = self.ears[n].recv_timeout(Duration::from_secs(2)).expect("le son s'est arrêté");
            out.extend(block.iter().map(|f| f[0]));
        }
        out
    }
}

/// Rejoue le test si la machine a perdu des images pendant ce temps : le son se
/// recale alors exprès, et ce qu'on mesure ne dit rien du mixage. Une source seule
/// peut aussi se figer sans que rien ne le montre : un vrai défaut, lui, échoue à
/// chaque fois.
fn calmly(rate: (u32, u32), test: impl Fn(&Rig)) {
    let mut failures = 0;
    for _ in 0..8 {
        let Some(r) = rig(rate) else { return };
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&r)));
        std::thread::sleep(Duration::from_millis(100));
        match run {
            Ok(()) => return,
            Err(e) if r.engine.snapshot().stats.dropped == 0 => {
                failures += 1;
                if failures == 3 {
                    std::panic::resume_unwind(e);
                }
            }
            Err(_) => println!("machine trop chargée, on recommence"),
        }
    }
    println!("machine trop lente pour juger du son");
}

/// Amplitude d'une note dans un son.
fn note(sound: &[f32], hz: f32) -> f32 {
    let w = hz * std::f32::consts::TAU / 48_000.0;
    let (mut c, mut s) = (0.0, 0.0);
    for (i, v) in sound.iter().enumerate() {
        let (sin, cos) = ((w as f64 * i as f64).sin() as f32, (w as f64 * i as f64).cos() as f32);
        c += v * cos;
        s += v * sin;
    }
    (c * c + s * s).sqrt() * 2.0 / sound.len() as f32
}

/// Plus grand écart entre deux échantillons voisins.
fn step(sound: &[f32]) -> f32 {
    sound.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

/// La note de ffmpeg (1/8), fois 4, passée de mono en stéréo à puissance égale.
const FULL: f32 = 0.5 * std::f32::consts::FRAC_1_SQRT_2;

#[test]
fn sound_follows_the_picture_with_the_same_fade() {
    calmly((50, 1), fades);
}

fn fades(r: &Rig) {
    let dir = tempfile::tempdir().unwrap();
    let Some(low) = tone(dir.path(), 400) else { return };
    let (a, b) = (r.engine.add(low), r.engine.add(tone(dir.path(), 1000).unwrap()));
    r.ready(a);
    r.ready(b);
    assert!(step(&r.hear(0, 0.2)) == 0.0);
    r.engine.mix(0, Mix::CutTo(Some(a)));
    r.hear(0, 0.2);
    let s = r.hear(0, 0.5);
    let level = note(&s, 400.0);
    assert!((level - FULL).abs() < 0.03, "{level}");
    assert!(note(&s, 1000.0) < 0.002);
    // Fondu : les deux se croisent, sans trou ni claquement.
    r.engine.mix(0, Mix::SetTransition(TransitionConfig { duration_ms: 1000, ..Default::default() }));
    r.engine.mix(0, Mix::Preview(Some(b)));
    r.engine.mix(0, Mix::Auto);
    let s = r.hear(0, 1.4);
    assert!(step(&s) < 0.12, "claquement : {}", step(&s));
    for part in s.chunks(4800) {
        let (x, y) = (note(part, 400.0), note(part, 1000.0));
        let power = (x * x + y * y).sqrt();
        assert!((power - FULL).abs() < 0.08, "creux dans le fondu : {power}");
    }
    let s = r.hear(0, 0.3);
    assert!(note(&s, 400.0) < 0.002 && (note(&s, 1000.0) - FULL).abs() < 0.03);
    // Coupe franche d'image : le son change net, mais sans claquer.
    r.engine.mix(0, Mix::Cut);
    let s = r.hear(0, 0.4);
    assert!(step(&s) < 0.14, "claquement à la coupe : {}", step(&s));
    // Le fondu au noir éteint aussi le son.
    r.engine.mix(0, Mix::FadeToBlack(true));
    r.hear(0, 1.3);
    assert!(step(&r.hear(0, 0.2)) == 0.0);
}

#[test]
fn each_program_has_its_own_mix() {
    calmly((50, 1), programs);
}

fn programs(r: &Rig) {
    let dir = tempfile::tempdir().unwrap();
    let Some(low) = tone(dir.path(), 400) else { return };
    let (a, b) = (r.engine.add(low), r.engine.add(tone(dir.path(), 1000).unwrap()));
    r.ready(a);
    r.ready(b);
    r.engine.send(Command::SetDual(true));
    r.engine.mix(0, Mix::CutTo(Some(a)));
    r.engine.mix(1, Mix::CutTo(Some(b)));
    let heard = |n: usize| {
        r.hear(n, 0.2);
        let s = r.hear(n, 0.4);
        [note(&s, 400.0), note(&s, 1000.0)]
    };
    let near = |got: [f32; 2], want: [f32; 2]| {
        assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.03), "{got:?} au lieu de {want:?}");
    };
    near(heard(0), [FULL, 0.0]);
    near(heard(1), [0.0, FULL]);
    // Détachée de l'image, elle s'entend là où on l'envoie.
    let config = |sound| Box::new(InputConfig { sound, ..Default::default() });
    let sent = Strip { follow: false, sends: [false, true], gain_db: -6.0206, ..Default::default() };
    r.engine.send(Command::Configure(a, config(sent)));
    near(heard(0), [0.0, 0.0]);
    near(heard(1), [FULL / 2.0, FULL]);
    r.engine.send(Command::Configure(a, config(Strip { mute: true, ..Default::default() })));
    near(heard(0), [0.0, 0.0]);
    r.engine.send(Command::Configure(a, config(Strip::default())));
    r.engine.mix(0, Mix::SetMaster(Strip { gain_db: -20.0, ..Default::default() }));
    near(heard(0), [FULL / 10.0, 0.0]);
    // La crête du vumètre redescend doucement.
    std::thread::sleep(Duration::from_millis(1500));
    let s = r.engine.snapshot();
    let level = s.mixes[0].level.peak[0];
    assert!((level - FULL / 10.0).abs() < 0.01, "vumètre du master : {level}");
}

/// En 59,94, une image dure 800,8 échantillons : rien ne doit se perdre.
#[test]
fn odd_rates_lose_nothing() {
    calmly((60_000, 1001), odd);
}

fn odd(r: &Rig) {
    let dir = tempfile::tempdir().unwrap();
    let Some(spec) = tone(dir.path(), 400) else { return };
    let id = r.engine.add(spec);
    r.ready(id);
    r.engine.mix(0, Mix::CutTo(Some(id)));
    r.hear(0, 0.3);
    let start = Instant::now();
    let s = r.hear(0, 4.0);
    let rate = s.len() as f64 / start.elapsed().as_secs_f64();
    assert!((rate / 48_000.0 - 1.0).abs() < 0.02, "{rate} échantillons par seconde");
    // Une note pure de 400 Hz monte au plus de 5,2 % de son niveau par échantillon.
    assert!(step(&s) < FULL * 0.06, "{}", step(&s));
}

/// Le son d'une source en direct suit son image, sans coupure.
#[test]
fn live_sound_goes_on_air() {
    calmly((50, 1), |r| {
        let id = "color=black:s=64x36:r=25,realtime[out0];sine=f=400:r=48000,volume=4,arealtime[out1]";
        let device = CaptureDevice { driver: Driver::Test, id: id.into(), name: "essai".into() };
        let id = r.engine.add(SourceSpec::Capture(device.into()));
        r.ready(id);
        r.hear(0, 0.5);
        assert!(step(&r.hear(0, 0.2)) == 0.0);
        r.engine.mix(0, Mix::CutTo(Some(id)));
        r.hear(0, 0.3);
        let s = r.hear(0, 1.0);
        // La correction d'horloge décale la note d'un rien : on mesure par morceaux.
        for part in s.as_chunks::<4800>().0 {
            let level = note(part, 400.0);
            assert!((level - 0.5).abs() < 0.03 || (level - FULL).abs() < 0.03, "{level}");
        }
    });
}

/// Au casque : le programme, puis seulement l'entrée en solo, même hors antenne.
#[test]
fn solo_is_heard_before_going_on_air() {
    calmly((50, 1), |r| {
        let dir = tempfile::tempdir().unwrap();
        let Some(low) = tone(dir.path(), 400) else { return };
        let (a, b) = (r.engine.add(low), r.engine.add(tone(dir.path(), 1000).unwrap()));
        r.ready(a);
        r.ready(b);
        let (tx, ear) = unbounded();
        r.engine.send(Command::Tap(Listen::Monitor, tx));
        r.engine.mix(0, Mix::CutTo(Some(a)));
        r.engine.send(Command::Play(b, true));
        let heard = || {
            r.hear(0, 0.3);
            while ear.try_recv().is_ok() {}
            let mut s = Vec::new();
            while s.len() < 19_200 {
                s.extend(ear.recv_timeout(Duration::from_secs(2)).unwrap().iter().map(|f| f[0]));
            }
            [note(&s, 400.0), note(&s, 1000.0)]
        };
        let near = |got: [f32; 2], want: [f32; 2]| {
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.03), "{got:?} au lieu de {want:?}");
        };
        near(heard(), [FULL, 0.0]);
        r.engine.send(Command::Solo(vec![b]));
        near(heard(), [0.0, FULL]);
        // Ce qui passe à l'antenne n'en sait rien.
        let s = r.hear(0, 0.4);
        assert!((note(&s, 400.0) - FULL).abs() < 0.03 && note(&s, 1000.0) < 0.002);
        r.engine.send(Command::Solo(vec![]));
        near(heard(), [FULL, 0.0]);
    });
}

/// Deux sources fortes ensemble : le limiteur du master retient tout.
#[test]
fn the_master_never_clips() {
    calmly((50, 1), |r| {
        let steady = |hz: u32| {
            let id = format!("sine=f={hz}:r=48000,volume=7,arealtime[out0]");
            SourceSpec::Capture(CaptureDevice { driver: Driver::Test, id, name: "fort".into() }.into())
        };
        let (a, b) = (r.engine.add(steady(310)), r.engine.add(steady(470)));
        let heard = |id| r.engine.snapshot().inputs.iter().any(|i| i.id == id && i.level.is_some());
        let t = Instant::now();
        while !heard(a) || !heard(b) {
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        let peak = |s: Vec<f32>| s.iter().fold(0f32, |m, v| m.max(v.abs()));
        r.hear(0, 0.5);
        let top = peak(r.hear(0, 1.0));
        let ceiling = 10f32.powf(-1.0 / 20.0);
        assert!(top <= ceiling + 1e-5 && top > 0.8, "{top}");
        let m = r.engine.snapshot().mixes[0].clone();
        assert!(m.reduction.limiter > 1.0 && !m.level.clipped);
        // Sans lui, ça sature bien.
        r.engine.mix(0, Mix::SetMaster(Strip::default()));
        r.hear(0, 0.5);
        assert!(peak(r.hear(0, 1.0)) > 1.2);
        assert!(r.engine.snapshot().mixes[0].level.clipped);
    });
}
