//! Chaque image de test porte son numéro dans sa luminosité : on peut donc
//! vérifier exactement laquelle sort, et dans quel ordre.
use rl_core::MemoryBudget;
use rl_media::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const DT: f64 = 1.0 / 25.0;

fn make(dir: &Path, name: &str, args: &str) -> Option<PathBuf> {
    let out = dir.join(name);
    let status =
        Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args.split_whitespace()).arg(&out).status();
    match status {
        Ok(s) => {
            assert!(s.success(), "ffmpeg {args}");
            Some(out)
        }
        Err(_) => {
            eprintln!("ffmpeg absent : test ignoré");
            None
        }
    }
}

/// 50 images à 25 i/s, prédiction inter-images comprise.
fn numbered(dir: &Path) -> Option<PathBuf> {
    let src = "-f lavfi -i color=black:s=64x64:r=25:d=2,format=yuv420p,geq=lum=16+4*N:cb=128:cr=128";
    make(dir, "n.mp4", &format!("{src} -c:v mpeg4 -q:v 1 -g 12 -bf 2"))
}

fn number(f: &VideoFrame) -> i32 {
    let img = f.image();
    let p = img.planes[0].unwrap();
    let mid = p.data[(p.stride * 32 + 32) as usize] as f32;
    ((mid - 16.0) / 4.0).round() as i32
}

/// Avance comme le moteur, en laissant au décodeur le temps de suivre.
fn step(p: &mut Player) -> Option<i32> {
    std::thread::sleep(Duration::from_millis(3));
    p.advance(DT).as_ref().map(number)
}

fn first(p: &mut Player) -> i32 {
    let t = Instant::now();
    loop {
        if let Some(f) = p.advance(DT) {
            return number(&f);
        }
        assert!(t.elapsed() < Duration::from_secs(5), "aucune image : {:?}", p.status());
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn open(path: PathBuf) -> (Player, MemoryBudget) {
    init();
    let b = MemoryBudget::new(64 << 20);
    (Player::open(path, b.clone(), false), b)
}

#[test]
fn every_frame_once_then_seamless_loop() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = numbered(dir.path()) else { return };
    let (mut p, _) = open(path);
    p.set_looping(true);
    p.set_playing(true);
    let mut seen = vec![first(&mut p)];
    for _ in 0..130 {
        seen.extend(step(&mut p));
    }
    assert_eq!(p.status().late, 0);
    let expected: Vec<i32> = (0..131).map(|n| n % 50).collect();
    assert_eq!(seen, expected);
}

#[test]
fn stops_at_the_end_and_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = numbered(dir.path()) else { return };
    let (mut p, _) = open(path);
    p.set_playing(true);
    let mut last = first(&mut p);
    for _ in 0..60 {
        last = step(&mut p).unwrap_or(last);
    }
    assert_eq!(last, 49);
    let s = p.status();
    assert!(s.ended && !s.playing);
    assert!((s.info.unwrap().duration - 2.0).abs() < 0.05);
    p.set_playing(true);
    assert_eq!(first(&mut p), 0);
}

#[test]
fn seek_is_frame_accurate_while_paused() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = numbered(dir.path()) else { return };
    let (mut p, _) = open(path);
    assert_eq!(first(&mut p), 0);
    // À l'arrêt, plus rien ne bouge.
    assert_eq!((0..10).filter_map(|_| step(&mut p)).count(), 0);
    for n in [30, 7, 48, 13] {
        p.seek(n as f64 * DT);
        assert_eq!(first(&mut p), n);
    }
    // Au-delà de la fin : dernière image.
    p.seek(1000.0);
    assert_eq!(first(&mut p), 49);
    // Rafale de recherches : la dernière gagne.
    for n in 0..20 {
        p.seek(n as f64 * DT);
    }
    let mut last = first(&mut p);
    for _ in 0..50 {
        last = step(&mut p).unwrap_or(last);
    }
    assert_eq!(last, 19);
}

#[test]
fn memory_stays_bounded_and_is_released() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = numbered(dir.path()) else { return };
    init();
    // Budget nul : seul le minimum garanti passe, et la lecture marche quand même.
    let b = MemoryBudget::new(0);
    let mut p = Player::open(path, b.clone(), false);
    p.set_playing(true);
    let mut seen = vec![first(&mut p)];
    let mut frame = 0;
    while seen.len() < 50 {
        seen.extend(step(&mut p));
        frame += 1;
        assert!(frame < 500);
    }
    assert_eq!(seen, (0..50).collect::<Vec<_>>());
    // Deux images, lignes alignées à 96 octets par FFmpeg.
    assert!(b.peak() <= 2 * 96 * 64 * 3, "{}", b.peak());
    drop(p);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(b.used(), 0);
}

#[test]
fn broken_file_reports_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.mp4");
    std::fs::write(&path, "pas une vidéo").unwrap();
    let (p, _) = open(path);
    std::thread::sleep(Duration::from_millis(300));
    assert!(matches!(p.status().phase, Phase::Failed(_)), "{:?}", p.status());
}

