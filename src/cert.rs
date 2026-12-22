use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, slice};

use rcgen::{CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256};
use windows::Win32::Foundation::{CRYPT_E_NOT_FOUND, FILETIME, HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_FIND_SHA1_HASH, CERT_SHA1_HASH_PROP_ID, CERT_STORE_ADD_NEW, CERT_STORE_SIGNATURE_FLAG, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CertAddEncodedCertificateToStore, CertCloseStore, CertCreateCertificateContext,
    CertDeleteCertificateFromStore, CertFindCertificateInStore, CertFreeCertificateContext, CertGetCertificateContextProperty, CertOpenSystemStoreW, CertVerifySubjectCertificateContext, CryptProtectData, CryptUnprotectData, HCERTSTORE, X509_ASN_ENCODING,
};
use windows::core::{Error, PCWSTR, w};

use crate::config::ConfigStore;
use crate::paths::Paths;

pub struct Cert {
    pub cert_der: Vec<u8>,
    /// PKCS#8
    pub key_der: Vec<u8>,
    /// SHA-1, upper hex
    pub thumbprint: String,
}

const DAY: u64 = 24 * 3600;
const VALID_DAYS: u64 = 395;
const RENEW_DAYS: u64 = 30;

/// The saved certificate, or a new one when it is missing, unusable or about to expire.
pub fn ensure(paths: &Paths) -> Result<Cert, String> {
    match read(paths) {
        Ok((_, validity)) if validity.start > unix_now() => tracing::warn!("The certificate is not valid yet, creating one"),
        Ok((cert, validity)) if validity.end > unix_now() + RENEW_DAYS * DAY => return Ok(cert),
        Ok(_) => tracing::info!("Renewing the certificate, which expires in less than {RENEW_DAYS} days"),
        Err(e) => tracing::warn!("No usable certificate, creating one: {e}"),
    }
    create(paths, unix_now(), VALID_DAYS)
}

fn create(paths: &Paths, now: u64, valid_days: u64) -> Result<Cert, String> {
    let (cert_der, key_der) = generate(now, valid_days).map_err(|e| format!("Could not create the certificate: {e}"))?;
    let key = protect(&key_der).map_err(|e| format!("Could not encrypt the private key: {e}"))?;
    for (path, bytes) in [(paths.key(), &key), (paths.cert(), &cert_der)] {
        fs::write(&path, bytes).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    }
    read(paths).map(|(cert, _)| cert)
}

/// Certificate and PKCS#8 key.
fn generate(now: u64, valid_days: u64) -> Result<(Vec<u8>, Vec<u8>), rcgen::Error> {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let mut params = CertificateParams::new(["localhost".into(), "127.0.0.1".into()])?;
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, "localhost");
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let now = rcgen::date_time_ymd(1970, 1, 1) + Duration::from_secs(now);
    params.not_before = now - Duration::from_secs(DAY);
    params.not_after = now + Duration::from_secs(valid_days * DAY);
    Ok((params.self_signed(&key)?.der().to_vec(), key.serialize_der()))
}

/// The saved certificate and its validity in Unix seconds. Any damage is an error, also a key that is not its own.
fn read(paths: &Paths) -> Result<(Cert, Range<u64>), String> {
    let load = |path: PathBuf| fs::read(&path).map_err(|e| format!("{}: {e}", path.display()));
    let cert_der = load(paths.cert())?;
    let key_der = unprotect(&load(paths.key())?).map_err(|e| format!("private key: {e}"))?;
    let key = KeyPair::try_from(key_der.as_slice()).map_err(|e| format!("private key: {e}"))?;
    let context = Context::parse(&cert_der).map_err(|e| format!("certificate: {e}"))?;
    // Windows ignores trailing bytes, a TLS peer does not.
    if context.encoded_len() != cert_der.len() {
        return Err("certificate: unexpected data at the end".into());
    }
    if !context.is_self_signed().map_err(|e| format!("certificate: {e}"))? {
        return Err("certificate: wrong signature".into());
    }
    if context.public_key() != key.public_key_raw() {
        return Err("the private key is not the one of the certificate".into());
    }
    let thumbprint = context.sha1().map_err(|e| format!("certificate: {e}"))?.iter().map(|b| format!("{b:02X}")).collect();
    let validity = context.validity();
    Ok((Cert { cert_der, key_der, thumbprint }, validity))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Encrypts for the current Windows user.
fn protect(data: &[u8]) -> windows::core::Result<Vec<u8>> {
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&blob(data), PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)?;
        Ok(take(output))
    }
}

