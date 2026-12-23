use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::conn::Connection;
use crate::error::{RpcError, codes};
use crate::sumatra::{PrintOptions, Runner};

/// Web pages get these names.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum JobStatus {
    Submitted,
    Printing,
    Completed,
    Failed,
}

impl JobStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Submitted | Self::Printing)
    }
}

#[derive(Debug, Clone)]
pub struct JobRecord {
    pub id: Uuid,
    pub time: SystemTime,
    pub origin: String,
    pub printer: String,
    pub status: JobStatus,
    pub error: Option<String>,
}

const KEPT_FINISHED: usize = 200;
const RECENT: usize = 50;

/// Print queue, one job at a time.
pub struct Jobs {
    runner: Arc<dyn Runner>,
    temp: PathBuf,
    max_per_connection: usize,
    changed: Box<dyn Fn(&JobRecord) + Send + Sync>,
    queue: SyncSender<Job>,
    /// In submission order.
    records: Mutex<Vec<JobRecord>>,
}

struct Job {
    id: Uuid,
    printer: String,
    pdf: PathBuf,
    options: PrintOptions,
    conn: Arc<Connection>,
}

impl Jobs {
    /// `changed` runs on every status change.
    pub fn new(runner: Arc<dyn Runner>, temp: PathBuf, max_per_connection: usize, max_queued: usize, changed: Box<dyn Fn(&JobRecord) + Send + Sync>) -> Arc<Self> {
        // On failure, writing the PDF reports it.
        let _ = fs::create_dir_all(&temp);
        let (queue, queued) = mpsc::sync_channel(max_queued.max(1));
        let jobs = Arc::new(Self {
            runner,
            temp,
            max_per_connection,
            changed,
            queue,
            records: Mutex::default(),
        });
        // The worker holds the queue too, so it runs until the process ends.
        thread::spawn({
            let jobs = jobs.clone();
            move || queued.into_iter().for_each(|job| jobs.process(job))
        });
        jobs
    }