#[test]
fn unusual_formats() {
    let dir = tempfile::tempdir().unwrap();
    // 10 bits rouge pur : la conversion ne doit pas virer les couleurs.
    let red = "-f lavfi -i color=red:s=1280x720:r=25:d=0.2,scale=out_color_matrix=bt709:out_range=tv";
    let Some(path) = make(
        dir.path(),
        "p.mkv",
        &format!("{red},format=yuv422p10 -c:v ffv1 -colorspace bt709 -color_range tv"),
    ) else {
        return;
    };
    let (mut p, _) = open(path);
    let f = frame(&mut p);
    let img = f.image();
    assert_eq!(img.layout, rl_gpu::PixelLayout::Planar { sx: 1, sy: 0 });
    let got = img.planes.map(|p| p.unwrap().data[0] as i32);
    for (g, e) in got.into_iter().zip([63, 102, 240]) {
        assert!((g - e).abs() <= 1, "{got:?}");
    }

    // Alpha : conservé, et couleur juste après passage en RVBA.
    let args = "-f lavfi -i color=red@0.5:s=1280x720:r=25:d=0.2,format=rgba -c:v qtrle";
    let (mut p, _) = open(make(dir.path(), "a.mov", args).unwrap());
    let f = frame(&mut p);
    let px = &f.image().planes[0].unwrap().data[..4];
    assert!(px[0] > 250 && px[1] < 5 && px[2] < 5 && (120..=135).contains(&px[3]), "{px:?}");
    assert_eq!(f.image().layout, rl_gpu::PixelLayout::Rgba);
}

fn frame(p: &mut Player) -> VideoFrame {
    for _ in 0..2000 {
        if let Some(f) = p.advance(DT) {
            return f;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("aucune image : {:?}", p.status());
}

#[test]
fn phone_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let Some(plain) =
        make(dir.path(), "h.mp4", "-f lavfi -i color=red:s=640x360:r=25:d=0.2 -c:v mpeg4 -pix_fmt yuv420p")
    else {
        return;
    };
    let rotated =
        make(dir.path(), "v.mp4", &format!("-display_rotation -90 -i {} -c copy", plain.display())).unwrap();
    let (mut p, _) = open(rotated);
    frame(&mut p);
    let info = p.info().unwrap();
    assert_eq!(info.quarter_turns, 1);
    assert!((info.aspect - 360.0 / 640.0).abs() < 0.01);
}

/// Avec ou sans carte graphique capable, le résultat doit être le même.
#[test]
fn hardware_request_never_breaks_playback() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = numbered(dir.path()) else { return };
    init();
    let mut p = Player::open(path, MemoryBudget::new(64 << 20), true);
    p.set_playing(true);
    let mut seen = vec![first(&mut p)];
    for _ in 0..60 {
        seen.extend(step(&mut p));
    }
    assert_eq!(seen, (0..50).collect::<Vec<_>>());
}

fn kind(p: &mut Player) -> MediaKind {
    let t = Instant::now();
    loop {
        p.advance(DT);
        if let Some(i) = p.info() {
            return i.kind;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", p.status());
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn stills_are_images_whatever_the_container() {
    let dir = tempfile::tempdir().unwrap();
    for (name, args) in [
        ("a.png", "-f lavfi -i color=red:s=640x360 -frames:v 1"),
        ("a.jpg", "-f lavfi -i color=red:s=640x360 -frames:v 1"),
        ("a.gif", "-f lavfi -i color=red:s=640x360 -frames:v 1"),
        ("a.mp4", "-f lavfi -i color=red:s=640x360 -frames:v 1 -c:v mpeg4"),
    ] {
        let Some(path) = make(dir.path(), name, args) else { return };
        let (mut p, _) = open(path);
        p.set_looping(true);
        p.set_playing(true);
        frame(&mut p);
        for _ in 0..40 {
            step(&mut p);
        }
        let s = p.status();
        assert_eq!(p.info().unwrap().kind, MediaKind::Image, "{name}");
        assert!(!s.playing && !s.ended && s.late == 0, "{name} : {s:?}");
    }
}

#[test]
fn animated_gif_is_a_video() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = make(dir.path(), "a.gif", "-f lavfi -i testsrc=s=64x64:r=10:d=1") else { return };
    let (mut p, _) = open(path);
    frame(&mut p);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(kind(&mut p), MediaKind::Video);
}

#[test]
fn songs_are_audio_even_with_a_cover() {
    let dir = tempfile::tempdir().unwrap();
    let tone = "-f lavfi -i sine=d=3";
    let Some(wav) = make(dir.path(), "a.wav", tone) else { return };
    let cover = make(dir.path(), "c.png", "-f lavfi -i color=red:s=64x64 -frames:v 1").unwrap();
    let args = format!(
        "{tone} -i {} -map 0 -map 1 -c:a flac -c:v copy -disposition:v attached_pic",
        cover.display()
    );
    let flac = make(dir.path(), "a.flac", &args).unwrap();
    for path in [wav, flac] {
        let (mut p, _) = open(path);
        assert_eq!(kind(&mut p), MediaKind::Audio);
        assert!((p.info().unwrap().duration - 3.0).abs() < 0.1);
    }
}

#[test]
fn huge_photo_is_reduced_but_keeps_its_shape() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = make(dir.path(), "a.jpg", "-f lavfi -i color=red:s=9000x3000 -frames:v 1") else {
        return;
    };
    let (mut p, _) = open(path);
    let f = frame(&mut p);
    assert_eq!(f.size(), (4096, 1364));
    let info = p.info().unwrap();
    assert_eq!((info.width, info.height), (9000, 3000));
    assert!((info.aspect - 3.0).abs() < 0.01);
    assert!(f.image().full_range);
}

#[test]
fn photo_taken_sideways_is_straightened() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = make(dir.path(), "a.jpg", "-f lavfi -i color=red:s=640x360 -frames:v 1") else { return };
    // Bloc EXIF minimal : une seule étiquette, Orientation = 6.
    let mut exif =
        b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0".to_vec();
    exif.extend([0; 4]);
    let mut jpeg = std::fs::read(&path).unwrap();
    jpeg.splice(2..2, exif);
    std::fs::write(&path, jpeg).unwrap();
    let (mut p, _) = open(path);
    frame(&mut p);
    p.advance(DT);
    let info = p.info().unwrap();
    assert_eq!(info.quarter_turns, 1);
    assert!((info.aspect - 360.0 / 640.0).abs() < 0.01);
}

