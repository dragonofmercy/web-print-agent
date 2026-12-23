use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Globalization::GetUserDefaultUILanguage;

use crate::jobs::JobStatus;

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

pub fn pairing_question() -> &'static str {
    pick("Allow this site to print?", "Autoriser ce site à imprimer ?")
}

pub fn pairing_timeout(seconds: u64) -> String {
    match current() {
        Lang::En => format!("Without an answer, the request is refused after {seconds} seconds."),
        Lang::Fr => format!("Sans réponse de votre part, la demande est refusée après {seconds} secondes."),
    }
}

pub fn bootstrap_failed_to_start(error: &str) -> String {
    match current() {
        Lang::En => format!("{APP_NAME} failed to start:\n{error}"),
        Lang::Fr => format!("Échec du démarrage de {APP_NAME} :\n{error}"),
    }
}

pub fn already_running() -> &'static str {
    pick("PrintAgent is already running, but it does not answer.", "PrintAgent est déjà lancé, mais il ne répond pas.")
}

pub fn panel_failed(details: &str) -> String {
    match current() {
        Lang::En => format!("The panel cannot be displayed.\n\nDetails: {details}\n\nPrintAgent keeps running in the notification area and still prints."),
        Lang::Fr => format!("Le panneau ne peut pas s'afficher.\n\nDétails : {details}\n\nPrintAgent reste actif dans la zone de notification et continue d'imprimer."),
    }
}

pub fn save_failed() -> &'static str {
    pick("The change could not be saved. The logs have the details.", "La modification n'a pas pu être enregistrée. Les logs donnent les détails.")
}

pub fn tray_open() -> &'static str {
    pick("Open", "Ouvrir")
}

pub fn tray_check_for_updates() -> &'static str {
    pick("Check for updates", "Rechercher les mises à jour")
}

pub fn tray_open_logs() -> &'static str {
    pick("Open logs", "Ouvrir les logs")
}

pub fn tray_quit() -> &'static str {
    pick("Quit", "Quitter")
}

pub fn version(version: &str) -> String {
    format!("Version {version}")
}

pub fn print_failed_title() -> &'static str {
    pick("Printing failed", "Échec d'impression")
}

pub fn print_failed(printer: &str, error: &str) -> String {
    match current() {
        Lang::En => format!("{printer}: {error}"),
        Lang::Fr => format!("{printer} : {error}"),
    }
}

pub fn update_ready(version: &str) -> String {
    match current() {
        Lang::En => format!("Update {version} is ready. Click to restart now."),
        Lang::Fr => format!("La mise à jour {version} est prête. Cliquez pour redémarrer."),
    }
}

pub fn update_ready_to_install(version: &str) -> String {
    match current() {
        Lang::En => format!("Version {version} is ready to be installed."),
        Lang::Fr => format!("La version {version} est prête à être installée."),
    }
}

pub fn update_none_yet() -> &'static str {
    pick("No update found so far.", "Aucune mise à jour trouvée pour l'instant.")
}

pub fn update_checking() -> &'static str {
    pick("Checking for updates...", "Recherche d'une mise à jour...")
}

pub fn update_installing() -> &'static str {
    pick("Installing the update...", "Installation de la mise à jour...")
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

pub fn update_install_failed() -> &'static str {
    pick("Could not install the update.", "Impossible d'installer la mise à jour.")
}

pub fn status_title() -> &'static str {
    pick("Status", "État")
}

pub fn status_subtitle() -> &'static str {
    pick("The agent receives the prints of the authorized sites.", "L'agent reçoit les impressions des sites autorisés.")
}

pub fn status_address() -> &'static str {
    pick("Listening address", "Adresse d'écoute")
}

pub fn status_listening() -> &'static str {
    pick("Listening", "En écoute")
}

pub fn status_check() -> &'static str {
    pick("Check", "Rechercher")
}

pub fn status_install() -> &'static str {
    pick("Install", "Installer")
}

pub fn prints_title() -> &'static str {
    pick("Latest prints", "Dernières impressions")
}

pub fn prints_time() -> &'static str {
    pick("Time", "Heure")
}

pub fn prints_site() -> &'static str {
    pick("Site", "Site")
}

pub fn prints_printer() -> &'static str {
    pick("Printer", "Imprimante")
}

pub fn prints_result() -> &'static str {
    pick("Result", "Résultat")
}