    /// Queues a print and blocks while the queue is full. The connection gets the status changes.
    pub fn submit(&self, printer: &str, pdf: &[u8], options: PrintOptions, conn: &Arc<Connection>) -> Result<Uuid, RpcError> {
        if !pdf.starts_with(b"%PDF-") {
            return Err(RpcError::invalid_params("PdfDecodeFailed: payload is not a valid PDF."));
        }
        let taken = conn.active_jobs.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < self.max_per_connection).then_some(n + 1));
        if taken.is_err() {
            return Err(RpcError::new(codes::RATE_LIMITED, "Too many concurrent print jobs for this connection."));
        }

        let id = Uuid::new_v4();
        let path = self.pdf_path(&id);
        if let Err(e) = fs::write(&path, pdf) {
            tracing::error!("Could not write {}: {e}", path.display());
            let _ = fs::remove_file(&path);
            conn.active_jobs.fetch_sub(1, Ordering::SeqCst);
            return Err(RpcError::internal());
        }

        let record = JobRecord {
            id,
            time: SystemTime::now(),
            origin: conn.origin.clone(),
            printer: printer.into(),
            status: JobStatus::Submitted,
            error: None,
        };
        self.records().push(record.clone());
        self.publish(&record, conn);
        let job = Job {
            id,
            printer: printer.into(),
            pdf: path,
            options,
            conn: conn.clone(),
        };
        self.queue.send(job).expect("the worker never ends");
        Ok(id)
    }

    fn process(&self, job: Job) {
        self.set_status(&job, JobStatus::Printing, None);
        let result = catch_unwind(AssertUnwindSafe(|| self.runner.run(&job.printer, &job.pdf, &job.options)));
        let error = match result {
            Ok(Ok(run)) if run.exit_code == 0 && run.stderr.trim().is_empty() => None,
            Ok(Ok(run)) => Some(sanitize_error(&run.stderr).unwrap_or_else(|| format!("SumatraPDF exited with code {}", run.exit_code))),
            Ok(Err(e)) => Some(sanitize_error(&e).unwrap_or_else(|| "Print job failed".into())),
            Err(_) => Some("Print job failed".into()),
        };
        // Before the final event: the page may print again as soon as it gets it.
        if let Err(e) = fs::remove_file(&job.pdf) {
            tracing::warn!("Could not delete {}: {e}", job.pdf.display());
        }
        job.conn.active_jobs.fetch_sub(1, Ordering::SeqCst);
        self.set_status(&job, if error.is_some() { JobStatus::Failed } else { JobStatus::Completed }, error);
    }

    fn set_status(&self, job: &Job, status: JobStatus, error: Option<String>) {
        let record = {
            let mut records = self.records();
            let record = records.iter_mut().find(|r| r.id == job.id).expect("active jobs are never purged");
            record.status = status;
            record.error = error;
            let record = record.clone();
            let finished = |r: &JobRecord| !r.status.is_active();
            if records.iter().filter(|r| finished(r)).count() > KEPT_FINISHED
                && let Some(oldest) = records.iter().position(finished)
            {
                records.remove(oldest);
            }
            record
        };
        self.publish(&record, &job.conn);
    }

    fn pdf_path(&self, id: &Uuid) -> PathBuf {
        self.temp.join(format!("printagent-{}.pdf", id.simple()))
    }

    /// Deletes the PDFs of the jobs that did not end, for a process about to exit.
    pub fn discard(&self) {
        for record in self.records().iter().filter(|r| r.status.is_active()) {
            let _ = fs::remove_file(self.pdf_path(&record.id));
        }
    }

    /// Called without the lock: `changed` may read the jobs.
    fn publish(&self, record: &JobRecord, conn: &Connection) {
        let mut params = json!({ "jobId": record.id.to_string(), "status": record.status });
        if let Some(error) = &record.error {
            params["error"] = error.as_str().into();
        }
        conn.notify("job.statusChanged", params);
        if catch_unwind(AssertUnwindSafe(|| (self.changed)(record))).is_err() {
            tracing::error!("The job status callback panicked");
        }
    }

    fn records(&self) -> MutexGuard<'_, Vec<JobRecord>> {
        crate::lock(&self.records)
    }

    pub fn status(&self, id: &Uuid) -> Option<(JobStatus, Option<String>)> {
        self.records().iter().find(|r| r.id == *id).map(|r| (r.status, r.error.clone()))
    }

    /// Newest first, at most 50.
    pub fn recent(&self) -> Vec<JobRecord> {
        self.records().iter().rev().take(RECENT).cloned().collect()
    }

    /// True while a job is queued or printing.
    pub fn has_active(&self) -> bool {
        self.records().iter().any(|r| r.status.is_active())
    }
}

