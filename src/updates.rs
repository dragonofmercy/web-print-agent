//! Updates: the signed setup of the latest release is downloaded and verified in the background, then run on a click or at the next start.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use std::{env, thread};

use ureq::tls::TlsConfig;

use crate::config::ConfigStore;
use crate::{feed, install, paths, server};

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_SETUP_BYTES: u64 = 200 * 1024 * 1024;

/// Called from worker threads.
pub trait UpdateUi: Send + Sync {
    fn ready(&self, version: &str);
    fn up_to_date(&self);
    fn failed(&self);
    fn busy(&self);
}

/// Blocking operations.
pub trait UpdateClient: Send + Sync {
    fn installed(&self) -> bool;
    /// The staged version newer than the running one, without network access.
    fn pending(&self) -> Option<String>;
    /// Checks, and downloads when needed. The staged version when the latest one is newer than the running one.
    fn stage_latest(&self) -> Result<Option<String>, String>;
    /// Starts the staged setup, which waits for this process to exit, installs and starts the agent again.
    fn apply(&self, version: &str) -> Result<(), String>;
}

/// `PRINTAGENT_UPDATE_FEED` points at a folder holding `latest.json` and the setup, to test an update without GitHub.
enum Source {
    Web(ureq::Agent),
    Folder(PathBuf),
}

impl Source {
    fn latest_json(&self) -> Result<String, String> {
        match self {
            Source::Web(agent) => {
                let request = agent.get(feed::FEED_URL).config().timeout_global(Some(Duration::from_secs(30))).build();
                request.call().and_then(|r| r.into_body().read_to_string()).map_err(|e| e.to_string())
            }
            Source::Folder(dir) => fs::read_to_string(dir.join("latest.json")).map_err(|e| e.to_string()),
        }
    }

    /// The setup at `url`.
    fn open(&self, url: &str) -> Result<Box<dyn Read>, String> {
        match self {
            Source::Web(agent) => Ok(Box::new(setup_reader(agent.get(url).call().map_err(|e| e.to_string())?.into_body()))),
            Source::Folder(dir) => Ok(Box::new(File::open(dir.join(url.rsplit('/').next().unwrap_or(url))).map_err(|e| e.to_string())?)),
        }
    }
}

/// The body of a setup download, an error past the limit.
fn setup_reader(body: ureq::Body) -> ureq::BodyReader<'static> {
    body.into_with_config().limit(MAX_SETUP_BYTES).reader()
}