fn unprotect(data: &[u8]) -> windows::core::Result<Vec<u8>> {
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&blob(data), None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)?;
        Ok(take(output))
    }
}

/// The APIs that read a blob take it as mutable but do not write to it.
fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    }
}

/// # Safety
/// `output` was filled by a DPAPI call that succeeded, and is not used afterwards.
unsafe fn take(output: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    unsafe {
        let data = slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        data
    }
}

/// A certificate context, never null, freed on drop.
struct Context(*const CERT_CONTEXT);

impl Drop for Context {
    fn drop(&mut self) {
        // Always succeeds
        let _ = unsafe { CertFreeCertificateContext(Some(self.0)) };
    }
}

impl Context {
    fn parse(der: &[u8]) -> windows::core::Result<Self> {
        let context = unsafe { CertCreateCertificateContext(X509_ASN_ENCODING, der) };
        if context.is_null() { Err(Error::from_thread()) } else { Ok(Self(context)) }
    }

    fn encoded_len(&self) -> usize {
        unsafe { (*self.0).cbCertEncoded as usize }
    }

    fn sha1(&self) -> windows::core::Result<[u8; 20]> {
        let mut hash = [0; 20];
        let mut size = hash.len() as u32;
        unsafe { CertGetCertificateContextProperty(self.0, CERT_SHA1_HASH_PROP_ID, Some(hash.as_mut_ptr().cast()), &mut size)? };
        Ok(hash)
    }

    fn is_self_signed(&self) -> windows::core::Result<bool> {
        // The call clears the flags of the checks that pass.
        let mut failed = CERT_STORE_SIGNATURE_FLAG;
        unsafe { CertVerifySubjectCertificateContext(self.0, Some(self.0), &mut failed)? };
        Ok(failed == 0)
    }

    fn public_key(&self) -> &[u8] {
        unsafe {
            let key = &(*(*self.0).pCertInfo).SubjectPublicKeyInfo.PublicKey;
            slice::from_raw_parts(key.pbData, key.cbData as usize)
        }
    }

    /// In Unix seconds
    fn validity(&self) -> Range<u64> {
        let info = unsafe { &*(*self.0).pCertInfo };
        unix_seconds(info.NotBefore)..unix_seconds(info.NotAfter)
    }
}

fn unix_seconds(time: FILETIME) -> u64 {
    const SECONDS_1601_TO_1970: u64 = 11_644_473_600;
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    (ticks / 10_000_000).saturating_sub(SECONDS_1601_TO_1970)
}

/// A certificate store, closed on drop.
struct Store(HCERTSTORE);

impl Drop for Store {
    fn drop(&mut self) {
        if let Err(e) = unsafe { CertCloseStore(Some(self.0), 0) } {
            tracing::warn!("Could not close the certificate store: {e}");
        }
    }
}

impl Store {
    /// The trusted root certificates of the current user.
    fn root() -> windows::core::Result<Self> {
        unsafe { CertOpenSystemStoreW(None, w!("Root")) }.map(Self)
    }

    fn find(&self, sha1: &[u8; 20]) -> windows::core::Result<Option<Context>> {
        let hash = blob(sha1);
        let context = unsafe { CertFindCertificateInStore(self.0, X509_ASN_ENCODING, 0, CERT_FIND_SHA1_HASH, Some((&raw const hash).cast()), None) };
        if !context.is_null() {
            return Ok(Some(Context(context)));
        }
        let error = Error::from_thread();
        if error.code() == CRYPT_E_NOT_FOUND { Ok(None) } else { Err(error) }
    }

    fn add(&self, cert_der: &[u8]) -> windows::core::Result<()> {
        if self.find(&Context::parse(cert_der)?.sha1()?)?.is_some() {
            return Ok(());
        }
        unsafe { CertAddEncodedCertificateToStore(Some(self.0), X509_ASN_ENCODING, cert_der, CERT_STORE_ADD_NEW, None) }
    }

    fn remove(&self, sha1: &[u8; 20]) -> windows::core::Result<()> {
        let Some(context) = self.find(sha1)? else { return Ok(()) };
        // The call frees the context, even when it fails.
        let context = std::mem::ManuallyDrop::new(context);
        unsafe { CertDeleteCertificateFromStore(context.0) }
    }
}

/// Adds the certificate to the trusted roots of the user, unless it is there. Windows asks for confirmation.
pub fn trust(cert_der: &[u8]) -> Result<(), String> {
    Store::root().and_then(|root| root.add(cert_der)).map_err(|e| format!("Could not trust the certificate: {e}"))
}

