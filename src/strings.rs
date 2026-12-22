use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lang {
    En,
    Fr,
}

pub const APP_NAME: &str = "Web Print Agent";

static FRENCH: AtomicBool = AtomicBool::new(false);

/// "auto" or an unknown tag selects the language of Windows.
pub fn init(language: &str) {
    FRENCH.store(from_tag(language).unwrap_or_else(system) == Lang::Fr, Ordering::Relaxed);
}

fn from_tag(tag: &str) -> Option<Lang> {
    match tag.split('-').next()?.to_ascii_lowercase().as_str() {
        "en" => Some(Lang::En),
        "fr" => Some(Lang::Fr),
        _ => None,
    }
}

fn system() -> Lang {
    const LANG_FRENCH: u16 = 0x0c;
    // The low 10 bits are the primary language.
    if unsafe { GetUserDefaultUILanguage() } & 0x3ff == LANG_FRENCH { Lang::Fr } else { Lang::En }
}

fn current() -> Lang {
    if FRENCH.load(Ordering::Relaxed) { Lang::Fr } else { Lang::En }
}

fn pick(en: &'static str, fr: &'static str) -> &'static str {
    match current() {
        Lang::En => en,
        Lang::Fr => fr,
    }
}

pub fn pairing_title() -> String {
    format!("{APP_NAME} - {}", pick("Authorization", "autorisation"))
}

pub fn pairing_message(origin: &str) -> String {
    pairing_message_in(current(), origin)
}

fn pairing_message_in(lang: Lang, origin: &str) -> String {
    match lang {
        Lang::En => format!("\"{origin}\"\nis requesting access to your local printers."),
        Lang::Fr => format!("\"{origin}\"\nveut accéder à vos imprimantes locales."),
    }
}

pub fn pairing_allow() -> &'static str {
    pick("Allow", "Autoriser")
}

pub fn pairing_refuse() -> &'static str {
    pick("Refuse", "Refuser")
}

pub fn tray_status() -> &'static str {
    pick("Status...", "État...")
}

pub fn tray_status_running(port: u16) -> String {
    format!("{APP_NAME} {} wss://127.0.0.1:{port}", pick("is listening on", "écoute sur"))
}

pub fn tray_status_stopped() -> String {
    format!("{APP_NAME} {}", pick("is not running.", "ne tourne pas."))
}

pub fn tray_open_logs() -> &'static str {
    pick("Open logs", "Ouvrir les logs")
}

pub fn tray_quit() -> &'static str {
    pick("Quit", "Quitter")
}

pub fn tray_about() -> &'static str {
    pick("About...", "À propos...")
}

pub fn about_title() -> String {
    format!("{} {APP_NAME}", pick("About", "À propos de"))
}

pub fn about_version(version: &str) -> String {
    format!("Version {version}")
}

pub fn bootstrap_failed_to_start(error: &str) -> String {
    match current() {
        Lang::En => format!("{APP_NAME} failed to start:\n{error}"),
        Lang::Fr => format!("Échec du démarrage de {APP_NAME} :\n{error}"),
    }
}

pub fn tray_authorized_origins() -> &'static str {
    pick("Authorized origins...", "Origines autorisées...")
}

pub fn origins_title() -> String {
    format!("{APP_NAME} - {}", pick("Authorized origins", "Origines autorisées"))
}

pub fn origins_empty() -> &'static str {
    pick(
        "No authorized origin yet. They are added when you accept a pairing prompt.",
        "Aucune origine autorisée pour le moment. Elles sont ajoutées quand vous acceptez une demande d'autorisation.",
    )
}

pub fn origins_remove_selected() -> &'static str {
    pick("Remove selected", "Supprimer la sélection")
}

pub fn origins_remove_all() -> &'static str {
    pick("Remove all", "Tout supprimer")
}

pub fn origins_refresh() -> &'static str {
    pick("Refresh", "Actualiser")
}

pub fn origins_close() -> &'static str {
    pick("Close", "Fermer")
}

pub fn origins_confirm_remove(count: usize) -> String {
    match current() {
        Lang::En => format!("Remove {count} origin(s)?\nThey will need to pair again on next connection."),
        Lang::Fr => format!("Supprimer {count} origine(s) ?\nElles devront repasser par la procédure d'autorisation à la prochaine connexion."),
    }
}

pub fn origins_confirm_remove_all() -> &'static str {
    pick(
        "Remove ALL authorized origins?\nThey will need to pair again on next connection.",
        "Supprimer TOUTES les origines autorisées ?\nElles devront repasser par la procédure d'autorisation à la prochaine connexion.",
    )
}

pub fn tray_check_for_updates() -> &'static str {
    pick("Check for updates...", "Rechercher les mises à jour...")
}

pub fn update_ready(version: &str) -> String {
    match current() {
        Lang::En => format!("Update {version} is ready. Click to restart now."),
        Lang::Fr => format!("La mise à jour {version} est prête. Cliquez pour redémarrer."),
    }
}

pub fn update_up_to_date() -> &'static str {
    pick("PrintAgent is up to date.", "PrintAgent est à jour.")
}

pub fn update_busy_deferred() -> &'static str {
    pick("A print job is running. The update will be applied later.", "Une impression est en cours. La mise à jour sera appliquée plus tard.")
}

pub fn update_failed() -> &'static str {
    pick("Could not check for updates.", "Impossible de rechercher les mises à jour.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_tags() {
        for (tag, lang) in [
            ("fr", Some(Lang::Fr)),
            ("fr-FR", Some(Lang::Fr)),
            ("FR-ch", Some(Lang::Fr)),
            ("en", Some(Lang::En)),
            ("en-US", Some(Lang::En)),
            ("auto", None),
            ("", None),
            ("xx", None),
        ] {
            assert_eq!(from_tag(tag), lang, "{tag}");
        }
    }

    #[test]
    fn pairing_message_contains_the_origin_in_both_languages() {
        let origin = "https://app.example.com";
        let (en, fr) = (pairing_message_in(Lang::En, origin), pairing_message_in(Lang::Fr, origin));
        assert!(en.contains(origin) && fr.contains(origin));
        assert_ne!(en, fr);
    }

    // Reads the source, so it covers both languages of every string.
    #[test]
    fn no_typographic_punctuation() {
        let source = include_str!("strings.rs");
        for c in ['\u{2013}', '\u{2014}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2026}'] {
            assert!(!source.contains(c), "U+{:04X}", c as u32);
        }
    }
}