/// Un fichier entrelacé à 25 images par seconde doit donner 50 images fluides.
#[test]
fn interlaced_file_plays_at_field_rate() {
    let dir = tempfile::tempdir().unwrap();
    let args = "-f lavfi -i testsrc2=s=320x180:r=25:d=2,format=yuv420p,setfield=tff -c:v mpeg2video -flags +ildct+ilme -g 12 -q:v 3";
    let Some(path) = make(dir.path(), "i.mpg", args) else { return };
    let (mut p, _) = open(path);
    p.set_playing(true);
    let mut shown = 0;
    for _ in 0..600 {
        shown += p.advance(1.0 / 50.0).is_some() as u32;
        if p.status().ended {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    assert!((96..=100).contains(&shown), "{shown} images");
    p.seek(1.0);
    assert!(p.info().is_some());
    frame(&mut p);
    assert!((p.status().position - 1.0).abs() < 0.05, "{:?}", p.status());
}

/// Un morceau du fichier se joue comme un fichier entier : première image,
/// boucle sans trou, arrêt sur la dernière.
#[test]
fn a_part_plays_like_a_whole_file() {
    let dir = tempfile::tempdir().unwrap();
    let Some(f) = numbered(dir.path()) else { return };
    let (mut p, _) = open(f);
    p.set_range(Range::new(0.4, 0.8));
    p.set_looping(true);
    assert_eq!(first(&mut p), 10);
    p.set_playing(true);
    let seen: Vec<_> = (0..30).filter_map(|_| step(&mut p)).collect();
    let wanted: Vec<_> = (0..30).map(|n| 10 + (n + 1) % 10).collect();
    assert_eq!(seen, wanted);
    p.set_looping(false);
    // Encore un tour déjà décodé au plus, puis l'arrêt.
    let last = (0..40).filter_map(|_| step(&mut p)).last();
    assert_eq!(last, Some(19));
    let s = p.status();
    assert!(s.ended && !s.playing && s.range.start == 0.4);
    // Relancer repart du point de départ ; on ne sort pas du morceau.
    p.set_playing(true);
    assert_eq!(first(&mut p), 10);
    p.set_playing(false);
    p.seek(0.0);
    assert_eq!(first(&mut p), 10);
    p.seek(5.0);
    assert_eq!(first(&mut p), 19);
    // Tout le fichier à nouveau.
    p.set_range(Range::default());
    assert_eq!(first(&mut p), 19);
    p.seek(0.0);
    assert_eq!(first(&mut p), 0);
}

#[test]
fn details_and_reduced_quality() {
    let dir = tempfile::tempdir().unwrap();
    let args =
        "-f lavfi -i testsrc2=s=1280x720:r=25:d=1 -f lavfi -i sine=d=1:r=44100 -c:v mpeg4 -c:a aac -ac 2";
    let Some(f) = make(dir.path(), "a.mp4", args) else { return };
    let (mut p, _) = open(f);
    assert_eq!(frame(&mut p).size(), (1280, 720));
    let i = p.info().unwrap().clone();
    let sound = i.sound.as_ref().unwrap();
    assert_eq!((sound.rate, sound.channels, sound.tracks, sound.codec.as_str()), (44_100, 2, 1, "aac"));
    assert_eq!((i.container.as_str(), i.pixels.as_str()), ("mov", "yuv420p"));
    assert!(i.bytes > 1000 && i.bitrate > 1000);
    p.set_reduce(2);
    assert_eq!(frame(&mut p).size(), (640, 360));
    assert_eq!(p.info().unwrap().width, 1280);
    p.set_reduce(1);
    assert_eq!(frame(&mut p).size(), (1280, 720));
}
