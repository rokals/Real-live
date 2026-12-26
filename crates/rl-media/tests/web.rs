//! Avec le vrai navigateur de la machine ; ignoré s'il n'y en a pas.
use rl_media::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

const PAGE: &str = "<body style='margin:0'><div style='position:absolute;left:0;top:0;width:200px;height:200px;\
    background:rgba(200,20,40,.5)'></div><div style='position:absolute;left:200px;top:0;width:200px;height:200px;\
    background:#0f0'></div><script>setTimeout(()=>document.body.children[1].style.left='400px',700);alert('bloquant ?')</script>";

/// Chrome refuse son bac à sable à root, cas des conteneurs.
#[cfg(target_os = "linux")]
fn prepare(dir: &std::path::Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if std::fs::metadata("/proc/self").unwrap().uid() != 0 {
        return;
    }
    let Some(real) = std::env::var_os("REAL_LIVE_TEST_CHROME").map(Into::into).or_else(browser) else {
        return;
    };
    let script = dir.join("navigateur");
    std::fs::write(&script, format!("#!/bin/sh\nexec '{}' --no-sandbox \"$@\"\n", real.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: seul test de ce programme, aucun autre fil n'est encore lancé.
    unsafe { std::env::set_var("REAL_LIVE_BROWSER", script) };
}

#[cfg(not(target_os = "linux"))]
fn prepare(_: &std::path::Path) {}

#[test]
fn page_is_transparent_recovers_and_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    prepare(dir.path());
    if browser().is_none() {
        return eprintln!("aucun navigateur : test ignoré");
    }
    init();
    // Le serveur n'est pas encore lancé : la source doit patienter.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mode = CaptureMode { width: 640, height: 360, fps: 60.0, format: "page".into(), compressed: false };
    let id = format!("http://127.0.0.1:{port}/?jeton=secret");
    let mut live = Live::open(CaptureSpec {
        mode: Some(mode),
        ..CaptureDevice { driver: Driver::Web, id, name: "page".into() }.into()
    });
    let wait = |live: &mut Live, what: &str, ok: &dyn Fn(&mut Live) -> bool| {
        let t = Instant::now();
        while !ok(live) {
            assert!(t.elapsed() < Duration::from_secs(40), "{what} : {:?}", live.status());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&mut live, "refus", &|l| matches!(l.status().signal, Signal::Lost(_)));
    let server = TcpListener::bind(("127.0.0.1", port)).unwrap();
    std::thread::spawn(move || {
        for mut s in server.incoming().flatten() {
            // Un fil chacun : le navigateur ouvre aussi des connexions d'avance, muettes.
            std::thread::spawn(move || {
                let _ = s.read(&mut [0; 4096]);
                let head =
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length:";
                let _ = write!(s, "{head} {}\r\n\r\n{PAGE}", PAGE.len());
            });
        }
    });
    wait(&mut live, "page", &|l| {
        let Some(f) = l.advance() else { return false };
        assert_eq!(f.size(), (640, 360));
        let img = f.image();
        let p = img.planes[0].unwrap();
        let at = |x: usize, y: usize| -> [u8; 4] {
            p.data[y * p.stride as usize + x * 4..][..4].try_into().unwrap()
        };
        let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2);
        near(at(100, 100), [200, 20, 40, 128]) && near(at(300, 100), [0, 255, 0, 255]) && at(500, 300)[3] == 0
    });
    // Elle bouge : rien ne doit rester de l'image précédente.
    wait(&mut live, "mouvement", &|l| {
        let Some(f) = l.advance() else { return false };
        let img = f.image();
        let p = img.planes[0].unwrap();
        let at = |x: usize| &p.data[100 * p.stride as usize + x * 4..][..4];
        at(300)[3] == 0 && at(500) == [0, 255, 0, 255] && at(100)[0].abs_diff(200) <= 2
    });
    // Page immobile : elle n'envoie plus rien, et ce n'est pas une panne.
    std::thread::sleep(Duration::from_secs(2));
    live.advance();
    assert_eq!(live.status().signal, Signal::Live);
    drop(live);
    let ours = format!("real-live-web-{}-", std::process::id());
    let left = || {
        let entries = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
        entries.filter(|e| e.file_name().to_string_lossy().starts_with(&ours)).count()
    };
    let t = Instant::now();
    while left() > 0 {
        assert!(t.elapsed() < Duration::from_secs(10), "profil oublié");
        std::thread::sleep(Duration::from_millis(50));
    }
}