/// Removes the certificate from the trusted roots of the user, if it is there. Windows asks for confirmation.
pub fn untrust(thumbprint: &str) -> Result<(), String> {
    // No certificate has a malformed thumbprint.
    let Some(sha1) = parse_thumbprint(thumbprint) else { return Ok(()) };
    Store::root().and_then(|root| root.remove(&sha1)).map_err(|e| format!("Could not remove the certificate {thumbprint}: {e}"))
}

fn parse_thumbprint(text: &str) -> Option<[u8; 20]> {
    // from_str_radix alone would accept a sign.
    if text.len() != 40 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut sha1 = [0; 20];
    for (i, byte) in sha1.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(sha1)
}

/// Records the certificate, removes the ones it replaces from the trusted roots, then trusts it.
/// Windows may ask the user at each step, so this can block for long. A refused removal is retried by the next call.
pub fn sync_trust(cert: &Cert, store: &ConfigStore, trust: &dyn Fn(&[u8]) -> Result<(), String>, untrust: &dyn Fn(&str) -> Result<(), String>) {
    let stale = store.update(|c| {
        if let Some(old) = c.cert_thumbprint.replace(cert.thumbprint.clone())
            && !c.stale_cert_thumbprints.contains(&old)
        {
            c.stale_cert_thumbprints.push(old);
        }
        c.stale_cert_thumbprints.retain(|t| *t != cert.thumbprint);
        c.stale_cert_thumbprints.clone()
    });
    let mut removed = match stale {
        Ok(stale) => stale,
        // Trusted without a record, it would outlive the uninstallation. The next start tries again.
        Err(e) => return tracing::error!("Certificate not trusted, its thumbprint could not be saved: {e}"),
    };
    removed.retain(|thumbprint| untrust(thumbprint).inspect_err(|e| tracing::warn!("{e}")).is_ok());
    if !removed.is_empty()
        && let Err(e) = store.update(|c| c.stale_cert_thumbprints.retain(|t| !removed.contains(t)))
    {
        tracing::error!("Could not save the removal of old certificates: {e}");
    }
    if let Err(e) = trust(&cert.cert_der) {
        tracing::warn!("{e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_path_buf());
        (dir, paths)
    }

    fn contains(bytes: &[u8], part: &[u8]) -> bool {
        bytes.windows(part.len()).any(|w| w == part)
    }

    #[test]
    fn certificate_is_for_a_localhost_server_only() {
        let (_dir, paths) = paths();
        let der = ensure(&paths).unwrap().cert_der;
        assert!(contains(&der, b"\x06\x03\x55\x04\x03\x0c\x09localhost"), "CN");
        assert!(contains(&der, b"\x06\x03\x55\x1d\x11\x04\x13\x30\x11\x82\x09localhost\x87\x04\x7f\x00\x00\x01"), "SAN");
        assert!(contains(&der, b"\x06\x03\x55\x1d\x13\x01\x01\xff\x04\x02\x30\x00") || contains(&der, b"\x06\x03\x55\x1d\x13\x04\x02\x30\x00"), "CA:FALSE");
        assert!(contains(&der, b"\x06\x03\x55\x1d\x0f\x01\x01\xff\x04\x04\x03\x02\x07\x80"), "digitalSignature only");
        assert!(contains(&der, b"\x06\x03\x55\x1d\x25\x04\x0c\x30\x0a\x06\x08\x2b\x06\x01\x05\x05\x07\x03\x01"), "serverAuth only");
        assert!(contains(&der, b"\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07"), "P-256");
    }

    #[test]
    fn certificate_is_valid_from_yesterday_for_395_days() {
        let (_dir, paths) = paths();
        create(&paths, unix_now(), VALID_DAYS).unwrap();
        let (_, validity) = read(&paths).unwrap();
        let now = unix_now();
        assert!((now - DAY - 60..=now - DAY).contains(&validity.start));
        assert!((now + 395 * DAY - 60..=now + 395 * DAY).contains(&validity.end));
    }

    #[test]
    fn ensure_twice_returns_the_same_certificate() {
        let (_dir, paths) = paths();
        let (first, second) = (ensure(&paths).unwrap(), ensure(&paths).unwrap());
        assert_eq!(first.thumbprint, second.thumbprint);
        assert_eq!(first.cert_der, second.cert_der);
        assert_eq!(first.key_der, second.key_der);
        assert_eq!(first.thumbprint.len(), 40);
        assert!(first.thumbprint.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')));
    }

    #[test]
    fn unusable_files_are_replaced() {
        let truncate = |bytes: &mut Vec<u8>| bytes.truncate(bytes.len() / 2);
        let flip_last = |bytes: &mut Vec<u8>| *bytes.last_mut().unwrap() ^= 1;
        let garbage = |bytes: &mut Vec<u8>| *bytes = vec![0xde, 0xad, 0xbe, 0xef, 0x00, 0x42];
        let damages: [fn(&mut Vec<u8>); 4] = [truncate, flip_last, garbage, Vec::clear];
        for (i, damage) in damages.iter().enumerate() {
            for pick in [Paths::cert, Paths::key] {
                let (_dir, paths) = paths();
                let first = ensure(&paths).unwrap();
                let file = pick(&paths);
                let mut bytes = fs::read(&file).unwrap();
                damage(&mut bytes);
                fs::write(&file, &bytes).unwrap();
                let second = ensure(&paths).unwrap();
                assert_ne!(second.thumbprint, first.thumbprint, "damage {i} of {}", file.display());
                assert_eq!(ensure(&paths).unwrap().thumbprint, second.thumbprint);
            }
        }
    }

    #[test]
    fn certificate_followed_by_other_data_is_replaced() {
        let (_dir, paths) = paths();
        let first = ensure(&paths).unwrap();
        fs::write(paths.cert(), [first.cert_der.as_slice(), &[0]].concat()).unwrap();
        assert_ne!(ensure(&paths).unwrap().thumbprint, first.thumbprint);
    }

    #[test]
    fn missing_file_or_key_of_another_certificate_regenerates() {
        for pick in [Paths::cert, Paths::key] {
            let (_dir, paths) = paths();
            let first = ensure(&paths).unwrap();
            fs::remove_file(pick(&paths)).unwrap();
            assert_ne!(ensure(&paths).unwrap().thumbprint, first.thumbprint);
        }
        let ((_dir, paths), (_other_dir, other)) = (paths(), paths());
        let first = ensure(&paths).unwrap();
        ensure(&other).unwrap();
        fs::copy(other.key(), paths.key()).unwrap();
        assert_ne!(ensure(&paths).unwrap().thumbprint, first.thumbprint);
    }

    #[test]
    fn certificate_is_renewed_under_30_days() {
        let (_dir, paths) = paths();
        let long = create(&paths, unix_now(), 31).unwrap();
        assert_eq!(ensure(&paths).unwrap().thumbprint, long.thumbprint);
        let short = create(&paths, unix_now(), 29).unwrap();
        assert_ne!(ensure(&paths).unwrap().thumbprint, short.thumbprint);
    }

    #[test]
    fn certificate_that_is_not_valid_yet_is_replaced() {
        let (_dir, paths) = paths();
        let future = create(&paths, unix_now() + 2 * DAY, VALID_DAYS).unwrap();
        let replaced = ensure(&paths).unwrap();
        assert_ne!(replaced.thumbprint, future.thumbprint);
        assert_eq!(ensure(&paths).unwrap().thumbprint, replaced.thumbprint);
    }

    #[test]
    fn unwritable_directory_is_an_error() {
        let (dir, _) = paths();
        assert!(ensure(&Paths::new(dir.path().join("absent"))).is_err());
    }

    #[test]
    fn key_file_does_not_contain_the_plain_key() {
        let (_dir, paths) = paths();
        let key = ensure(&paths).unwrap().key_der;
        let file = fs::read(paths.key()).unwrap();
        assert!(!key.windows(16).any(|part| contains(&file, part)));
    }

    /// On a store in memory: the real one is off limits.
    #[test]
    fn store_adds_once_and_removes_by_thumbprint() {
        use windows::Win32::Security::Cryptography::{CERT_OPEN_STORE_FLAGS, CERT_STORE_PROV_MEMORY, CertOpenStore};
        let store = Store(unsafe { CertOpenStore(CERT_STORE_PROV_MEMORY, Default::default(), None, CERT_OPEN_STORE_FLAGS(0), None) }.unwrap());
        let ((_dir, paths), (_other_dir, other)) = (paths(), paths());
        let (cert, other) = (ensure(&paths).unwrap(), ensure(&other).unwrap());
        let [sha1, other_sha1] = [&cert, &other].map(|c| parse_thumbprint(&c.thumbprint).unwrap());

        store.remove(&sha1).unwrap();
        for der in [&cert.cert_der, &cert.cert_der, &other.cert_der] {
            store.add(der).unwrap();
        }
        store.remove(&sha1).unwrap();
        assert!(store.find(&sha1).unwrap().is_none());
        assert!(store.find(&other_sha1).unwrap().is_some());
        assert!(store.add(b"not a certificate").is_err());
    }

    #[test]
    fn thumbprint_is_40_hex_digits() {
        let mut expected = [0xab; 20];
        expected[0] = 0x01;
        assert_eq!(parse_thumbprint(&format!("01{}", "Ab".repeat(19))), Some(expected));
        for text in ["", "  ", "AB", &"A".repeat(39), &"A".repeat(42), &"+A".repeat(20), &"\u{e9}".repeat(20)] {
            assert_eq!(parse_thumbprint(text), None, "{text}");
        }
    }

    /// Runs `sync_trust` for `thumbprint` with an `untrust` that refuses `refused`, and returns the calls.
    fn sync(store: &ConfigStore, thumbprint: &str, trusted: Result<(), String>, refused: &[&str]) -> Vec<String> {
        let calls = RefCell::new(Vec::new());
        let cert = Cert {
            cert_der: thumbprint.as_bytes().to_vec(),
            key_der: Vec::new(),
            thumbprint: thumbprint.into(),
        };
        let trust = |der: &[u8]| {
            // The thumbprint is on record before Windows trusts the certificate, or uninstalling would leave it.
            assert_eq!(store.load().cert_thumbprint.as_deref(), Some(thumbprint));
            calls.borrow_mut().push(format!("trust {}", String::from_utf8_lossy(der)));
            trusted.clone()
        };
        let untrust = |old: &str| {
            calls.borrow_mut().push(format!("untrust {old}"));
            if refused.contains(&old) { Err("refused".into()) } else { Ok(()) }
        };
        sync_trust(&cert, store, &trust, &untrust);
        calls.into_inner()
    }

    #[test]
    fn sync_trust_replaces_the_old_certificate_and_retries_a_refused_removal() {
        let (_dir, paths) = paths();
        let store = ConfigStore::new(paths.config());
        assert_eq!(sync(&store, "A", Ok(()), &[]), ["trust A"]);
        assert_eq!(sync(&store, "A", Ok(()), &[]), ["trust A"], "an unchanged certificate removes nothing");

        assert_eq!(sync(&store, "B", Ok(()), &["A"]), ["untrust A", "trust B"]);
        assert_eq!(store.load().stale_cert_thumbprints, ["A"]);
        assert_eq!(sync(&store, "C", Ok(()), &["A"]), ["untrust A", "untrust B", "trust C"]);
        assert_eq!(store.load().stale_cert_thumbprints, ["A"]);
        assert_eq!(sync(&store, "C", Ok(()), &[]), ["untrust A", "trust C"]);

        let config = store.load();
        assert!(config.stale_cert_thumbprints.is_empty());
        assert_eq!(config.cert_thumbprint.as_deref(), Some("C"));
    }

    #[test]
    fn sync_trust_keeps_the_record_of_a_refused_certificate() {
        let (_dir, paths) = paths();
        let store = ConfigStore::new(paths.config());
        sync(&store, "A", Err("refused".into()), &[]);
        assert_eq!(store.load().cert_thumbprint.as_deref(), Some("A"));
        assert_eq!(sync(&store, "A", Ok(()), &[]), ["trust A"]);
    }

    #[test]
    fn sync_trust_touches_nothing_when_the_record_cannot_be_saved() {
        let (dir, _) = paths();
        // Reading a missing folder gives the defaults, writing to it fails.
        let store = ConfigStore::new(dir.path().join("absent").join("config.json"));
        let cert = Cert {
            cert_der: Vec::new(),
            key_der: Vec::new(),
            thumbprint: "A".into(),
        };
        sync_trust(&cert, &store, &|_| panic!("trust"), &|_| panic!("untrust"));
    }

    #[test]
    fn sync_trust_never_removes_the_current_certificate() {
        let (_dir, paths) = paths();
        let store = ConfigStore::new(paths.config());
        store
            .update(|c| {
                c.cert_thumbprint = Some("B".into());
                c.stale_cert_thumbprints = vec!["A".into(), "B".into()];
            })
            .unwrap();
        assert_eq!(sync(&store, "A", Ok(()), &[]), ["untrust B", "trust A"]);
        assert!(store.load().stale_cert_thumbprints.is_empty());
    }
}
