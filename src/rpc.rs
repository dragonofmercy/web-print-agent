use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use base64::Engine;
use base64::alphabet;
use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::conn::Connection;
use crate::error::{RpcError, codes};
use crate::jobs::Jobs;
use crate::pairing::{Decision, Pairing};
use crate::printers::Printers;
use crate::sumatra::{Duplex, Orientation, PrintOptions, Scale};

/// The JSON-RPC methods of the agent.
pub struct Rpc {
    pub pairing: Pairing,
    pub printers: Arc<dyn Printers>,
    pub jobs: Arc<Jobs>,
    pub max_pdf_bytes: usize,
}

/// Raw values, to echo the id unchanged.
#[derive(Default)]
struct Request<'a> {
    id: Option<&'a RawValue>,
    method: Option<&'a RawValue>,
    params: Option<&'a RawValue>,
}

/// Not derived: that also accepts an array and refuses a duplicate key, where the last one has always won. The other keys are
/// skipped without being stored, because any site can send 20 MiB of them before it is authorized.
impl<'de> Deserialize<'de> for Request<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Key {
            Id,
            Method,
            Params,
            #[serde(other)]
            Other,
        }

        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = Request<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut request = Request::default();
                while let Some(key) = map.next_key()? {
                    match key {
                        Key::Id => request.id = Some(map.next_value()?),
                        Key::Method => request.method = Some(map.next_value()?),
                        Key::Params => request.params = Some(map.next_value()?),
                        Key::Other => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(request)
            }
        }

        deserializer.deserialize_map(Object)
    }
}

#[derive(Serialize)]
struct Response<'a> {
    jsonrpc: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

/// As lenient as .NET about the unused bits of the last character.
const BASE64: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true));

impl Rpc {
    /// The reply to one message. Blocks, up to the prompt timeout for `agent.hello`, and never panics.
    pub fn dispatch(&self, raw: &str, conn: &Arc<Connection>) -> String {
        let request: Request = serde_json::from_str(raw).unwrap_or_default();
        let outcome = catch_unwind(AssertUnwindSafe(|| self.call(&request, conn))).unwrap_or_else(|_| {
            tracing::error!("A request from {} panicked", conn.origin);
            Err(RpcError::internal())
        });
        let (result, error) = match outcome {
            Ok(result) => (Some(result), None),
            Err(error) => (None, Some(error)),
        };
        let id = request.id.filter(|id| id.get() != "null");
        serde_json::to_string(&Response { jsonrpc: "2.0", id, result, error }).expect("strings and JSON values always serialize")
    }

    fn call(&self, request: &Request, conn: &Arc<Connection>) -> Result<Value, RpcError> {
        let invalid = || RpcError::new(codes::INVALID_REQUEST, "Invalid Request");
        let method: String = request.method.and_then(|m| serde_json::from_str(m.get()).ok()).unwrap_or_default();
        let params = || request.params.map_or(Ok(Value::Null), |p| serde_json::from_str(p.get())).map_err(|_| invalid());
        match method.as_str() {
            "" => Err(invalid()),
            "agent.hello" => self.hello(conn),
            "getLocalPrinters" => {
                self.authorize(conn)?;
                Ok(self.list_printers())
            }
            "print" => {
                self.authorize(conn)?;
                self.print(params()?, conn)
            }
            "getJobStatus" => {
                self.authorize(conn)?;
                self.job_status(&params()?)
            }
            _ => Err(RpcError::new(codes::METHOD_NOT_FOUND, format!("Method not found: {method}"))),
        }
    }

    /// Asks the store on every call: the user may have removed the site since the hello.
    fn authorize(&self, conn: &Connection) -> Result<(), RpcError> {
        if conn.paired.load(Ordering::SeqCst) && self.pairing.is_allowed(&conn.origin) { Ok(()) } else { Err(not_authorized()) }
    }

    fn hello(&self, conn: &Connection) -> Result<Value, RpcError> {
        if self.pairing.request(&conn.origin) != Decision::Approved {
            return Err(not_authorized());
        }
        // The approval could not be saved. A success here would be contradicted by every later call.
        if !self.pairing.is_allowed(&conn.origin) {
            return Err(RpcError::internal());
        }
        conn.paired.store(true, Ordering::SeqCst);
        Ok(json!({
            "agentVersion": env!("CARGO_PKG_VERSION"),
            "capabilities": ["getLocalPrinters", "print", "getJobStatus"],
            "jobEventsSupported": true,
        }))
    }

