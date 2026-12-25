fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.compile().expect("ressources Windows");
    }
    // Bibliothèques livrées dans `lib/`, à côté de l'exécutable.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/lib");
        // RPATH et non RUNPATH : il vaut aussi pour les dépendances de FFmpeg entre elles.
        println!("cargo:rustc-link-arg-bins=-Wl,--disable-new-dtags");
    }
}