/// ureq has no timeout by default; a per-read limit ends a stalled download without capping a slow but progressing one.
fn web_agent() -> ureq::Agent {
    let ten = Some(Duration::from_secs(10));
    let tls = TlsConfig::builder().unversioned_rustls_crypto_provider(server::crypto()).build();
    ureq::Agent::config_builder()
        .https_only(true)
        .tls_config(tls)
        .timeout_resolve(ten)
        .timeout_connect(ten)
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// Version of `name` when it is exactly a setup file name.
fn setup_version(name: &str) -> Option<&str> {
    name.strip_prefix("PrintAgent-")?.strip_suffix("-setup.exe")
}

/// The newest staged setup newer than `current`; a `.part` (interrupted or unverified download) never counts.
fn pending_in(dir: &Path, current: &str) -> Option<String> {
    let names = fs::read_dir(dir).ok()?.filter_map(|e| e.ok()?.file_name().into_string().ok());
    names
        .filter_map(|name| setup_version(&name).filter(|v| feed::is_newer(v, current)).map(str::to_string))
        .reduce(|best, v| if feed::is_newer(&v, &best) { v } else { best })
}

/// Deletes every setup and `.part` but the setup of `keep`.
fn prune(dir: &Path, keep: Option<&str>) {
    let keep = keep.map(feed::setup_name);
    for name in fs::read_dir(dir).into_iter().flatten().filter_map(|e| e.ok()?.file_name().into_string().ok()) {
        if (setup_version(&name).is_some() || name.ends_with(".part"))
            && keep.as_ref() != Some(&name)
            && let Err(e) = fs::remove_file(dir.join(&name))
        {
            tracing::warn!("Could not delete the old update {name}: {e}");
        }
    }
}

/// Updates from the signed `latest.json` of the latest GitHub release.
pub struct Feed {
    cache: PathBuf,
    source: Source,
    public_key: &'static str,
}

impl Feed {
    pub fn app() -> Self {
        let folder = env::var_os("PRINTAGENT_UPDATE_FEED").filter(|v| !v.is_empty());
        Self {
            cache: paths::update_cache(),
            source: folder.map_or_else(|| Source::Web(web_agent()), |dir| Source::Folder(dir.into())),
            public_key: feed::PUBLIC_KEY,
        }
    }

    /// Streams the setup into `part`, checks the whole file, then gives it its final name.
    fn fetch(&self, download: &feed::Download, version: &str, part: &Path, setup: &Path) -> Result<(), String> {
        let mut reader = self.source.open(&download.url)?;
        let mut file = File::create(part).map_err(|e| e.to_string())?;
        io::copy(&mut reader, &mut file).map_err(|e| e.to_string())?;
        // Flushed before the rename: a power cut must not leave a damaged file under the name of a verified one.
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let data = fs::read(part).map_err(|e| e.to_string())?;
        feed::verify(&data, &download.signature, self.public_key, &feed::setup_name(version)).map_err(|e| format!("invalid update signature: {e}"))?;
        fs::rename(part, setup).map_err(|e| e.to_string())
    }

    fn setup(&self, version: &str) -> Command {
        let mut command = Command::new(self.cache.join(feed::setup_name(version)));
        command.args(["/S", "/RELAUNCH", &format!("/WAITPID={}", std::process::id())]);
        command
    }
}

impl UpdateClient for Feed {
    fn installed(&self) -> bool {
        install::is_installed()
    }

    fn pending(&self) -> Option<String> {
        pending_in(&self.cache, CURRENT_VERSION)
    }

    fn stage_latest(&self) -> Result<Option<String>, String> {
        let latest = feed::parse_latest(&self.source.latest_json()?)?;
        let Some(download) = latest.download.filter(|_| feed::is_newer(&latest.version, CURRENT_VERSION)) else {
            // Applied updates go, and so does a staged one whose release was withdrawn.
            prune(&self.cache, None);
            return Ok(None);
        };
        let setup = self.cache.join(feed::setup_name(&latest.version));
        if !setup.exists() {
            fs::create_dir_all(&self.cache).map_err(|e| e.to_string())?;
            let part = setup.with_extension("exe.part");
            self.fetch(&download, &latest.version, &part, &setup).inspect_err(|_| {
                let _ = fs::remove_file(&part);
            })?;
        }
        prune(&self.cache, Some(&latest.version));
        Ok(Some(latest.version))
    }

    fn apply(&self, version: &str) -> Result<(), String> {
        self.setup(version).spawn().map(drop).map_err(|e| e.to_string())
    }
}

pub struct Updater {
    client: Box<dyn UpdateClient>,
    ui: Arc<dyn UpdateUi>,
    store: Arc<ConfigStore>,
    has_active_jobs: Box<dyn Fn() -> bool + Send + Sync>,
    quit: Box<dyn Fn() + Send + Sync>,
    /// The last version announced. Held for a whole check, so that a manual one waits for a background one.
    announced: Mutex<Option<String>>,
    /// A setup already waits for the exit: a second click must not start another.
    applied: Mutex<bool>,
}

impl Updater {
    pub fn new(client: Box<dyn UpdateClient>, ui: Arc<dyn UpdateUi>, store: Arc<ConfigStore>, has_active_jobs: Box<dyn Fn() -> bool + Send + Sync>, quit: Box<dyn Fn() + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            client,
            ui,
            store,
            has_active_jobs,
            quit,
            announced: Mutex::new(None),
            applied: Mutex::new(false),
        })
    }

    /// A background check needs `AutoUpdate` and announces each version once; a manual one always answers.
    pub fn check(&self, manual: bool) {
        if !manual && !self.store.load().auto_update {
            return;
        }
        let mut announced = lock(&self.announced);
        let staged = if self.client.installed() { self.client.stage_latest() } else { Err("this copy is not installed".into()) };
        let known = matches!(&staged, Ok(Some(version)) if announced.as_ref() == Some(version));
        if let Ok(Some(version)) = &staged {
            *announced = Some(version.clone());
        }
        drop(announced);
        match staged {
            Ok(Some(version)) if manual || !known => self.ui.ready(&version),
            Ok(None) if manual => self.ui.up_to_date(),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("Update check failed: {e}");
                if manual {
                    self.ui.failed();
                }
            }
        }
    }

    /// Starts the staged setup, then quits. Refused while a job prints.
    pub fn install_now(&self) {
        if !self.client.installed() {
            tracing::warn!("Update not started: this copy is not installed");
            return self.ui.failed();
        }
        let mut applied = lock(&self.applied);
        if *applied {
            return;
        }
        if (self.has_active_jobs)() {
            drop(applied);
            return self.ui.busy();
        }
        let result = self.client.pending().ok_or("nothing is staged".to_string()).and_then(|version| self.client.apply(&version));
        *applied = result.is_ok();
        drop(applied);
        match result {
            Ok(()) => (self.quit)(),
            Err(e) => {
                tracing::error!("Could not start the update: {e}");
                self.ui.failed();
            }
        }
    }

    /// Background checks on their own thread, until the process ends.
    pub fn run_loop(self: &Arc<Self>, initial: Duration, interval: Duration) {
        let updater = self.clone();
        // The options accept an interval of 0, which would flood the server.
        let interval = interval.max(Duration::from_secs(60));
        thread::spawn(move || {
            thread::sleep(initial);
            loop {
                updater.check(false);
                thread::sleep(interval);
            }
        });
    }
}

