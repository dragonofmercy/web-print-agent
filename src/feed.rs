//! Update feed: `latest.json` parsing, version comparison and minisign verification (pure, no I/O).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use minisign_verify::{PublicKey, Signature};
use serde_json::Value;

pub const FEED_URL: &str = "https://github.com/dragonofmercy/web-print-agent/releases/latest/download/latest.json";
pub const PUBLIC_KEY: &str = "RWSZ6yHauPosaBc0fmqYcHlw/cXpPySH1V2u2ICeeR2xQ4KStJlWKdeI";

#[derive(Debug, Clone, PartialEq)]
pub struct Latest {
    pub version: String,
    pub download: Option<Download>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub url: String,
    pub signature: String,
}

/// Reads `version` and the `windows-x86_64` platform entry of a Tauri-style `latest.json`.
pub fn parse_latest(json: &str) -> Result<Latest, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let version = root.get("version").and_then(Value::as_str).ok_or("missing version")?.to_string();
    let download = root.pointer("/platforms/windows-x86_64").map(|p| {
        let field = |name: &str| p.get(name).and_then(Value::as_str).map(str::to_string).ok_or(format!("missing {name}"));
        Ok::<_, String>(Download {
            url: field("url")?,
            signature: field("signature")?,
        })
    });
    Ok(Latest { version, download: download.transpose()? })
}

