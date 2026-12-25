//! Mise à jour depuis les releases GitHub.
//!
//! Rien ne s'installe tout seul : l'application prévient, l'utilisateur
//! décide. L'archive est vérifiée (SHA-256) puis dépliée à côté avant de
//! toucher au moindre fichier, et l'ancienne version revient en cas d'échec.

mod install;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

pub use install::{cleanup, install};

pub type Result<T> = std::result::Result<T, String>;

const REPO: &str = "rokals/real-live";
const MAX_ARCHIVE: u64 = 600 * 1024 * 1024;

/// Nom de l'archive publiée pour ce système, s'il y en a une.
pub const fn asset_name() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("real-live-windows-x64.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("real-live-linux-x64.tar.gz")
    } else {
        None
    }
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    url: String,
    sums_url: String,
    size: u64,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

fn agent() -> ureq::Agent {
    // Certificats du système : indispensable derrière un proxy d'entreprise ou de salle.
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .user_agent(concat!("real-live/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Renvoie la dernière release si elle est plus récente que `current`.
pub fn check(current: &str) -> Result<Option<Release>> {
    let Some(asset) = asset_name() else { return Ok(None) };
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut response = match agent().get(&url).call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let text = response.body_mut().read_to_string().map_err(|e| e.to_string())?;
    pick(&text, current, asset)
}

fn pick(json: &str, current: &str, asset: &str) -> Result<Option<Release>> {
    let r: ApiRelease = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let version = r.tag_name.trim_start_matches('v').to_string();
    let parse = |v: &str| semver::Version::parse(v).map_err(|e| format!("version {v} : {e}"));
    if parse(&version)? <= parse(current)? {
        return Ok(None);
    }
    let find = |name: &str| r.assets.iter().find(|a| a.name == name);
    // Archive pas encore publiée pour ce système : on n'annonce rien.
    let (Some(archive), Some(sums)) = (find(asset), find("SHA256SUMS")) else { return Ok(None) };
    Ok(Some(Release {
        url: archive.browser_download_url.clone(),
        size: archive.size,
        sums_url: sums.browser_download_url.clone(),
        notes: r.body.unwrap_or_default(),
        page: r.html_url,
        version,
    }))
}

/// Télécharge l'archive et vérifie son empreinte. `progress` reçoit 0..1.
pub fn download(release: &Release, progress: impl Fn(f32)) -> Result<Vec<u8>> {
    let agent = agent();
    let sums = agent
        .get(&release.sums_url)
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| e.to_string())?;
    let name = asset_name().ok_or("système non pris en charge")?;
    let expected = expected_sum(&sums, name).ok_or("empreinte absente de SHA256SUMS")?;
    if release.size > MAX_ARCHIVE {
        return Err("archive anormalement grosse".into());
    }

    let mut response = agent.get(&release.url).call().map_err(|e| e.to_string())?;
    let mut reader = response.body_mut().with_config().limit(MAX_ARCHIVE).reader();
    let mut data = Vec::with_capacity(release.size as usize);
    let mut chunk = vec![0; 256 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        progress(data.len() as f32 / release.size.max(1) as f32);
    }
    verify(&data, &expected)?;
    Ok(data)
}

fn expected_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (sum, file) = l.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then(|| sum.to_lowercase())
    })
}

fn verify(data: &[u8], expected: &str) -> Result<()> {
    let sum: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
    if sum == expected { Ok(()) } else { Err("empreinte SHA-256 incorrecte".into()) }
}

/// Dossier contenant l'exécutable en cours.
pub fn install_dir() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.parent().map(Path::to_path_buf).ok_or_else(|| "dossier d'installation introuvable".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"tag_name":"v0.10.0","html_url":"p","body":"n","assets":[
        {"name":"a.zip","browser_download_url":"u","size":3},
        {"name":"SHA256SUMS","browser_download_url":"s","size":1}]}"#;

    #[test]
    fn picks_only_newer_with_asset() {
        // 0.10.0 > 0.9.0 : comparaison de versions, pas de texte.
        assert_eq!(pick(JSON, "0.9.0", "a.zip").unwrap().unwrap().version, "0.10.0");
        assert!(pick(JSON, "0.10.0", "a.zip").unwrap().is_none());
        assert!(pick(JSON, "0.9.0", "b.zip").unwrap().is_none());
    }

    #[test]
    fn checksum() {
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(expected_sum(&format!("00  x\n{sum}  a.zip\n"), "a.zip").unwrap(), sum);
        assert!(verify(b"abc", sum).is_ok());
        assert!(verify(b"abd", sum).is_err());
    }
}