/// `None` when nothing readable is left.
fn sanitize_error(text: &str) -> Option<String> {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    let clean: String = clean.trim().chars().take(256).collect();
    (!clean.is_empty()).then_some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sumatra::RunResult;
    use serde_json::Value;
    use std::path::Path;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc::UnboundedReceiver;

    const PDF: &[u8] = b"%PDF-1.4\n%%EOF\n";
    const ORIGIN: &str = "https://a.example.com";
    /// Only reached when a test fails.
    const DEADLINE: Duration = Duration::from_secs(30);

    struct Fake<F>(F);

    impl<F: Fn(&str, &Path) -> Result<RunResult, String> + Send + Sync> Runner for Fake<F> {
        fn run(&self, printer: &str, pdf: &Path, _: &PrintOptions) -> Result<RunResult, String> {
            (self.0)(printer, pdf)
        }
    }

    fn exit(exit_code: i32, stderr: &str) -> Result<RunResult, String> {
        Ok(RunResult { exit_code, stderr: stderr.into() })
    }

    fn jobs(temp: &Path, max_per_connection: usize, max_queued: usize, run: impl Fn(&str, &Path) -> Result<RunResult, String> + Send + Sync + 'static) -> Arc<Jobs> {
        Jobs::new(Arc::new(Fake(run)), temp.into(), max_per_connection, max_queued, Box::new(|_| {}))
    }

    /// Runs one job per message sent.
    fn gated() -> (mpsc::Sender<()>, impl Fn(&str, &Path) -> Result<RunResult, String> + Send + Sync + 'static) {
        let (open, gate) = mpsc::channel();
        let gate = Mutex::new(gate);
        (open, move |_: &str, _: &Path| {
            let _ = gate.lock().unwrap().recv_timeout(DEADLINE);
            exit(0, "")
        })
    }

    fn connect() -> (Arc<Connection>, UnboundedReceiver<String>) {
        Connection::new(ORIGIN.into(), true)
    }

    fn submit(jobs: &Jobs, conn: &Arc<Connection>) -> Result<Uuid, RpcError> {
        jobs.submit("HP", PDF, PrintOptions::default(), conn)
    }

    fn wait(what: &str, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < DEADLINE, "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Params of the next job event.
    fn event(receiver: &mut UnboundedReceiver<String>) -> Value {
        let mut text = None;
        wait("no event", || {
            text = receiver.try_recv().ok();
            text.is_some()
        });
        let mut message: Value = serde_json::from_str(&text.unwrap()).unwrap();
        assert_eq!(message["method"], "job.statusChanged");
        message["params"].take()
    }

    fn assert_events(receiver: &mut UnboundedReceiver<String>, id: Uuid, end: Value) {
        let id = id.to_string();
        assert_eq!(event(receiver), json!({ "jobId": id, "status": "Submitted" }));
        assert_eq!(event(receiver), json!({ "jobId": id, "status": "Printing" }));
        let mut expected = json!({ "jobId": id });
        expected.as_object_mut().unwrap().extend(end.as_object().unwrap().clone());
        assert_eq!(event(receiver), expected);
    }

    fn is_empty(dir: &Path) -> bool {
        fs::read_dir(dir).unwrap().next().is_none()
    }

    #[test]
    fn every_outcome_sends_its_events_and_deletes_the_pdf() {
        let temp = tempfile::tempdir().unwrap();
        // Also checks that the queue goes on after an error and a panic.
        let jobs = jobs(temp.path(), 5, 100, |printer, pdf| {
            assert_eq!(fs::read(pdf).unwrap(), PDF);
            let name = pdf.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with("printagent-") && name.ends_with(".pdf"), "the startup cleanup would miss {name}");
            match printer {
                "ok" => exit(0, " \r\n"),
                "stderr" => exit(0, "spool \x07error"),
                "code" => exit(2, ""),
                "error" => Err("no engine".into()),
                _ => panic!("runner"),
            }
        });
        let (conn, mut events) = connect();
        for (printer, status, error) in [
            ("stderr", JobStatus::Failed, Some("spool error")),
            ("code", JobStatus::Failed, Some("SumatraPDF exited with code 2")),
            ("error", JobStatus::Failed, Some("no engine")),
            ("panic", JobStatus::Failed, Some("Print job failed")),
            ("ok", JobStatus::Completed, None),
        ] {
            let id = jobs.submit(printer, PDF, PrintOptions::default(), &conn).unwrap();
            let end = error.map_or(json!({ "status": "Completed" }), |e| json!({ "status": "Failed", "error": e }));
            assert_events(&mut events, id, end);
            assert_eq!(jobs.status(&id), Some((status, error.map(String::from))));
            assert!(is_empty(temp.path()), "{printer}");
            assert_eq!(conn.active_jobs.load(Ordering::SeqCst), 0);
            assert!(!jobs.has_active());
        }
        assert_eq!(jobs.status(&Uuid::new_v4()), None);
    }

    #[test]
    fn payload_that_is_not_a_pdf_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let jobs = jobs(temp.path(), 5, 100, |_, _| exit(0, ""));
        let (conn, mut events) = connect();
        for pdf in [&b""[..], b"%PDF", b"\0\x01\x02\x03\x04\x05"] {
            let error = jobs.submit("HP", pdf, PrintOptions::default(), &conn).unwrap_err();
            assert_eq!(error, RpcError::invalid_params("PdfDecodeFailed: payload is not a valid PDF."));
        }
        assert!(events.try_recv().is_err());
        assert!(jobs.recent().is_empty());
        assert_eq!(conn.active_jobs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn sixth_active_job_of_a_connection_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (open, run) = gated();
        let jobs = jobs(temp.path(), 5, 100, run);
        let ((a, mut from_a), (b, mut from_b)) = (connect(), connect());
        assert!(!jobs.has_active());
        let first = submit(&jobs, &a).unwrap();
        // Sent before submit returns
        assert_eq!(serde_json::from_str::<Value>(&from_a.try_recv().unwrap()).unwrap()["params"]["status"], "Submitted");
        assert!(jobs.has_active());
        for _ in 0..4 {
            submit(&jobs, &a).unwrap();
        }
        let error = submit(&jobs, &a).unwrap_err();
        assert_eq!(error, RpcError::new(codes::RATE_LIMITED, "Too many concurrent print jobs for this connection."));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 5);

        let other = submit(&jobs, &b).unwrap();
        wait("the first job prints", || jobs.status(&first).unwrap().0 == JobStatus::Printing);
        assert!(jobs.has_active());
        open.send(()).unwrap();
        wait("the first job ends", || jobs.status(&first).unwrap().0 == JobStatus::Completed);
        submit(&jobs, &a).unwrap();

        for _ in 0..6 {
            open.send(()).unwrap();
        }
        wait("the queue drains", || !jobs.has_active());
        assert_events(&mut from_b, other, json!({ "status": "Completed" }));
        assert!(from_b.try_recv().is_err());
        while let Ok(text) = from_a.try_recv() {
            assert!(!text.contains(&other.to_string()));
        }
    }

    #[test]
    fn full_queue_makes_submit_wait() {
        let temp = tempfile::tempdir().unwrap();
        let (open, run) = gated();
        let jobs = jobs(temp.path(), 5, 1, run);
        let (conn, mut events) = connect();
        let first = submit(&jobs, &conn).unwrap();
        wait("the first job prints", || jobs.status(&first).unwrap().0 == JobStatus::Printing);
        submit(&jobs, &conn).unwrap();
        while events.try_recv().is_ok() {}
        let (sent, returned) = mpsc::channel();
        let third = {
            let (jobs, conn) = (jobs.clone(), conn.clone());
            thread::spawn(move || sent.send(submit(&jobs, &conn).unwrap()))
        };
        assert_eq!(event(&mut events)["status"], "Submitted");
        assert!(returned.recv_timeout(Duration::from_millis(50)).is_err());
        for _ in 0..3 {
            open.send(()).unwrap();
        }
        returned.recv_timeout(DEADLINE).unwrap();
        third.join().unwrap().unwrap();
        wait("the queue drains", || !jobs.has_active());
    }

    #[test]
    fn discard_deletes_the_pdfs_of_the_jobs_that_did_not_end() {
        let temp = tempfile::tempdir().unwrap();
        let (open, run) = gated();
        let jobs = jobs(temp.path(), 5, 100, run);
        let (conn, _events) = connect();
        for _ in 0..3 {
            submit(&jobs, &conn).unwrap();
        }
        assert!(!is_empty(temp.path()));
        jobs.discard();
        assert!(is_empty(temp.path()));
        for _ in 0..3 {
            open.send(()).unwrap();
        }
        wait("the queue drains", || !jobs.has_active());
    }

    #[test]
    fn failed_temp_write_frees_the_slot() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        let jobs = jobs(&file, 1, 100, |_, _| exit(0, ""));
        let (conn, mut events) = connect();
        for _ in 0..2 {
            assert_eq!(submit(&jobs, &conn).unwrap_err(), RpcError::new(codes::INTERNAL_ERROR, "Internal error"));
        }
        assert!(events.try_recv().is_err());
        assert!(!jobs.has_active());
    }

    #[test]
    fn closed_connection_does_not_stop_its_jobs() {
        let temp = tempfile::tempdir().unwrap();
        let jobs = jobs(temp.path(), 5, 100, |_, _| exit(0, ""));
        let (conn, events) = connect();
        drop(events);
        let id = submit(&jobs, &conn).unwrap();
        wait("the job ends", || jobs.status(&id).unwrap().0 == JobStatus::Completed);
    }

    #[test]
    fn keeps_the_last_200_finished_jobs_and_every_active_one() {
        let temp = tempfile::tempdir().unwrap();
        let (open, run) = gated();
        let jobs = jobs(temp.path(), 1000, 1000, run);
        let (conn, _events) = connect();
        let ids: Vec<_> = (0..203).map(|_| submit(&jobs, &conn).unwrap()).collect();
        for _ in 0..201 {
            open.send(()).unwrap();
        }
        wait("201 jobs end", || jobs.status(&ids[201]).unwrap().0 == JobStatus::Printing);
        assert_eq!(jobs.status(&ids[0]), None);
        assert_eq!(jobs.status(&ids[1]), Some((JobStatus::Completed, None)));
        assert_eq!(jobs.status(&ids[202]), Some((JobStatus::Submitted, None)));
        let recent: Vec<_> = jobs.recent().iter().map(|job| job.id).collect();
        assert_eq!(recent, ids.iter().rev().take(50).copied().collect::<Vec<_>>());
    }

    #[test]
    fn changed_gets_every_status_without_a_lock() {
        let temp = tempfile::tempdir().unwrap();
        let owner = Arc::new(OnceLock::<Arc<Jobs>>::new());
        let (sent, records) = mpsc::channel();
        let changed = {
            let owner = owner.clone();
            move |record: &JobRecord| {
                // Would deadlock if the queue were locked.
                assert_eq!(owner.get().unwrap().status(&record.id).unwrap().0, record.status);
                sent.send(record.clone()).unwrap();
            }
        };
        let jobs = Jobs::new(Arc::new(Fake(|_: &str, _: &Path| exit(1, "spool error"))), temp.path().into(), 5, 100, Box::new(changed));
        assert!(owner.set(jobs.clone()).is_ok());
        let (conn, _events) = connect();
        let id = submit(&jobs, &conn).unwrap();
        for (status, error) in [(JobStatus::Submitted, None), (JobStatus::Printing, None), (JobStatus::Failed, Some("spool error"))] {
            let record = records.recv_timeout(DEADLINE).unwrap();
            assert_eq!((record.id, record.origin.as_str(), record.printer.as_str()), (id, ORIGIN, "HP"));
            assert_eq!((record.status, record.error.as_deref()), (status, error));
        }
    }

    #[test]
    fn panic_in_changed_does_not_stop_the_queue() {
        let temp = tempfile::tempdir().unwrap();
        let jobs = Jobs::new(Arc::new(Fake(|_: &str, _: &Path| exit(0, ""))), temp.path().into(), 5, 100, Box::new(|_| panic!("changed")));
        let (conn, mut events) = connect();
        for _ in 0..2 {
            let id = submit(&jobs, &conn).unwrap();
            assert_events(&mut events, id, json!({ "status": "Completed" }));
        }
    }

    #[test]
    fn errors_are_cleaned_and_cut() {
        assert_eq!(sanitize_error("fail at \x07 C:\\path \x1b-- end\r\n").unwrap(), "fail at  C:\\path -- end");
        assert_eq!(sanitize_error(&"é".repeat(1024)).unwrap(), "é".repeat(256));
        assert_eq!(sanitize_error(""), None);
        assert_eq!(sanitize_error("  \x07 "), None);
    }
}
