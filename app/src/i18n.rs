//! Deux langues suffisent pour l'instant : français, sinon anglais.
use std::sync::OnceLock;

pub fn french() -> bool {
    static FR: OnceLock<bool> = OnceLock::new();
    *FR.get_or_init(|| sys_locale::get_locale().is_some_and(|l| l.to_lowercase().starts_with("fr")))
}

pub fn t(fr: &'static str, en: &'static str) -> &'static str {
    if french() { fr } else { en }
}