pub fn job_status(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Submitted => pick("Waiting", "En attente"),
        JobStatus::Printing => pick("Printing...", "Impression en cours..."),
        JobStatus::Completed => pick("Printed", "Imprimé"),
        JobStatus::Failed => pick("Failed", "Échec"),
    }
}

/// A day and its month, in digits.
pub fn short_date(day: u16, month: u16) -> String {
    match current() {
        Lang::En => format!("{month:02}/{day:02}"),
        Lang::Fr => format!("{day:02}/{month:02}"),
    }
}

pub fn printers_title() -> &'static str {
    pick("Printers", "Imprimantes")
}

pub fn printers_subtitle() -> &'static str {
    pick("The printers installed on this computer.", "Les imprimantes installées sur ce poste.")
}

pub fn printers_loading() -> &'static str {
    pick("Looking for printers...", "Recherche des imprimantes...")
}

pub fn printers_empty() -> &'static str {
    pick("No printer installed", "Aucune imprimante installée")
}

pub fn printers_empty_hint() -> &'static str {
    pick("Add a printer in the Windows settings.", "Ajoutez une imprimante dans les paramètres de Windows.")
}

pub fn printer_default() -> &'static str {
    pick("Default", "Par défaut")
}

pub fn printer_test_page() -> &'static str {
    pick("Test page", "Page de test")
}

/// `status` is a label of `printers::status_label`, which web pages also get.
pub fn printer_status(status: &str) -> &'static str {
    match status {
        "Idle" => pick("Ready", "Prête"),
        "Available" => pick("Available", "Disponible"),
        "Printing" => pick("Printing", "En impression"),
        "Warmup" => pick("Warming up", "Préchauffage"),
        "Stopped Printing" => pick("Paused", "En pause"),
        "Offline" => pick("Offline", "Hors ligne"),
        _ => pick("Unknown", "Inconnu"),
    }
}

pub fn sites_title() -> &'static str {
    pick("Authorized sites", "Sites autorisés")
}

pub fn sites_subtitle() -> &'static str {
    pick("These sites can print on this computer without asking.", "Ces sites peuvent imprimer sur ce poste sans demander.")
}

pub fn sites_empty() -> &'static str {
    pick("No authorized site", "Aucun site autorisé")
}

pub fn sites_empty_hint() -> &'static str {
    pick("A site is added here when you accept its authorization request.", "Un site s'ajoute ici quand vous acceptez sa demande d'autorisation.")
}

pub fn sites_remove() -> &'static str {
    pick("Remove", "Retirer")
}

pub fn sites_remove_all() -> &'static str {
    pick("Remove all", "Tout retirer")
}

pub fn sites_confirm_one() -> &'static str {
    pick("Remove this site?", "Retirer ce site ?")
}

pub fn sites_confirm_one_details(site: &str) -> String {
    match current() {
        Lang::En => format!("{site} will need a new authorization to print."),
        Lang::Fr => format!("{site} devra demander une nouvelle autorisation pour imprimer."),
    }
}

pub fn sites_confirm_all() -> &'static str {
    pick("Remove all sites?", "Retirer tous les sites ?")
}

pub fn sites_confirm_all_details() -> &'static str {
    pick("Each site will need a new authorization to print.", "Chaque site devra demander une nouvelle autorisation pour imprimer.")
}

pub fn cancel() -> &'static str {
    pick("Cancel", "Annuler")
}

pub fn close() -> &'static str {
    pick("Close", "Fermer")
}

pub fn settings_title() -> &'static str {
    pick("Settings", "Réglages")
}

pub fn settings_subtitle() -> &'static str {
    pick("How PrintAgent behaves on this computer.", "Le comportement de PrintAgent sur ce poste.")
}

pub fn settings_general() -> &'static str {
    pick("General", "Général")
}

pub fn settings_autostart() -> &'static str {
    pick("Start with Windows", "Démarrer avec Windows")
}

pub fn settings_autostart_hint() -> &'static str {
    pick("Starts PrintAgent when you sign in, without a window.", "Lance PrintAgent à l'ouverture de session, sans fenêtre.")
}

pub fn settings_auto_update() -> &'static str {
    pick("Automatic updates", "Mises à jour automatiques")
}

