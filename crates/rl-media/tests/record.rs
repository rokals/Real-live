//! Relit les enregistrements avec un autre programme que le nôtre.
use rl_media::*;
use std::path::Path;
use std::process::Command;

const SIZE: (u32, u32) = (640, 360);
/// Échantillons par image à 50 images par seconde.
const BLOCK: usize = 960;

/// Image unie, et le son qui l'accompagne : l'éclair et le bip tombent ensemble.
fn shot(flash: bool) -> (Vec<u8>, Vec<[f32; 2]>) {
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
    let mut picture = vec![if flash { 235 } else { 16 }; w * h];
    picture.resize(w * h * 3 / 2, 128);
    let beep = |n: usize| if flash { (n as f32 * 0.13).sin() * 0.5 } else { 0.0 };
    (picture, (0..BLOCK).map(|n| [beep(n), 0.0]).collect())
}

fn read(path: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out =
        Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path).args(args).arg("-").output().ok()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Some(out.stdout)
}

/// Luminosité moyenne de chaque image, et le son de gauche.
fn contents(path: &Path) -> Option<(Vec<u8>, Vec<f32>)> {
    let gray = ["-fps_mode", "passthrough", "-vf", "scale=1:1", "-f", "rawvideo", "-pix_fmt", "gray"];
    let sound = read(path, &["-af", "pan=mono|c0=c0", "-f", "f32le"])?;
    let sound = sound.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    Some((read(path, &gray)?, sound))
}

fn settings(container: Container) -> RecordSettings {
    RecordSettings { maker: Some(Maker::Software), megabits: 2.0, container, ..Default::default() }
}

/// Avec chaque encodeur de la machine, carte graphique comprise.
#[test]
fn picture_and_sound_stay_together() {
    init();
    // Le logiciel livré en a toujours au moins un.
    assert!(encoders().contains(&Encoder { codec: Codec::H264, maker: Maker::Software }), "{:?}", encoders());
    let dir = tempfile::tempdir().unwrap();
    for (e, container) in encoders().iter().flat_map(|e| [(e, Container::Mp4), (e, Container::Mkv)]) {
        let what = format!("{e:?} {container:?}");
        let path = dir.path().join("essai").with_extension(container.extension());
        let settings = RecordSettings { codec: e.codec, maker: Some(e.maker), ..settings(container) };
        let mut r = Recorder::create(&path, &settings, SIZE, (50, 1)).expect(&what);
        let mut late = Vec::new();
        for n in 0..150 {
            let (picture, sound) = shot(n == 100);
            late.extend(sound);
            // Trois images manquent ; leur son arrive avec la suivante.
            if !(40..43).contains(&n) {
                r.push(&picture, n, &late).unwrap();
                late.clear();
            }
        }
        assert_eq!((r.lost(), r.seconds()), (3, 3.0));
        r.finish().unwrap();
        let Some((light, sound)) = contents(&path) else { return eprintln!("ffmpeg absent : test ignoré") };
        assert_eq!(light.len(), 150, "{what}");
        let flash = light.iter().position(|l| *l > 128).unwrap();
        let beep = sound.iter().position(|s| s.abs() > 0.1).unwrap();
        assert_eq!(flash, 100, "{what}");
        // Le son encodé s'étale un peu : une demi-image de tolérance.
        assert!(beep.abs_diff(100 * BLOCK) < BLOCK / 2, "{what} : bip à {beep}");
        assert!(sound.len().abs_diff(150 * BLOCK) <= 2048, "{what} : {}", sound.len());
    }
}

/// Une copie du fichier en cours, c'est ce qui reste quand la machine s'éteint.
#[test]
fn an_interrupted_file_can_still_be_read() {
    init();
    let dir = tempfile::tempdir().unwrap();
    for container in [Container::Mp4, Container::Mkv] {
        let path = dir.path().join("direct").with_extension(container.extension());
        let mut r = Recorder::create(&path, &settings(container), SIZE, (50, 1)).unwrap();
        for n in 0..500 {
            let (mut picture, sound) = shot(false);
            // Du bruit, puis une image fixe, si légère qu'elle traînerait en mémoire.
            let mut seed = n as u32 + 1;
            picture.iter_mut().filter(|_| n < 100).for_each(|p| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *p = 16 + (seed >> 25) as u8;
            });
            r.push(&picture, n, &sound).unwrap();
        }
        let cut = dir.path().join("coupé").with_extension(container.extension());
        std::fs::copy(&path, &cut).unwrap();
        let Some((light, sound)) = contents(&cut) else { return eprintln!("ffmpeg absent : test ignoré") };
        // Dix secondes enregistrées : au plus deux de perdues.
        assert!(light.len() >= 400, "{container:?} : {} images", light.len());
        assert!(sound.len() >= 400 * BLOCK, "{container:?} : {}", sound.len());
        r.finish().unwrap();
        assert_eq!(contents(&path).unwrap().0.len(), 500, "{container:?}");
    }
}

#[test]
fn a_wrong_place_is_explained() {
    init();
    let path = Path::new("/nulle/part/essai.mp4");
    let e = Recorder::create(path, &RecordSettings::default(), SIZE, (50, 1)).err().unwrap();
    assert!(e.contains("nulle"), "{e}");
}