    fn list_printers(&self) -> Value {
        let printers = self.printers.list().into_iter();
        printers.map(|p| json!({ "name": p.name, "isDefault": p.is_default, "status": p.status, "paperSizes": p.paper_sizes, "bins": p.bins })).collect()
    }

    fn print(&self, mut params: Value, conn: &Arc<Connection>) -> Result<Value, RpcError> {
        if params.is_null() {
            return Err(RpcError::invalid_params("Missing params."));
        }
        let mut text = |name: &str| match params.get_mut(name).map(Value::take) {
            Some(Value::String(text)) => Ok(text),
            _ => Err(RpcError::invalid_params(format!("Missing or invalid '{name}'."))),
        };
        let printer = text("printerName")?;
        let mut pdf = text("pdfBase64")?;

        // A leading '-' or '/' would reach SumatraPDF as an option.
        if printer.is_empty() || printer.starts_with(['-', '/']) || !self.printers.exists(&printer) {
            return Err(RpcError::new(codes::PRINTER_NOT_FOUND, format!("Printer '{printer}' is not installed.")));
        }

        // .NET ignores these too.
        pdf.retain(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'));
        let pdf = BASE64.decode(pdf).map_err(|_| RpcError::invalid_params("PdfDecodeFailed: invalid base64."))?;
        if pdf.len() > self.max_pdf_bytes {
            return Err(RpcError::invalid_params(format!("PDF too large: {} > {}.", pdf.len(), self.max_pdf_bytes)));
        }

        let options = params.get("options").map_or(Ok(PrintOptions::default()), parse_options)?;
        let id = self.jobs.submit(&printer, &pdf, options, conn)?;
        Ok(json!({ "jobId": id.to_string() }))
    }

    fn job_status(&self, params: &Value) -> Result<Value, RpcError> {
        let id = params.get("jobId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("Missing or invalid 'jobId'."))?;
        let id = Uuid::parse_str(id).map_err(|_| RpcError::invalid_params("Invalid jobId format."))?;
        let (status, error) = self.jobs.status(&id).ok_or_else(|| RpcError::new(codes::JOB_NOT_FOUND, format!("Job {id} not found.")))?;
        let mut result = json!({ "status": status });
        if let Some(error) = error {
            result["error"] = error.into();
        }
        Ok(result)
    }
}

fn not_authorized() -> RpcError {
    RpcError::new(codes::ORIGIN_NOT_AUTHORIZED, "OriginNotAuthorized")
}

/// The only guard against injected print settings: the text values end up in one comma-separated argument.
fn parse_options(options: &Value) -> Result<PrintOptions, RpcError> {
    if !options.is_object() {
        return Err(RpcError::invalid_params("Invalid 'options': expected a JSON object."));
    }
    let name = |value: &str| is_name(value).then(|| value.to_owned());
    Ok(PrintOptions {
        copies: match options.get("copies") {
            None => 1,
            Some(copies) => copies.as_i64().and_then(|n| n.try_into().ok()).ok_or_else(|| RpcError::invalid_params("Invalid 'copies': expected an integer number."))?,
        },
        paper_size: parse_text(options, "paperSize", name)?,
        color: match options.get("color") {
            None => true,
            Some(color) => color.as_bool().ok_or_else(|| RpcError::invalid_params("Invalid 'color': expected a boolean."))?,
        },
        // Unlike the others, an unknown value has always been ignored.
        orientation: match options.get("orientation").and_then(Value::as_str).map(str::to_lowercase).as_deref() {
            Some("portrait") => Orientation::Portrait,
            Some("landscape") => Orientation::Landscape,
            _ => Orientation::Default,
        },
        duplex: parse_text(options, "duplex", |value| match value {
            "none" => Some(Duplex::None),
            "long" => Some(Duplex::Long),
            "short" => Some(Duplex::Short),
            _ => None,
        })?,
        bin: parse_text(options, "bin", name)?,
        pages: parse_text(options, "pages", |value| is_page_list(value).then(|| value.to_owned()))?,
        scale: parse_text(options, "scale", |value| match value {
            "fit" => Some(Scale::Fit),
            "shrink" => Some(Scale::Shrink),
            "noscale" => Some(Scale::NoScale),
            _ => None,
        })?,
    })
}

/// `None` when the option is absent.
fn parse_text<T>(options: &Value, name: &str, parse: impl Fn(&str) -> Option<T>) -> Result<Option<T>, RpcError> {
    let Some(value) = options.get(name) else { return Ok(None) };
    let value = value.as_str().ok_or_else(|| RpcError::invalid_params(format!("Invalid '{name}': expected a string.")))?;
    parse(value).map(Some).ok_or_else(|| RpcError::invalid_params(format!("Invalid '{name}' value: {value}")))
}

/// A paper size or a bin, as the driver names it. A comma would start another print setting, and SumatraPDF reads a semicolon as a comma.
fn is_name(value: &str) -> bool {
    (1..=64).contains(&value.chars().count()) && !value.starts_with('-') && !value.contains(|c: char| matches!(c, ',' | ';') || c.is_control())
}

/// `1-3,5`, with pages from 1 to 99999.
fn is_page_list(value: &str) -> bool {
    let is_page = |page: &str| page.bytes().all(|b| b.is_ascii_digit()) && page.parse().is_ok_and(|n: u32| (1..=99_999).contains(&n));
    value.len() <= 64 && value.split(',').all(|range| range.split_once('-').map_or_else(|| is_page(range), |(from, to)| is_page(from) && is_page(to)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigStore;
    use crate::pairing::{Decision, PairingUi};
    use crate::printers::{Printer, PrinterStatus};
    use crate::sumatra::{RunResult, Runner};
    use base64::prelude::BASE64_STANDARD;
    use serde_json::json;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

    const ORIGIN: &str = "https://a.example.com";
    const PDF: &[u8] = b"%PDF-1.4\n%%EOF";
    /// Only reached when a test fails.
    const DEADLINE: Duration = Duration::from_secs(30);

    #[derive(Default)]
    struct Fake {
        prompts: AtomicUsize,
        lists: AtomicUsize,
        lookups: AtomicUsize,
        refuse: AtomicBool,
    }

    impl PairingUi for Fake {
        fn prompt(&self, _: &str, _: Duration) -> Decision {
            self.prompts.fetch_add(1, Ordering::SeqCst);
            if self.refuse.load(Ordering::SeqCst) { Decision::Refused } else { Decision::Approved }
        }
    }

    impl Printers for Fake {
        fn list(&self) -> Vec<Printer> {
            self.lists.fetch_add(1, Ordering::SeqCst);
            let printer = |name: &str, is_default| Printer {
                name: name.into(),
                is_default,
                status: PrinterStatus::Idle,
                paper_sizes: vec!["A4".into()],
                bins: vec!["Tray 1".into()],
            };
            vec![printer("HP LaserJet", true), printer("Zebra", false)]
        }

        fn exists(&self, name: &str) -> bool {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            assert_ne!(name, "panic", "C:\\secret\\path.dll");
            name.eq_ignore_ascii_case("HP LaserJet")
        }
    }

    struct Recorder(Mutex<Sender<(String, Vec<u8>, PrintOptions)>>);

    impl Runner for Recorder {
        fn run(&self, printer: &str, pdf: &Path, options: &PrintOptions) -> Result<RunResult, String> {
            let _ = self.0.lock().unwrap().send((printer.into(), std::fs::read(pdf).unwrap(), options.clone()));
            Ok(RunResult { exit_code: 0, stderr: String::new() })
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Arc<ConfigStore>,
        fake: Arc<Fake>,
        printed: Receiver<(String, Vec<u8>, PrintOptions)>,
        rpc: Rpc,
        conn: Arc<Connection>,
    }

    /// `conn` is paired and its origin allowed.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::new(dir.path().join("config.json")));
        store.update(|c| c.allowed_origins.push(ORIGIN.into())).unwrap();
        let fake = Arc::new(Fake::default());
        let (sent, printed) = mpsc::channel();
        let rpc = Rpc {
            pairing: Pairing::new(store.clone(), fake.clone(), Duration::from_secs(300), Duration::from_secs(60)),
            printers: fake.clone(),
            jobs: Jobs::new(Arc::new(Recorder(Mutex::new(sent))), dir.path().join("temp"), 1000, 1000, Box::new(|_| {})),
            max_pdf_bytes: 1024,
        };
        let conn = Connection::new(ORIGIN.into(), true).0;
        Fixture { _dir: dir, store, fake, printed, rpc, conn }
    }

    impl Fixture {
        fn raw(&self, text: &str) -> Value {
            serde_json::from_str(&self.rpc.dispatch(text, &self.conn)).unwrap()
        }

        /// The result, or the code and message of the error.
        fn call(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
            let mut reply = self.raw(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string());
            assert_eq!((&reply["jsonrpc"], &reply["id"]), (&json!("2.0"), &json!(1)));
            assert!(reply.get("result").is_some() != reply.get("error").is_some(), "{reply}");
            match reply.get("error") {
                Some(error) => Err((error["code"].as_i64().unwrap(), error["message"].as_str().unwrap().into())),
                None => Ok(reply["result"].take()),
            }
        }

        fn print(&self, options: Value) -> Result<Value, (i64, String)> {
            self.call("print", json!({ "printerName": "HP LaserJet", "pdfBase64": BASE64_STANDARD.encode(PDF), "options": options }))
        }

        fn printed_options(&self) -> PrintOptions {
            self.printed.recv_timeout(DEADLINE).unwrap().2
        }
    }

    fn error<T>(code: i32, message: impl Into<String>) -> Result<T, (i64, String)> {
        Err((code.into(), message.into()))
    }

    #[test]
    fn text_that_is_not_a_request_is_invalid() {
        let f = fixture();
        let invalid = json!({ "code": -32600, "message": "Invalid Request" });
        for raw in ["", "{ not json", "[]", "42", "\"x\"", "null", "[null,1,\"agent.hello\"]", "{}", r#"{"id":null}"#, r#"{"method":"agent.hello"} x"#] {
            assert_eq!(f.raw(raw), json!({ "jsonrpc": "2.0", "error": invalid }), "{raw}");
        }
        for raw in [r#"{"id":7}"#, r#"{"id":7,"method":""}"#, r#"{"id":7,"method":null}"#, r#"{"id":7,"method":["print"]}"#] {
            assert_eq!(f.raw(raw), json!({ "jsonrpc": "2.0", "id": 7, "error": invalid }), "{raw}");
        }
        let deep = format!(r#"{{"id":7,"method":"print","params":{}{}}}"#, "[".repeat(100_000), "]".repeat(100_000));
        assert_eq!(f.raw(&deep)["error"], invalid);
    }

    #[test]
    fn id_is_echoed_unchanged_or_omitted() {
        let f = fixture();
        for id in ["1", "-3", "0", "1.50", "1e2", "12345678901234567890123", r#""abc""#, r#""\u00e9\"""#, r#""""#] {
            let reply = f.rpc.dispatch(&format!(r#"{{"id": {id} ,"method":"nope"}}"#), &f.conn);
            assert_eq!(reply, format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"Method not found: nope"}}}}"#));
        }
        for raw in [r#"{"method":"nope"}"#, r#"{"method":"nope","id":null}"#] {
            assert_eq!(f.rpc.dispatch(raw, &f.conn), r#"{"jsonrpc":"2.0","error":{"code":-32601,"message":"Method not found: nope"}}"#);
        }
    }

    #[test]
    fn unknown_keys_are_ignored_and_the_last_duplicate_wins() {
        let f = fixture();
        let raw = r#"{"x":{"id":9},"id":1,"method":"print","params":[],"\u0069d":2,"":[[]],"method":"nope","params":{},"ID":3,"Method":"print"}"#;
        assert_eq!(f.rpc.dispatch(raw, &f.conn), r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found: nope"}}"#);
        let raw = r#"{"id":1,"method":"getJobStatus","params":{"jobId":5},"params":{"jobId":"x"},"id":null}"#;
        assert_eq!(f.rpc.dispatch(raw, &f.conn), r#"{"jsonrpc":"2.0","error":{"code":-32602,"message":"Invalid jobId format."}}"#);
    }

    #[test]
    fn approval_that_cannot_be_saved_is_an_error() {
        let mut f = fixture();
        f.store.update(|c| c.allowed_origins.clear()).unwrap();
        f.conn = Connection::new(ORIGIN.into(), false).0;
        // A directory in place of the file makes every update fail.
        let config = f._dir.path().join("config.json");
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        assert_eq!(f.call("agent.hello", json!({})), error(-32603, "Internal error"));
        assert!(!f.conn.paired.load(Ordering::SeqCst));
        std::fs::remove_dir(&config).unwrap();
        assert!(f.call("agent.hello", json!({})).is_ok());
        assert!(f.call("getLocalPrinters", json!({})).is_ok());
    }

    #[test]
    fn hello_pairs_the_connection() {
        let mut f = fixture();
        f.store.update(|c| c.allowed_origins.clear()).unwrap();
        f.conn = Connection::new(ORIGIN.into(), false).0;
        for method in ["getLocalPrinters", "print", "getJobStatus"] {
            assert_eq!(f.call(method, json!({})), error(-32000, "OriginNotAuthorized"));
        }
        let expected = json!({ "agentVersion": env!("CARGO_PKG_VERSION"), "capabilities": ["getLocalPrinters", "print", "getJobStatus"], "jobEventsSupported": true });
        assert_eq!(f.call("agent.hello", json!({ "clientVersion": "0.1.5" })), Ok(expected.clone()));
        assert!(f.conn.paired.load(Ordering::SeqCst));
        assert!(f.call("getLocalPrinters", json!({})).is_ok());
        assert_eq!(f.call("agent.hello", Value::Null), Ok(expected));
        assert_eq!(f.fake.prompts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn refused_hello_does_not_pair() {
        let mut f = fixture();
        f.store.update(|c| c.allowed_origins.clear()).unwrap();
        f.fake.refuse.store(true, Ordering::SeqCst);
        f.conn = Connection::new(ORIGIN.into(), false).0;
        assert_eq!(f.call("agent.hello", json!({})), error(-32000, "OriginNotAuthorized"));
        assert!(!f.conn.paired.load(Ordering::SeqCst));
        assert_eq!(f.call("getLocalPrinters", json!({})), error(-32000, "OriginNotAuthorized"));
        assert_eq!(f.fake.lists.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn connection_opened_before_the_approval_needs_a_hello() {
        let mut f = fixture();
        f.conn = Connection::new(ORIGIN.into(), false).0;
        assert_eq!(f.call("getLocalPrinters", json!({})), error(-32000, "OriginNotAuthorized"));
    }

    #[test]
    fn removed_origin_loses_its_open_connection() {
        let f = fixture();
        assert!(f.print(json!({})).is_ok());
        f.store.update(|c| c.allowed_origins.clear()).unwrap();
        assert_eq!(f.print(json!({})), error(-32000, "OriginNotAuthorized"));
        assert_eq!(f.call("getLocalPrinters", json!({})), error(-32000, "OriginNotAuthorized"));
        assert_eq!(f.call("getJobStatus", json!({ "jobId": Uuid::new_v4().to_string() })), error(-32000, "OriginNotAuthorized"));
        assert!(f.call("agent.hello", json!({})).is_ok());
        assert_eq!(f.fake.prompts.load(Ordering::SeqCst), 1);
        assert!(f.print(json!({})).is_ok());
    }

    #[test]
    fn printers_are_listed_with_their_bins() {
        let f = fixture();
        let printer = |name, is_default| json!({ "name": name, "isDefault": is_default, "status": "Idle", "paperSizes": ["A4"], "bins": ["Tray 1"] });
        assert_eq!(f.call("getLocalPrinters", json!({})), Ok(json!([printer("HP LaserJet", true), printer("Zebra", false)])));
    }

    #[test]
    fn job_status() {
        let f = fixture();
        let id = f.print(json!({})).unwrap()["jobId"].clone();
        f.printed_options();
        let start = std::time::Instant::now();
        // No null "error" field either
        while f.call("getJobStatus", json!({ "jobId": id })) != Ok(json!({ "status": "Completed" })) {
            assert!(start.elapsed() < DEADLINE);
        }
        let unknown = Uuid::new_v4();
        assert_eq!(f.call("getJobStatus", json!({ "jobId": unknown.to_string() })), error(-32004, format!("Job {unknown} not found.")));
        assert_eq!(f.call("getJobStatus", json!({ "jobId": "x" })), error(-32602, "Invalid jobId format."));
        for params in [Value::Null, json!([]), json!([id]), json!("x"), json!({}), json!({ "jobId": 5 })] {
            assert_eq!(f.call("getJobStatus", params), error(-32602, "Missing or invalid 'jobId'."));
        }
        assert_eq!(f.raw(r#"{"id":1,"method":"getJobStatus"}"#)["error"]["code"], -32602);
    }

    #[test]
    fn print_passes_the_document_on() {
        let f = fixture();
        // The case does not matter, line breaks in the base64 neither.
        let pdf = BASE64_STANDARD.encode(PDF);
        let params = json!({ "printerName": "hp laserjet", "pdfBase64": format!("{}\r\n {}", &pdf[..6], &pdf[6..]) });
        let result = f.call("print", params).unwrap();
        assert!(Uuid::parse_str(result["jobId"].as_str().unwrap()).is_ok());
        assert_eq!(f.printed.recv_timeout(DEADLINE).unwrap(), ("hp laserjet".into(), PDF.into(), PrintOptions::default()));
        assert_eq!((f.fake.lookups.load(Ordering::SeqCst), f.fake.lists.load(Ordering::SeqCst)), (1, 0));
    }

    #[test]
    fn invalid_print_params() {
        let f = fixture();
        let pdf = BASE64_STANDARD.encode(PDF);
        for (params, message) in [
            (Value::Null, "Missing params."),
            (json!([]), "Missing or invalid 'printerName'."),
            (json!(["HP LaserJet", pdf]), "Missing or invalid 'printerName'."),
            (json!({ "pdfBase64": pdf }), "Missing or invalid 'printerName'."),
            (json!({ "printerName": 1, "pdfBase64": pdf }), "Missing or invalid 'printerName'."),
            (json!({ "printerName": "HP LaserJet" }), "Missing or invalid 'pdfBase64'."),
            (json!({ "printerName": "HP LaserJet", "pdfBase64": null }), "Missing or invalid 'pdfBase64'."),
            (json!({ "printerName": "HP LaserJet", "pdfBase64": "%%%" }), "PdfDecodeFailed: invalid base64."),
            (json!({ "printerName": "HP LaserJet", "pdfBase64": "AAECAwQF" }), "PdfDecodeFailed: payload is not a valid PDF."),
            (json!({ "printerName": "HP LaserJet", "pdfBase64": BASE64_STANDARD.encode([0; 1025]) }), "PDF too large: 1025 > 1024."),
        ] {
            assert_eq!(f.call("print", params), error(-32602, message));
        }
        assert_eq!(f.raw(r#"{"id":1,"method":"print"}"#)["error"], json!({ "code": -32602, "message": "Missing params." }));
        assert!(f.rpc.jobs.recent().is_empty());
    }

    #[test]
    fn printer_must_be_installed_and_not_look_like_a_flag() {
        let f = fixture();
        let print = |name: &str| f.call("print", json!({ "printerName": name, "pdfBase64": BASE64_STANDARD.encode(PDF) }));
        for name in ["", "-print-dialog", "--print-to-default", "/silent"] {
            assert_eq!(print(name), error(-32001, format!("Printer '{name}' is not installed.")));
        }
        assert_eq!(f.fake.lookups.load(Ordering::SeqCst), 0);
        assert_eq!(print("Bogus Printer"), error(-32001, "Printer 'Bogus Printer' is not installed."));
        assert!(f.rpc.jobs.recent().is_empty());
    }

    #[test]
    fn panic_is_an_internal_error_without_details() {
        let f = fixture();
        assert_eq!(f.call("print", json!({ "printerName": "panic", "pdfBase64": "" })), error(-32603, "Internal error"));
        assert!(f.print(json!({})).is_ok());
    }

    #[test]
    fn valid_options_are_passed_on() {
        let f = fixture();
        let pages = ["1", "99999", "1-3,5", "2-2,7-9", &format!("{}22", "1,".repeat(31))];
        let mut cases = vec![
            (json!({}), PrintOptions::default()),
            (json!({ "unknown": [] }), PrintOptions::default()),
            (json!({ "copies": 3, "color": false }), PrintOptions { copies: 3, color: false, ..Default::default() }),
            (json!({ "color": true }), PrintOptions::default()),
        ];
        for (value, orientation) in [
            (json!("portrait"), Orientation::Portrait),
            (json!("Landscape"), Orientation::Landscape),
            (json!("x"), Orientation::Default),
            (json!(5), Orientation::Default),
        ] {
            cases.push((json!({ "orientation": value }), PrintOptions { orientation, ..Default::default() }));
        }
        for (value, duplex) in [("none", Duplex::None), ("long", Duplex::Long), ("short", Duplex::Short)] {
            cases.push((json!({ "duplex": value }), PrintOptions { duplex: Some(duplex), ..Default::default() }));
        }
        for (value, scale) in [("fit", Scale::Fit), ("shrink", Scale::Shrink), ("noscale", Scale::NoScale)] {
            cases.push((json!({ "scale": value }), PrintOptions { scale: Some(scale), ..Default::default() }));
        }
        let mut names = Vec::new();
        for name in ["A4", "Letter", "A3 Extra", "US-Letter", "env_10", "Envelope #10", "B4 (JIS)", "B5 (JIS)", "Envelope DL", "No. 9", &"A".repeat(64)] {
            names.push(name.to_owned());
        }
        // What drivers really use: no-break space, accents, degree and multiplication signs, slash, quote.
        for name in ["Bac\u{a0}1", "Bac sup\u{e9}rieur", "N\u{b0} 10", "A4 210 \u{d7} 297 mm", "6 3/4\"", "A4=foo", &"\u{e9}".repeat(64)] {
            names.push(name.to_owned());
        }
        for name in &names {
            cases.push((
                json!({ "paperSize": name }),
                PrintOptions {
                    paper_size: Some(name.into()),
                    ..Default::default()
                },
            ));
            cases.push((json!({ "bin": name }), PrintOptions { bin: Some(name.into()), ..Default::default() }));
        }
        for value in pages {
            cases.push((json!({ "pages": value }), PrintOptions { pages: Some(value.into()), ..Default::default() }));
        }
        for (options, expected) in cases {
            assert!(f.print(options.clone()).is_ok(), "{options}");
            assert_eq!(f.printed_options(), expected, "{options}");
        }
    }

    #[test]
    fn invalid_options_are_refused() {
        let f = fixture();
        for options in [json!("A4"), Value::Null, json!(42), json!([])] {
            assert_eq!(f.print(options), error(-32602, "Invalid 'options': expected a JSON object."));
        }
        for value in [json!("2"), Value::Null, json!(true), json!(2.5), json!(3_000_000_000u32), json!([])] {
            assert_eq!(f.print(json!({ "copies": value })), error(-32602, "Invalid 'copies': expected an integer number."));
        }
        for value in [json!("false"), Value::Null, json!(0), json!({}), json!([])] {
            assert_eq!(f.print(json!({ "color": value })), error(-32602, "Invalid 'color': expected a boolean."));
        }
        for name in ["paperSize", "bin", "pages", "duplex", "scale"] {
            for value in [json!(5), Value::Null, json!(true), json!(["1"]), json!({})] {
                assert_eq!(f.print(json!({ name: value })), error(-32602, format!("Invalid '{name}': expected a string.")));
            }
            for value in ["", "-monochrome", "A4,2x,monochrome", "A4\nLetter", "1,monochrome", &"A".repeat(65)] {
                assert_eq!(f.print(json!({ name: value })), error(-32602, format!("Invalid '{name}' value: {value}")));
            }
        }
        for name in ["paperSize", "bin"] {
            for value in ["-", ",", "Tray;1", "1;output=C:\\a.pdf", "A4;500x", "Tray\u{a0}1,2x", "A4\t", "A4\0", "A4\u{7f}", "A4\u{85}", &"\u{e9}".repeat(65)] {
                assert_eq!(f.print(json!({ name: value })), error(-32602, format!("Invalid '{name}' value: {value}")));
            }
        }
        for name in ["pages", "duplex", "scale"] {
            for value in ["A4=foo", "A4;Letter", "../etc/passwd", "\u{e9}", "1\u{a0}"] {
                assert_eq!(f.print(json!({ name: value })), error(-32602, format!("Invalid '{name}' value: {value}")));
            }
        }
        let too_long = format!("{}1", "1,".repeat(32));
        for value in ["0", "100000", "4294967297", "1-", "-1", "1-2-3", "1,,2", ",1", "1,", "1 ,2", "+1", "1-0", "2x", "even", "\u{661}", &too_long] {
            assert_eq!(f.print(json!({ "pages": value })), error(-32602, format!("Invalid 'pages' value: {value}")));
        }
        for value in ["LONG", "simplex"] {
            assert_eq!(f.print(json!({ "duplex": value })), error(-32602, format!("Invalid 'duplex' value: {value}")));
        }
        assert!(f.rpc.jobs.recent().is_empty());
    }
}