/// The data stays valid when a callback panics.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// True when the setup of a pending update started: the caller exits.
pub fn apply_pending_at_startup(client: &dyn UpdateClient, store: &ConfigStore) -> bool {
    let config = store.load();
    if !config.auto_update || !client.installed() {
        return false;
    }
    let Some(version) = client.pending().filter(|version| config.last_update_attempt.as_ref() != Some(version)) else { return false };
    // Saved first: a setup that fails must not run again at each start.
    if let Err(e) = store.update(|c| c.last_update_attempt = Some(version.clone())) {
        tracing::warn!("Update {version} not installed, the attempt could not be saved: {e}");
        return false;
    }
    client.apply(&version).inspect_err(|e| tracing::error!("Could not start the update {version}: {e}")).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::tests::{TEST_PAYLOAD, TEST_PUBLIC_KEY, TEST_SIGNATURE};
    use std::net::TcpListener;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc;

    const TIMEOUT: Duration = Duration::from_secs(10);

    // Feed

    #[test]
    fn web_agent_times_out_stalls_but_not_slow_downloads() {
        let config = web_agent().config().clone();
        let t = config.timeouts();
        assert_eq!((t.resolve, t.connect), (Some(Duration::from_secs(10)), Some(Duration::from_secs(10))));
        assert_eq!(config.timeout_per_read(), Some(Duration::from_secs(30)));
        assert!(config.https_only());
        // A total budget would cut a large setup on a slow line.
        assert_eq!((t.global, t.per_call, t.recv_body), (None, None, None));
    }

    #[test]
    fn web_agent_has_a_tls_provider() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || drop(listener.accept().unwrap()));
        // Without a provider ureq panics instead of returning an error.
        assert!(web_agent().get(url).config().proxy(None).build().call().is_err());
        server.join().unwrap();
    }

    #[test]
    fn a_setup_download_is_capped() {
        // Bounded, so that a missing cap fails the test instead of hanging it.
        let endless = io::repeat(0).take(MAX_SETUP_BYTES + 1);
        assert!(io::copy(&mut setup_reader(ureq::Body::builder().reader(endless)), &mut io::sink()).is_err());
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn pending_takes_the_newest_verified_name() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["PrintAgent-0.3.0-setup.exe", "PrintAgent-0.10.0-setup.exe", "PrintAgent-0.11.0-setup.exe.part", "PrintAgent-0.12.0-beta-setup.exe", "notes.txt"] {
            fs::write(dir.path().join(name), "x").unwrap();
        }
        assert_eq!(pending_in(dir.path(), "0.2.0").as_deref(), Some("0.10.0"));
        assert_eq!(pending_in(dir.path(), "0.10.0"), None);
        assert_eq!(pending_in(&dir.path().join("missing"), "0.2.0"), None);
    }

    /// A folder feed whose setup is `setup`, with the signature of the untouched payload.
    struct FeedRig {
        feed: Feed,
        dir: tempfile::TempDir,
    }

    const SETUP: &str = "PrintAgent-99.0.0-setup.exe";

    fn feed_rig(version: &str, setup: Option<&[u8]>) -> FeedRig {
        let dir = tempfile::tempdir().unwrap();
        let (source, cache) = (dir.path().join("source"), dir.path().join("cache"));
        fs::create_dir(&source).unwrap();
        let name = feed::setup_name(version);
        let json = format!(r#"{{"version":"{version}","platforms":{{"windows-x86_64":{{"url":"https://example.com/download/{name}","signature":"{TEST_SIGNATURE}"}}}}}}"#);
        fs::write(source.join("latest.json"), json).unwrap();
        if let Some(setup) = setup {
            fs::write(source.join(name), setup).unwrap();
        }
        let feed = Feed {
            cache,
            source: Source::Folder(source),
            public_key: TEST_PUBLIC_KEY,
        };
        FeedRig { feed, dir }
    }

    #[test]
    fn a_valid_setup_is_staged_once_and_replaces_the_older_ones() {
        let r = feed_rig("99.0.0", Some(TEST_PAYLOAD));
        fs::create_dir(&r.feed.cache).unwrap();
        for name in ["PrintAgent-0.1.0-setup.exe", "PrintAgent-98.0.0-setup.exe", "PrintAgent-98.0.0-setup.exe.part", "notes.txt"] {
            fs::write(r.feed.cache.join(name), "x").unwrap();
        }
        assert_eq!(r.feed.stage_latest(), Ok(Some("99.0.0".into())));
        assert_eq!(names(&r.feed.cache), [SETUP, "notes.txt"]);
        assert_eq!(fs::read(r.feed.cache.join(SETUP)).unwrap(), TEST_PAYLOAD);
        assert_eq!(r.feed.pending().as_deref(), Some("99.0.0"));

        fs::remove_file(r.dir.path().join("source").join(SETUP)).unwrap();
        assert_eq!(r.feed.stage_latest(), Ok(Some("99.0.0".into())), "a staged setup is not read again");
    }

    #[test]
    fn a_bad_setup_is_not_staged() {
        let mut tampered = TEST_PAYLOAD.to_vec();
        tampered[0] ^= 1;
        for setup in [Some(&tampered[..]), Some(&TEST_PAYLOAD[..TEST_PAYLOAD.len() - 1]), Some(b""), None] {
            let r = feed_rig("99.0.0", setup);
            assert!(r.feed.stage_latest().is_err());
            assert!(names(&r.feed.cache).is_empty());
            assert_eq!(r.feed.pending(), None);
        }
    }

    #[test]
    fn a_setup_signed_with_another_key_is_not_staged() {
        let mut r = feed_rig("99.0.0", Some(TEST_PAYLOAD));
        r.feed.public_key = feed::PUBLIC_KEY;
        assert!(r.feed.stage_latest().is_err());
        assert!(names(&r.feed.cache).is_empty());
    }

    #[test]
    fn an_old_signed_setup_announced_as_newer_is_not_staged() {
        let r = feed_rig("100.0.0", Some(TEST_PAYLOAD));
        assert!(r.feed.stage_latest().is_err());
        assert!(names(&r.feed.cache).is_empty());
    }

    #[test]
    fn versions_that_are_not_newer_are_ignored() {
        for version in [CURRENT_VERSION, "0.1.5", "99.0.0-beta"] {
            let r = feed_rig(version, Some(TEST_PAYLOAD));
            assert_eq!(r.feed.stage_latest(), Ok(None), "{version}");
            assert!(!r.feed.cache.exists());
        }
    }

    #[test]
    fn a_withdrawn_release_is_dropped_but_an_unreachable_feed_keeps_the_staged_setup() {
        let r = feed_rig(CURRENT_VERSION, None);
        fs::create_dir(&r.feed.cache).unwrap();
        fs::write(r.feed.cache.join(SETUP), "x").unwrap();
        let json = r.dir.path().join("source").join("latest.json");
        let content = fs::read(&json).unwrap();
        fs::remove_file(&json).unwrap();
        assert!(r.feed.stage_latest().is_err());
        assert_eq!(r.feed.pending().as_deref(), Some("99.0.0"));
        fs::write(&json, content).unwrap();
        assert_eq!(r.feed.stage_latest(), Ok(None));
        assert_eq!(r.feed.pending(), None);
    }

    #[test]
    fn the_setup_is_told_to_wait_for_this_process() {
        let r = feed_rig("99.0.0", None);
        let command = r.feed.setup("99.0.0");
        assert_eq!(command.get_program(), r.feed.cache.join(SETUP));
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args, ["/S", "/RELAUNCH", &format!("/WAITPID={}", std::process::id())]);
        assert!(r.feed.apply("99.0.0").is_err(), "nothing is staged");
    }

    // Updater

    struct Fake {
        installed: AtomicBool,
        staged: Mutex<Result<Option<String>, String>>,
        apply: Mutex<Result<(), String>>,
        applied: Mutex<Vec<String>>,
        checks: AtomicUsize,
        /// Runs inside `stage_latest` and `apply`.
        hook: OnceLock<Box<dyn Fn() + Send + Sync>>,
    }

    /// An installed copy that finds `staged`.
    fn fake(staged: Result<Option<&str>, &str>) -> Arc<Fake> {
        Arc::new(Fake {
            installed: AtomicBool::new(true),
            staged: Mutex::new(staged.map(|v| v.map(Into::into)).map_err(Into::into)),
            apply: Mutex::new(Ok(())),
            applied: Mutex::default(),
            checks: AtomicUsize::new(0),
            hook: OnceLock::new(),
        })
    }

    impl Fake {
        fn run_hook(&self) {
            if let Some(hook) = self.hook.get() {
                hook();
            }
        }

        fn stage(&self, version: &str) {
            *self.staged.lock().unwrap() = Ok(Some(version.into()));
        }

        fn applied(&self) -> Vec<String> {
            self.applied.lock().unwrap().clone()
        }
    }

    impl UpdateClient for Arc<Fake> {
        fn installed(&self) -> bool {
            self.installed.load(SeqCst)
        }
        fn pending(&self) -> Option<String> {
            self.staged.lock().unwrap().clone().ok().flatten()
        }
        fn stage_latest(&self) -> Result<Option<String>, String> {
            self.checks.fetch_add(1, SeqCst);
            self.run_hook();
            self.staged.lock().unwrap().clone()
        }
        fn apply(&self, version: &str) -> Result<(), String> {
            self.run_hook();
            self.applied.lock().unwrap().push(version.into());
            self.apply.lock().unwrap().clone()
        }
    }

    #[derive(Default)]
    struct Ui {
        calls: Mutex<Vec<String>>,
        /// Runs once, in the next call.
        hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl Ui {
        fn push(&self, call: String) {
            self.calls.lock().unwrap().push(call);
            let hook = self.hook.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut self.calls.lock().unwrap())
        }
    }

    impl UpdateUi for Ui {
        fn ready(&self, version: &str) {
            self.push(format!("ready {version}"));
        }
        fn up_to_date(&self) {
            self.push("up_to_date".into());
        }
        fn failed(&self) {
            self.push("failed".into());
        }
        fn busy(&self) {
            self.push("busy".into());
        }
    }

    struct Rig {
        updater: Arc<Updater>,
        client: Arc<Fake>,
        ui: Arc<Ui>,
        store: Arc<ConfigStore>,
        printing: Arc<AtomicBool>,
        quits: Arc<AtomicUsize>,
        _dir: tempfile::TempDir,
    }

    fn store() -> (tempfile::TempDir, Arc<ConfigStore>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::new(dir.path().join("config.json")));
        (dir, store)
    }

    fn rig(client: Arc<Fake>) -> Rig {
        let (dir, store) = store();
        let ui = Arc::new(Ui::default());
        let (printing, quits) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (p, q) = (printing.clone(), quits.clone());
        let updater = Updater::new(
            Box::new(client.clone()),
            ui.clone(),
            store.clone(),
            Box::new(move || p.load(SeqCst)),
            Box::new(move || {
                q.fetch_add(1, SeqCst);
            }),
        );
        Rig {
            updater,
            client,
            ui,
            store,
            printing,
            quits,
            _dir: dir,
        }
    }

    #[test]
    fn background_announces_a_version_once_and_manual_every_time() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        r.updater.check(false);
        r.updater.check(false);
        assert_eq!(r.ui.take(), ["ready 0.3.0"]);
        r.updater.check(true);
        r.updater.check(true);
        assert_eq!(r.ui.take(), ["ready 0.3.0", "ready 0.3.0"]);
        r.client.stage("0.4.0");
        r.updater.check(true);
        r.updater.check(false);
        assert_eq!(r.ui.take(), ["ready 0.4.0"]);
        r.client.stage("0.5.0");
        r.updater.check(false);
        assert_eq!(r.ui.take(), ["ready 0.5.0"]);
    }

    #[test]
    fn only_a_manual_check_reports_no_update_or_a_failure() {
        for (staged, answer) in [(Ok(None), "up_to_date"), (Err("offline"), "failed")] {
            let r = rig(fake(staged));
            r.updater.check(false);
            assert!(r.ui.take().is_empty());
            r.updater.check(true);
            assert_eq!(r.ui.take(), [answer]);
        }
    }

    #[test]
    fn a_copy_that_is_not_installed_never_checks() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        r.client.installed.store(false, SeqCst);
        r.updater.check(false);
        assert!(r.ui.take().is_empty());
        r.updater.check(true);
        assert_eq!(r.ui.take(), ["failed"]);
        assert_eq!(r.client.checks.load(SeqCst), 0);
    }

    #[test]
    fn auto_update_is_read_at_each_background_check() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        r.store.update(|c| c.auto_update = false).unwrap();
        r.updater.check(false);
        assert_eq!(r.client.checks.load(SeqCst), 0);
        r.updater.check(true);
        assert_eq!(r.ui.take(), ["ready 0.3.0"]);
        r.store.update(|c| c.auto_update = true).unwrap();
        r.client.stage("0.4.0");
        r.updater.check(false);
        assert_eq!(r.ui.take(), ["ready 0.4.0"]);
    }

    #[test]
    fn install_waits_for_the_print_jobs() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        r.printing.store(true, SeqCst);
        r.updater.install_now();
        assert_eq!(r.ui.take(), ["busy"]);
        assert!(r.client.applied().is_empty());
        r.printing.store(false, SeqCst);
        r.updater.install_now();
        assert_eq!(r.client.applied(), ["0.3.0"]);
        assert_eq!(r.quits.load(SeqCst), 1);
    }

    #[test]
    fn two_clicks_start_one_setup_and_quit_once() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        // Long enough for the other click to arrive during the first
        let _ = r.client.hook.set(Box::new(|| thread::sleep(Duration::from_millis(30))));
        thread::scope(|s| {
            s.spawn(|| r.updater.install_now());
            s.spawn(|| r.updater.install_now());
        });
        assert_eq!(r.client.applied(), ["0.3.0"]);
        assert_eq!(r.quits.load(SeqCst), 1);
        assert!(r.ui.take().is_empty());
    }

    #[test]
    fn a_failed_install_can_be_tried_again() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        *r.client.apply.lock().unwrap() = Err("blocked".into());
        r.updater.install_now();
        assert_eq!(r.ui.take(), ["failed"]);
        assert_eq!(r.quits.load(SeqCst), 0);
        *r.client.apply.lock().unwrap() = Ok(());
        r.updater.install_now();
        assert_eq!(r.client.applied().len(), 2);
        assert_eq!(r.quits.load(SeqCst), 1);
    }

    #[test]
    fn install_on_a_copy_that_is_not_installed_fails() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        r.client.installed.store(false, SeqCst);
        r.updater.install_now();
        assert_eq!(r.ui.take(), ["failed"]);
        assert!(r.client.applied().is_empty());
        assert_eq!(r.quits.load(SeqCst), 0);
    }

    #[test]
    fn install_with_nothing_staged_fails() {
        let r = rig(fake(Ok(None)));
        r.updater.install_now();
        assert_eq!(r.ui.take(), ["failed"]);
        assert_eq!(r.quits.load(SeqCst), 0);
    }

    #[test]
    fn a_manual_check_waits_for_a_background_one_and_answers() {
        let r = rig(fake(Ok(None)));
        let (entered, entries) = mpsc::channel();
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let _ = r.client.hook.set(Box::new(move || {
            entered.send(()).unwrap();
            gate.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        }));
        thread::scope(|s| {
            s.spawn(|| r.updater.check(false));
            entries.recv_timeout(TIMEOUT).unwrap();
            s.spawn(|| r.updater.check(true));
            assert!(entries.recv_timeout(Duration::from_millis(50)).is_err(), "two checks at once");
            release.send(()).unwrap();
            entries.recv_timeout(TIMEOUT).unwrap();
            release.send(()).unwrap();
        });
        assert_eq!(r.ui.take(), ["up_to_date"]);
    }

    #[test]
    fn the_ui_can_call_back() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        *r.client.apply.lock().unwrap() = Err("blocked".into());
        for start in [|u: &Updater| u.check(true), |u: &Updater| u.install_now()] {
            let updater = r.updater.clone();
            *r.ui.hook.lock().unwrap() = Some(Box::new(move || {
                updater.check(true);
                updater.install_now();
            }));
            let (done, finished) = mpsc::channel();
            let updater = r.updater.clone();
            thread::spawn(move || {
                start(&updater);
                done.send(()).unwrap();
            });
            finished.recv_timeout(TIMEOUT).expect("deadlock");
        }
    }

    #[test]
    fn the_loop_checks_in_the_background_without_hammering_the_feed() {
        let r = rig(fake(Ok(Some("0.3.0"))));
        let (entered, entries) = mpsc::channel();
        let _ = r.client.hook.set(Box::new(move || entered.send(()).unwrap()));
        r.updater.run_loop(Duration::ZERO, Duration::ZERO);
        entries.recv_timeout(TIMEOUT).unwrap();
        assert!(entries.recv_timeout(Duration::from_millis(50)).is_err());
    }

    // Startup

    fn attempt(store: &ConfigStore) -> Option<String> {
        store.load().last_update_attempt
    }

    #[test]
    fn startup_tries_each_version_once() {
        let (_dir, store) = store();
        let client = fake(Ok(Some("0.3.0")));
        let (saved, seen) = (store.clone(), Arc::new(Mutex::new(Vec::new())));
        let log = seen.clone();
        let _ = client.hook.set(Box::new(move || log.lock().unwrap().push(attempt(&saved))));
        assert!(apply_pending_at_startup(&client, &store));
        assert!(!apply_pending_at_startup(&client, &store));
        client.stage("0.4.0");
        *client.apply.lock().unwrap() = Err("blocked".into());
        assert!(!apply_pending_at_startup(&client, &store));
        assert!(!apply_pending_at_startup(&client, &store));
        assert_eq!(client.applied(), ["0.3.0", "0.4.0"]);
        // The attempt was already saved when the setup started.
        assert_eq!(*seen.lock().unwrap(), [Some("0.3.0".to_string()), Some("0.4.0".to_string())]);
    }

    #[test]
    fn startup_applies_nothing_when_it_should_not() {
        let (_dir, store) = store();
        assert!(!apply_pending_at_startup(&fake(Ok(None)), &store));
        let client = fake(Ok(Some("0.3.0")));
        client.installed.store(false, SeqCst);
        assert!(!apply_pending_at_startup(&client, &store));
        client.installed.store(true, SeqCst);
        store.update(|c| c.auto_update = false).unwrap();
        assert!(!apply_pending_at_startup(&client, &store));
        assert!(client.applied().is_empty());
        assert_eq!(attempt(&store), None);
    }

    #[test]
    fn startup_applies_nothing_when_the_attempt_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        // The parent folder is missing: reading gives the defaults, writing fails.
        let store = ConfigStore::new(dir.path().join("missing").join("config.json"));
        let client = fake(Ok(Some("0.3.0")));
        assert!(!apply_pending_at_startup(&client, &store));
        assert!(client.applied().is_empty());
    }
}