/// `x.y.z` in digits without leading zeros, so that a version has only one spelling.
fn parse_version(v: &str) -> Option<[u64; 3]> {
    let canonical = |p: &str| p.bytes().all(|b| b.is_ascii_digit()) && (p == "0" || !p.starts_with('0'));
    let mut parts = v.split('.').map(|p| p.parse::<u64>().ok().filter(|_| canonical(p)));
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

/// Only a strictly higher `x.y.z` counts; anything unparsable is "not newer".
pub fn is_newer(remote: &str, current: &str) -> bool {
    matches!((parse_version(remote), parse_version(current)), (Some(r), Some(c)) if r > c)
}

/// `signature_b64` is the base64 of the whole `.sig` file text. Its trusted comment must name `setup`: a signed older setup is not another version.
pub fn verify(data: &[u8], signature_b64: &str, public_key: &str, setup: &str) -> Result<(), String> {
    let text = STANDARD.decode(signature_b64.trim()).map_err(|e| e.to_string())?;
    let text = String::from_utf8(text).map_err(|e| e.to_string())?;
    let signature = Signature::decode(&text).map_err(|e| e.to_string())?;
    let key = PublicKey::from_base64(public_key).map_err(|e| e.to_string())?;
    key.verify(data, &signature, false).map_err(|e| e.to_string())?;
    // Read after the check above, which covers the trusted comment too.
    let comment = signature.trusted_comment();
    if comment.split('\t').any(|field| field.strip_prefix("file:") == Some(setup)) {
        Ok(())
    } else {
        Err(format!("signature of another file: {comment}"))
    }
}

pub fn setup_name(version: &str) -> String {
    format!("PrintAgent-{version}-setup.exe")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Throwaway Ed25519 key pair (secret key kept outside the repo, under C:\Temp\PrintAgent\test-key).
    pub(crate) const TEST_PUBLIC_KEY: &str = "RWRXJRVXbmJH79N9zFO1q8ZqKWonJ5FXKfH4NhA4WYWkAPVhYhFV+DAW";
    pub(crate) const TEST_PAYLOAD: &[u8] = b"print agent test payload";
    /// Of the payload, for the setup of 99.0.0.
    pub(crate) const TEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG1pbmlzaWduIHNlY3JldCBrZXkNClJVUlhKUlZYYm1KSDd6aFZWOVg2MFhZR0ROVjRuclQveWsxRWhqeTlIMnBQMjl0ZzZIdTNaS2wydVJmYnRrd2U2TTY4V21WaEdDd2VEbGpOSVM0dktXM2ZBWnN0Z0xFZjZRMD0NCnRydXN0ZWQgY29tbWVudDogZmlsZTpQcmludEFnZW50LTk5LjAuMC1zZXR1cC5leGUNCmZQZUtYeTZzN3psa3UyOU9wWHNoZDVwTWJmMHd3OGZEeGRmazh2SkZBaSt2VWNycCtFN0FQV3NTS2dEOWJ6bGhNRGdYcG5LVi93Q1ZvcU5aVFEyYUNRPT0NCg==";

    const SETUP: &str = "PrintAgent-99.0.0-setup.exe";

    #[test]
    fn parses_full_entry() {
        let json = r#"{"version":"0.3.0","notes":"x","platforms":{"windows-x86_64":{"url":"https://example.com/PrintAgent-0.3.0-setup.exe","signature":"c2ln"}}}"#;
        let expected = Latest {
            version: "0.3.0".into(),
            download: Some(Download {
                url: "https://example.com/PrintAgent-0.3.0-setup.exe".into(),
                signature: "c2ln".into(),
            }),
        };
        assert_eq!(parse_latest(json), Ok(expected));
    }

    #[test]
    fn parses_version_only() {
        assert_eq!(parse_latest(r#"{"version":"0.2.0"}"#), Ok(Latest { version: "0.2.0".into(), download: None }));
    }

    #[test]
    fn rejects_bad_json() {
        for json in ["", "{", r#"{"platforms":{}}"#, r#"{"version":"0.3.0","platforms":{"windows-x86_64":{"url":"u"}}}"#] {
            assert!(parse_latest(json).is_err(), "{json:?}");
        }
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
        for (remote, current) in [
            ("0.2.0", "0.2.0"),
            ("0.1.9", "0.2.0"),
            ("0.3", "0.2.0"),
            ("v0.3.0", "0.2.0"),
            ("0.3.0-beta", "0.2.0"),
            ("0.3.0.1", "0.2.0"),
            ("0.3.0", "garbage"),
            ("+1.0.0", "0.2.0"),
            ("01.0.0", "0.2.0"),
            ("1..0", "0.2.0"),
        ] {
            assert!(!is_newer(remote, current), "{remote} vs {current}");
        }
    }

    #[test]
    fn verifies_signature() {
        assert_eq!(verify(TEST_PAYLOAD, TEST_SIGNATURE, TEST_PUBLIC_KEY, SETUP), Ok(()));
        let mut tampered = TEST_PAYLOAD.to_vec();
        tampered[0] ^= 1;
        assert!(verify(&tampered, TEST_SIGNATURE, TEST_PUBLIC_KEY, SETUP).is_err());
        assert!(verify(TEST_PAYLOAD, "not base64!", TEST_PUBLIC_KEY, SETUP).is_err());
        assert!(verify(TEST_PAYLOAD, "", TEST_PUBLIC_KEY, SETUP).is_err());
        assert!(verify(TEST_PAYLOAD, TEST_SIGNATURE, PUBLIC_KEY, SETUP).is_err());
        assert!(PublicKey::from_base64(PUBLIC_KEY).is_ok());
    }

    #[test]
    fn a_signature_is_valid_for_the_setup_it_names_only() {
        // Trusted comments: "timestamp:1<tab>file:PrintAgent-99.0.0-setup.exe<tab>hashed" and "note file:PrintAgent-99.0.0-setup.exe.old"
        const WITH_FIELDS: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG1pbmlzaWduIHNlY3JldCBrZXkNClJVUlhKUlZYYm1KSDc2MnUyQ3ZFL3FhWTA5WVhpVWlyeFVKUXV6K3dNSkxibEdQUXNpRE5GTlNWTU41aENMem1mNWdnK1FkTU9zUVBWT0tXYkxtVmh2TVZONkZLNTNkYWFBaz0NCnRydXN0ZWQgY29tbWVudDogdGltZXN0YW1wOjEJZmlsZTpQcmludEFnZW50LTk5LjAuMC1zZXR1cC5leGUJaGFzaGVkDQpmWngzUlpOVVBCSXAwemlhVFB3QjREZjhOWCtmdlhnUWlLK0FOMFV0dHU4L3NGQXZvekJHQzhDQ0llaWZqbGdUQWpNSWlwTHJJSmgzNWl2MnN3eFRDZz09DQo=";
        const CONTAINS_THE_NAME: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG1pbmlzaWduIHNlY3JldCBrZXkNClJVUlhKUlZYYm1KSDd5WkdrRm4wc3ZyTXptcDJtTytBKzF2aEJyR0N0QTNnMzFDOEdzMHZpKzIydzV2cVBqT29Mc2JNNXBKeDZBVmZFcmMxd2x4WXlJWmlhMkprcDByb0J3QT0NCnRydXN0ZWQgY29tbWVudDogbm90ZSBmaWxlOlByaW50QWdlbnQtOTkuMC4wLXNldHVwLmV4ZS5vbGQNCmhjUWhOUm9EdXQzbU1Za05XbWI0bXV4YjBlbUZTemppWmQ2NTNlNC9UU3Y1b3ppdi9oQjhlQ0lYYXhPUExDRXZoY1REVXc0TDhpb2lJUUUrVnoxdkN3PT0NCg==";
        assert!(verify(TEST_PAYLOAD, TEST_SIGNATURE, TEST_PUBLIC_KEY, "PrintAgent-100.0.0-setup.exe").is_err());
        assert_eq!(verify(TEST_PAYLOAD, WITH_FIELDS, TEST_PUBLIC_KEY, SETUP), Ok(()));
        assert!(verify(TEST_PAYLOAD, CONTAINS_THE_NAME, TEST_PUBLIC_KEY, SETUP).is_err());
        // The name comes from the signed comment: editing it breaks the signature.
        let text = String::from_utf8(STANDARD.decode(TEST_SIGNATURE).unwrap()).unwrap();
        let renamed = STANDARD.encode(text.replace("99.0.0", "100.0.0"));
        assert!(verify(TEST_PAYLOAD, &renamed, TEST_PUBLIC_KEY, "PrintAgent-100.0.0-setup.exe").is_err());
    }

    #[test]
    fn names_setup() {
        assert_eq!(setup_name("0.3.0"), "PrintAgent-0.3.0-setup.exe");
    }
}