pub fn settings_auto_update_hint() -> &'static str {
    pick(
        "Downloads new versions and installs them the next time PrintAgent starts.",
        "Télécharge les nouvelles versions et les installe au prochain démarrage de PrintAgent.",
    )
}

pub fn settings_support() -> &'static str {
    pick("Support", "Assistance")
}

pub fn settings_logs() -> &'static str {
    pick("Logs", "Logs")
}

pub fn settings_logs_hint() -> &'static str {
    pick("The agent's log, useful when something goes wrong.", "Le journal de l'agent, utile en cas de problème.")
}

pub fn about() -> &'static str {
    pick("About", "À propos")
}

pub fn about_repository() -> &'static str {
    pick("GitHub repository", "Dépôt GitHub")
}

pub fn about_releases() -> &'static str {
    pick("Latest releases", "Dernières versions")
}

pub fn copyright() -> &'static str {
    include_str!("../LICENSE").lines().find(|line| line.starts_with("Copyright")).unwrap_or_default()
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

    #[test]
    fn copyright_is_the_line_of_the_license() {
        assert!(copyright().starts_with("Copyright (c) 20"), "{}", copyright());
    }

    // The only test that changes the language of the process.
    #[test]
    fn every_string_is_translated_and_keeps_its_arguments() {
        let read = |language| {
            init(language);
            all()
        };
        let (en, fr) = (read("en"), read("fr"));
        for (en, fr) in en.iter().zip(&fr) {
            assert!(!en.trim().is_empty() && !fr.trim().is_empty());
            assert_ne!(en, fr);
            for argument in ["ARG", "60"] {
                assert_eq!(en.contains(argument), fr.contains(argument), "{en}");
            }
        }
        assert_eq!((version("1.2.3"), prints_site(), settings_logs()), ("Version 1.2.3".into(), "Site", "Logs"));
    }

    /// Every string whose text differs between the languages.
    fn all() -> Vec<String> {
        vec![
            pairing_title(),
            pairing_allow().into(),
            pairing_refuse().into(),
            pairing_question().into(),
            pairing_timeout(60),
            bootstrap_failed_to_start("ARG"),
            already_running().into(),
            panel_failed("ARG"),
            save_failed().into(),
            tray_open().into(),
            tray_check_for_updates().into(),
            tray_open_logs().into(),
            tray_quit().into(),
            print_failed_title().into(),
            print_failed("ARG", "ARG"),
            update_ready("ARG"),
            update_ready_to_install("ARG"),
            update_none_yet().into(),
            update_checking().into(),
            update_installing().into(),
            update_up_to_date().into(),
            update_busy_deferred().into(),
            update_failed().into(),
            update_install_failed().into(),
            status_title().into(),
            status_subtitle().into(),
            status_address().into(),
            status_listening().into(),
            status_check().into(),
            status_install().into(),
            prints_title().into(),
            prints_time().into(),
            prints_printer().into(),
            prints_result().into(),
            job_status(JobStatus::Submitted).into(),
            job_status(JobStatus::Printing).into(),
            job_status(JobStatus::Completed).into(),
            job_status(JobStatus::Failed).into(),
            short_date(24, 12),
            printers_title().into(),
            printers_subtitle().into(),
            printers_loading().into(),
            printers_empty().into(),
            printers_empty_hint().into(),
            printer_default().into(),
            printer_test_page().into(),
            printer_status("Idle").into(),
            printer_status("Available").into(),
            printer_status("Printing").into(),
            printer_status("Warmup").into(),
            printer_status("Stopped Printing").into(),
            printer_status("Offline").into(),
            printer_status("Unknown").into(),
            sites_title().into(),
            sites_subtitle().into(),
            sites_empty().into(),
            sites_empty_hint().into(),
            sites_remove().into(),
            sites_remove_all().into(),
            sites_confirm_one().into(),
            sites_confirm_one_details("ARG"),
            sites_confirm_all().into(),
            sites_confirm_all_details().into(),
            cancel().into(),
            close().into(),
            settings_title().into(),
            settings_subtitle().into(),
            settings_general().into(),
            settings_autostart().into(),
            settings_autostart_hint().into(),
            settings_auto_update().into(),
            settings_auto_update_hint().into(),
            settings_support().into(),
            settings_logs_hint().into(),
            about().into(),
            about_repository().into(),
            about_releases().into(),
        ]
    }
}
