use url::Url;

use crate::config::ConfigStore;

/// The string is the normalized origin.
#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    Rejected,
    Unknown(String),
    Allowed(String),
}

pub fn classify(origin: Option<&str>, store: &ConfigStore, allow_insecure: bool) -> Access {
    let Some(url) = origin.and_then(|o| Url::parse(o).ok()) else { return Access::Rejected };
    if url.scheme() != "https" && !(url.scheme() == "http" && allow_insecure) {
        return Access::Rejected;
    }
    // Scheme, host and port, the port only when it is not the default one.
    let origin = url.origin().ascii_serialization();
    if store.is_origin_allowed(&origin) { Access::Allowed(origin) } else { Access::Unknown(origin) }
}

/// The origin without characters that could disguise it, its host in punycode.
pub fn for_display(origin: &str) -> String {
    let stripped: String = origin.chars().filter(|&c| !is_hidden(c)).collect();
    match Url::parse(&stripped).map(|url| url.origin()) {
        Ok(origin) if origin.is_tuple() => origin.ascii_serialization(),
        _ => stripped,
    }
}

/// Control and format characters, line separators, and everything outside the basic plane.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{10000}'..)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ConfigStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path().join("config.json"));
        (dir, store)
    }

    #[test]
    fn invalid_origins_are_rejected() {
        let (_dir, store) = store();
        assert_eq!(classify(None, &store, true), Access::Rejected);
        for origin in ["", "  ", "null", "not-a-url", "ftp://example.com", "file:///C:/a.html", "wss://example.com", "https://", "https://a.test:99999"] {
            assert_eq!(classify(Some(origin), &store, true), Access::Rejected, "{origin}");
        }
    }

    #[test]
    fn http_needs_allow_insecure() {
        let (_dir, store) = store();
        store.update(|c| c.allowed_origins.push("http://allowed.test".into())).unwrap();
        assert_eq!(classify(Some("http://app.example.com"), &store, false), Access::Rejected);
        assert_eq!(classify(Some("http://allowed.test"), &store, false), Access::Rejected);
        assert_eq!(classify(Some("http://app.example.com"), &store, true), Access::Unknown("http://app.example.com".into()));
        assert_eq!(classify(Some("http://allowed.test"), &store, true), Access::Allowed("http://allowed.test".into()));
    }

    #[test]
    fn only_the_exact_scheme_host_and_port_are_allowed() {
        let (_dir, store) = store();
        store.update(|c| c.allowed_origins.push("https://app.example.com".into())).unwrap();
        for origin in ["https://app.example.com", "https://APP.example.com:443"] {
            assert_eq!(classify(Some(origin), &store, true), Access::Allowed("https://app.example.com".into()), "{origin}");
        }
        for origin in [
            "http://app.example.com",
            "https://app.example.com:8443",
            "https://example.com",
            "https://sub.app.example.com",
            "https://app.example.com.evil.test",
            "https://app.example.com.",
        ] {
            assert_eq!(classify(Some(origin), &store, true), Access::Unknown(origin.into()), "{origin}");
        }
        assert_eq!(classify(Some("https://app.example.com@evil.test"), &store, true), Access::Unknown("https://evil.test".into()));
    }

    #[test]
    fn normalized_origin_drops_the_default_port_only_and_uses_punycode() {
        let (_dir, store) = store();
        for (origin, normalized) in [
            ("http://a.test:80", "http://a.test"),
            ("http://a.test:443", "http://a.test:443"),
            ("https://a.test:80", "https://a.test:80"),
            ("https://127.0.0.1:3000", "https://127.0.0.1:3000"),
            ("https://[::1]:3000", "https://[::1]:3000"),
            ("https://b\u{fc}cher.test", "https://xn--bcher-kva.test"),
        ] {
            assert_eq!(classify(Some(origin), &store, true), Access::Unknown(normalized.into()), "{origin}");
        }
    }

    #[test]
    fn display_shows_the_host_in_punycode() {
        // Cyrillic letters that look like "paural"
        let shown = for_display("https://\u{440}\u{430}\u{443}\u{440}\u{430}l.com");
        assert!(shown.starts_with("https://xn--") && shown.is_ascii(), "{shown}");
        assert_eq!(for_display("https://example.com:8443"), "https://example.com:8443");
        assert_eq!(for_display("https://example.com"), "https://example.com");
    }

    #[test]
    fn display_strips_control_and_bidi_characters() {
        assert_eq!(for_display("https://evil.com\u{202e}gogo"), "https://evil.comgogo");
        let hidden = "\0\u{7}\n\u{7f}\u{85}\u{ad}\u{61c}\u{200b}\u{200e}\u{200f}\u{2028}\u{202a}\u{202e}\u{2066}\u{2069}\u{feff}\u{e0041}";
        assert_eq!(for_display(&format!("not a{hidden} uri")), "not a uri");
        assert_eq!(for_display(&format!("foo:b{hidden}ar")), "foo:bar");
    }
}
