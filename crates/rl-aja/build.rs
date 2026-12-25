//! Le SDK AJA (licence MIT) n'est pas dans le dépôt : `AJANTV2_DIR` désigne une
//! copie compilée. Sans elle, le logiciel se construit simplement sans AJA.
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(aja)");
    println!("cargo:rerun-if-env-changed=AJANTV2_DIR");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    let Some(sdk) = std::env::var_os("AJANTV2_DIR").map(PathBuf::from) else { return };
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let includes = sdk.join("ajantv2/includes");
    let mut build = cc::Build::new();
    build.cpp(true).std("c++17").warnings(false).file("src/shim.cpp");
    build.include(&sdk).include(&includes).include(includes.join("..").join("src"));
    for define in ["AJASTUB_DISABLED", "NTV2_USE_CPLUSPLUS11"] {
        build.define(define, None);
    }
    if windows {
        build.include(includes.join("..").join("src/win"));
        for define in [
            "AJA_WINDOWS",
            "MSWindows",
            "AJA_NO_AUTOIMPORT",
            "NOMINMAX",
            "_WINDOWS",
            "WIN32",
            "_WINSOCK_DEPRECATED_NO_WARNINGS",
        ] {
            build.define(define, None);
        }
    } else {
        build.include(includes.join("..").join("src/lin"));
        build.define("AJALinux", None).define("AJA_LINUX", None);
    }
    build.compile("rl_aja_shim");

    let mut found = Vec::new();
    libraries(&sdk.join("build"), &mut found);
    assert!(!found.is_empty(), "aucune bibliothèque AJA dans {}", sdk.display());
    for (folder, name) in found {
        println!("cargo:rustc-link-search=native={}", folder.display());
        println!("cargo:rustc-link-lib=static={name}");
    }
    let system: &[&str] = if windows {
        &[
            "advapi32", "bcrypt", "iphlpapi", "netapi32", "ole32", "oleaut32", "rpcrt4", "setupapi",
            "shell32", "shlwapi", "user32", "wbemuuid", "winmm", "ws2_32",
        ]
    } else {
        &["udev", "stdc++", "dl", "pthread"]
    };
    for l in system {
        println!("cargo:rustc-link-lib={l}");
    }
    println!("cargo:rustc-cfg=aja");
}

/// Bibliothèques statiques utiles : celle d'AJA, et le chiffrement dont elle dépend.
fn libraries(folder: &Path, found: &mut Vec<(PathBuf, String)>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            libraries(&path, found);
            continue;
        }
        let (Some(stem), Some(ext)) = (path.file_stem().and_then(|s| s.to_str()), path.extension()) else {
            continue;
        };
        if ext != "a" && ext != "lib" {
            continue;
        }
        let name = stem.strip_prefix("lib").filter(|_| ext == "a").unwrap_or(stem);
        let wanted = name.starts_with("ajantv2")
            || ["mbedtls", "mbedx509", "mbedcrypto", "everest", "p256m"].contains(&name);
        if wanted && !found.iter().any(|(_, n)| n == name) {
            found.push((folder.to_path_buf(), name.to_string()));
        }
    }
    // L'ordre compte pour l'éditeur de liens : qui dépend, puis de quoi.
    let rank = |n: &str| {
        ["ajantv2", "mbedtls", "mbedx509", "mbedcrypto", "everest", "p256m"]
            .iter()
            .position(|p| n.starts_with(p))
    };
    found.sort_by_key(|(_, n)| rank(n));
}
