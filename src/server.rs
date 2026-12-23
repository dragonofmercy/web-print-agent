use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade, close_code};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde_json::Value;
use socket2::{Domain, Socket, Type};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, copy, duplex, sink, split};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet, spawn_blocking};
use tokio::time::{MissedTickBehavior, interval_at, sleep, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls;
use tokio_rustls::rustls::crypto::{CryptoProvider, ring};
use tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer;

use crate::cert::Cert;
use crate::config::ConfigStore;
use crate::conn::Connection;
use crate::options::Options;
use crate::origin::{self, Access};
use crate::rpc::Rpc;

const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
/// Connections of one site before the user allows it, so that a page cannot take every slot without a prompt.
const UNPAIRED_LIMIT: usize = 4;
const PING_INTERVAL: Duration = Duration::from_secs(30);
/// How long a client may leave its replies unread.
const SEND_LIMIT: Duration = Duration::from_secs(30);
/// How long a client may take to close its side once the agent has closed its own.
const LINGER: Duration = Duration::from_secs(5);

/// The TLS WebSocket server. End it with `stop`: a plain drop waits for the prompts on screen.
pub struct Server {
    pub port: u16,
    shared: Arc<Shared>,
    accepting: JoinHandle<()>,
    runtime: Runtime,
}

struct Shared {
    rpc: Arc<Rpc>,
    store: Arc<ConfigStore>,
    max_message_bytes: usize,
    allow_insecure_origins: bool,
    /// One permit per WebSocket, taken before the upgrade so that simultaneous ones cannot exceed the limit.
    slots: Arc<Semaphore>,
    connections: Mutex<HashMap<u64, Arc<Connection>>>,
    stopping: watch::Sender<bool>,
}

impl Server {
    pub fn start(options: &Options, cert: &Cert, rpc: Arc<Rpc>, store: Arc<ConfigStore>) -> Result<Self, String> {
        let key = PrivatePkcs8KeyDer::from(cert.key_der.clone()).into();
        let tls = rustls::ServerConfig::builder_with_provider(crypto())
            .with_safe_default_protocol_versions()
            .and_then(|tls| tls.with_no_client_auth().with_single_cert(vec![cert.cert_der.clone().into()], key))
            .map_err(|e| format!("Could not use the certificate: {e}"))?;
        let listener = bind(&options.port_range)?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        // A dispatch may block for the whole prompt timeout. Each one holds a slot, so this many threads are always enough.
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(options.max_active_connections.max(1))
            .enable_all()
            .build()
            .map_err(|e| format!("Could not start the server: {e}"))?;
        let listener = {
            let _context = runtime.enter();
            TcpListener::from_std(listener).map_err(|e| format!("Could not start the server: {e}"))?
        };
        let shared = Arc::new(Shared {
            rpc,
            store,
            max_message_bytes: options.max_message_bytes,
            allow_insecure_origins: options.allow_insecure_origins,
            slots: Arc::new(Semaphore::new(options.max_active_connections.min(Semaphore::MAX_PERMITS))),
            connections: Mutex::default(),
            stopping: watch::Sender::new(false),
        });
        let accepting = runtime.spawn(accept(listener, TlsAcceptor::from(Arc::new(tls)), shared.clone()));
        Ok(Self { port, shared, accepting, runtime })
    }

    /// Notifies the paired connections, except those whose site was removed since.
    pub fn broadcast_to_paired(&self, method: &str, params: Value) {
        let allowed = self.shared.store.load().allowed_origins;
        for conn in self.shared.connections().values() {
            if conn.paired.load(Ordering::SeqCst) && allowed.contains(&conn.origin) {
                conn.notify(method, params.clone());
            }
        }
    }

    /// Closes the connections and returns after `limit` at most, without waiting for the prompts on screen.
    pub fn stop(self, limit: Duration) {
        self.shared.stopping.send_replace(true);
        if self.runtime.block_on(async { timeout(limit, self.accepting).await }).is_err() {
            tracing::warn!("Some connections did not close in time");
        }
        self.runtime.shutdown_background();
    }
}

/// The place of a connection, given back on drop.
struct Place {
    shared: Arc<Shared>,
    id: u64,
    _slot: OwnedSemaphorePermit,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.shared.connections().remove(&self.id);
    }
}

impl Shared {
    /// Adds the connection, unless its site has too many that the user has not allowed.
    fn register(self: &Arc<Self>, conn: &Arc<Connection>, slot: OwnedSemaphorePermit) -> Option<Place> {
        let mut connections = self.connections();
        let unpaired = |c: &&Arc<Connection>| c.origin == conn.origin && !c.paired.load(Ordering::SeqCst);
        if unpaired(&conn) && connections.values().filter(unpaired).count() >= UNPAIRED_LIMIT {
            return None;
        }
        connections.insert(conn.id, conn.clone());
        Some(Place { shared: self.clone(), id: conn.id, _slot: slot })
    }

    fn connections(&self) -> MutexGuard<'_, HashMap<u64, Arc<Connection>>> {
        crate::lock(&self.connections)
    }
}

/// Deprecated for its lack of post-quantum algorithms, which a server on the loopback address does not need.
#[allow(deprecated)]
pub(crate) fn crypto() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// The first free port of `ports`, on the loopback address only.
fn bind(ports: &[u16]) -> Result<std::net::TcpListener, String> {
    let mut error = "No port is configured.".into();
    for &port in ports {
        let listen = || {
            let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
            // Without it, Windows lets another program bind the same port and take the connections.
            socket.set_exclusive_address(true)?;
            socket.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)).into())?;
            socket.listen(128)?;
            socket.set_nonblocking(true)?;
            std::io::Result::Ok(socket.into())
        };
        match listen() {
            Ok(listener) => return Ok(listener),
            Err(e) => error = format!("Could not bind any port in the configured range: {e}"),
        }
    }
    Err(error)
}

async fn stopped(stopping: &mut watch::Receiver<bool>) {
    let _ = stopping.wait_for(|stopping| *stopping).await;
}

/// Runs until the server stops and every socket has ended.
async fn accept(listener: TcpListener, tls: TlsAcceptor, shared: Arc<Shared>) {
    let mut stopping = shared.stopping.subscribe();
    let app = Router::new().route("/", get(|| async { "PrintAgent" })).route("/ws", any(upgrade)).with_state(shared);
    let mut sockets = JoinSet::new();
    loop {
        tokio::select! {
            () = stopped(&mut stopping) => break,
            // Forgets the sockets that ended
            Some(_) = sockets.join_next() => {}
            accepted = listener.accept() => match accepted {
                Ok((tcp, _)) => {
                    sockets.spawn(serve(tcp, tls.clone(), app.clone(), stopping.clone()));
                }
                Err(e) => {
                    tracing::warn!("Could not accept a connection: {e}");
                    // The error may last, for example when the system is out of sockets.
                    sleep(Duration::from_millis(100)).await;
                }
            },
        }
    }
    drop(listener);
    while sockets.join_next().await.is_some() {}
}

/// One TCP connection, from the TLS handshake to the end of its WebSocket.
async fn serve(tcp: TcpStream, tls: TlsAcceptor, app: Router, mut stopping: watch::Receiver<bool>) {
    // Small messages must not wait for each other.
    let _ = tcp.set_nodelay(true);
    let tls = tokio::select! {
        () = stopped(&mut stopping) => return,
        handshake = timeout(HANDSHAKE_LIMIT, tls.accept(tcp)) => match handshake {
            Ok(Ok(tls)) => tls,
            Ok(Err(e)) => return tracing::debug!("TLS handshake failed: {e}"),
            Err(_) => return tracing::debug!("TLS handshake timed out"),
        },
    };
    let (http, client) = duplex(64 * 1024);
    let http = async move {
        // The timer enables the limit for reading the request headers, 30 s.
        let serving = http1::Builder::new().timer(TokioTimer::new()).serve_connection(TokioIo::new(http), TowerToHyperService::new(app)).with_upgrades();
        // The WebSocket lives on in its own task after the upgrade.
        tokio::select! {
            () = stopped(&mut stopping) => {}
            _ = serving => {}
        }
    };
    tokio::join!(http, relay(tls, client));
}

/// Copies between the TLS stream and the HTTP side. When the HTTP side ends, what the client still sends is read and dropped:
/// closing a socket with unread data resets it, and the client would lose the close frame with its code. A client that stops
/// reading is dropped, which fails the pending write of its WebSocket and frees its slot.
async fn relay(client: impl AsyncRead + AsyncWrite, http: DuplexStream) {
    let (mut from_client, mut to_client) = split(client);
    let (mut from_http, mut to_http) = split(http);
    let input = async {
        let _ = copy(&mut from_client, &mut to_http).await;
        let _ = to_http.shutdown().await;
        let _ = copy(&mut from_client, &mut sink()).await;
    };
    let output = async {
        let mut buffer = vec![0; 16 * 1024];
        while let Ok(n @ 1..) = from_http.read(&mut buffer).await {
            let sent = async {
                to_client.write_all(&buffer[..n]).await?;
                to_client.flush().await
            };
            if !matches!(timeout(SEND_LIMIT, sent).await, Ok(Ok(()))) {
                break;
            }
        }
        let _ = timeout(LINGER, to_client.shutdown()).await;
    };
    tokio::pin!(input, output);
    tokio::select! {
        () = &mut input => output.await,
        () = &mut output => {
            let _ = timeout(LINGER, input).await;
        }
    }
}

async fn upgrade(State(shared): State<Arc<Shared>>, headers: HeaderMap, ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>) -> Response {
    let Ok(ws) = ws else { return StatusCode::BAD_REQUEST.into_response() };
    let origin = headers.get(ORIGIN).and_then(|origin| origin.to_str().ok());
    let (origin, paired) = match origin::classify(origin, &shared.store, shared.allow_insecure_origins) {
        Access::Rejected => return StatusCode::FORBIDDEN.into_response(),
        Access::Unknown(origin) => (origin, false),
        Access::Allowed(origin) => (origin, true),
    };
    let Ok(slot) = shared.slots.clone().try_acquire_owned() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let (conn, outbox) = Connection::new(origin, paired);
    // Before the upgrade, like the slot.
    let Some(place) = shared.register(&conn, slot) else { return StatusCode::TOO_MANY_REQUESTS.into_response() };
    let limit = shared.max_message_bytes;
    ws.max_message_size(limit).max_frame_size(limit).on_upgrade(async move |ws| {
        exchange(ws, &shared, &conn, outbox, Arc::new(place)).await;
    })
}

/// Runs a WebSocket until one side closes it, one request at a time. One task both reads and writes, so a client that does not
/// read its replies cannot send more requests and pile up replies in memory.
async fn exchange(mut ws: WebSocket, shared: &Shared, conn: &Arc<Connection>, mut outbox: UnboundedReceiver<String>, place: Arc<Place>) {
    let mut stopping = shared.stopping.subscribe();
    let mut ping = interval_at(tokio::time::Instant::now() + PING_INTERVAL, PING_INTERVAL);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut dispatch: Option<JoinHandle<()>> = None;
    loop {
        let message = tokio::select! {
            // The outbox comes before the socket: a reply is sent before the next request is read.
            biased;
            () = stopped(&mut stopping) => return close(ws, close_code::NORMAL, "shutting down").await,
            Some(text) = outbox.recv() => Message::Text(text.into()),
            _ = ping.tick() => Message::Ping(Default::default()),
            _ = async { dispatch.as_mut().expect("checked below").await }, if dispatch.is_some() => {
                dispatch = None;
                continue;
            }
            received = ws.recv(), if dispatch.is_none() => {
                let raw = match received {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Binary(bytes))) => Utf8Bytes::from(String::from_utf8_lossy(&bytes).into_owned()),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_))) => {
                        // Sends the answer to the close frame.
                        let _ = ws.recv().await;
                        return;
                    }
                    Some(Err(e)) if is_too_big(&e) => return close(ws, close_code::SIZE, "message too big").await,
                    Some(Err(_)) | None => return,
                };
                let (rpc, conn, place) = (shared.rpc.clone(), conn.clone(), place.clone());
                dispatch = Some(spawn_blocking(move || {
                    conn.send(rpc.dispatch(&raw, &conn));
                    // Held until here even if the client is gone, or reconnecting during prompts would use up the threads.
                    drop(place);
                }));
                continue;
            }
        };
        if ws.send(message).await.is_err() {
            return;
        }
    }
}

async fn close(mut ws: WebSocket, code: u16, reason: &'static str) {
    let _ = ws.send(Message::Close(Some(CloseFrame { code, reason: reason.into() }))).await;
}

fn is_too_big(error: &axum::Error) -> bool {
    let source = std::error::Error::source(error).and_then(|e| e.downcast_ref());
    matches!(source, Some(tungstenite::Error::Capacity(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cert;
    use crate::jobs::Jobs;
    use crate::pairing::{Decision, Pairing, PairingUi};
    use crate::paths::Paths;
    use crate::printers::{Printer, Printers};
    use crate::sumatra::{PrintOptions, RunResult, Runner};
    use base64::prelude::{BASE64_STANDARD, Engine};
    use futures_util::future::join_all;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::json;
    use socket2::SockRef;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread;
    use std::time::Instant;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio_rustls::TlsConnector;
    use tokio_rustls::client::TlsStream;
    use tokio_rustls::rustls::{ClientConfig, RootCertStore};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::frame::Frame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::{CloseCode, Data, OpCode};
    use tokio_tungstenite::tungstenite::{Error, Message};

    const A: &str = "https://a.example.com";
    const B: &str = "https://b.example.com";
    const MIB: usize = 1024 * 1024;
    /// Only reached when a test fails.
    const DEADLINE: Duration = Duration::from_secs(30);

    type Ws = WebSocketStream<TlsStream<TcpStream>>;

    struct NoPrinter;

    impl Printers for NoPrinter {
        fn list(&self) -> Vec<Printer> {
            Vec::new()
        }

        fn exists(&self, name: &str) -> bool {
            name == "HP"
        }
    }

    /// Prompts and prints each wait for a message.
    struct Gate<T> {
        entered: Mutex<Sender<()>>,
        answers: Mutex<Receiver<T>>,
    }

    impl<T> Gate<T> {
        fn new() -> (Self, Receiver<()>, Sender<T>) {
            let (entered, entries) = mpsc::channel();
            let (answer, answers) = mpsc::channel();
            let gate = Self {
                entered: Mutex::new(entered),
                answers: Mutex::new(answers),
            };
            (gate, entries, answer)
        }

        fn pass(&self) -> Option<T> {
            let _ = self.entered.lock().unwrap().send(());
            self.answers.lock().unwrap().recv().ok()
        }
    }

    impl PairingUi for Gate<Decision> {
        fn prompt(&self, _: &str, _: Duration) -> Decision {
            self.pass().unwrap_or(Decision::Refused)
        }
    }

    impl Runner for Gate<RunResult> {
        fn run(&self, _: &str, _: &Path, _: &PrintOptions) -> Result<RunResult, String> {
            self.pass().ok_or_else(|| "test over".into())
        }
    }

    struct Agent {
        // Dropped first, which ends the prompts that the server may still wait for.
        prompted: Receiver<()>,
        decide: Sender<Decision>,
        printed: Sender<RunResult>,
        server: Server,
        store: Arc<ConfigStore>,
        client: Client,
        _dir: tempfile::TempDir,
    }

    #[derive(Clone)]
    struct Client {
        port: u16,
        tls: TlsConnector,
    }

    /// `A` is allowed, `B` is not. The default limits are the ones of the agent.
    fn agent(change: impl FnOnce(&mut Options)) -> Agent {
        let mut options = Options { port_range: vec![0], ..Options::default() };
        change(&mut options);
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::new(dir.path().join("config.json")));
        store.update(|c| c.allowed_origins.push(A.into())).unwrap();
        let (ui, prompted, decide) = Gate::new();
        let (runner, _, printed) = Gate::new();
        let rpc = Arc::new(Rpc {
            pairing: Pairing::new(store.clone(), Arc::new(ui), Duration::ZERO, DEADLINE),
            printers: Arc::new(NoPrinter),
            jobs: Jobs::new(Arc::new(runner), dir.path().join("temp"), 5, 100, Box::new(|_| {})),
            max_pdf_bytes: options.max_message_bytes,
        });
        let cert = cert::ensure(&Paths::new(dir.path().into())).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.cert_der.clone().into()).unwrap();
        let tls = ClientConfig::builder_with_provider(crypto()).with_safe_default_protocol_versions().unwrap();
        let tls = TlsConnector::from(Arc::new(tls.with_root_certificates(roots).with_no_client_auth()));
        let server = Server::start(&options, &cert, rpc, store.clone()).unwrap();
        let client = Client { port: server.port, tls };
        Agent {
            prompted,
            decide,
            printed,
            server,
            store,
            client,
            _dir: dir,
        }
    }

    impl Client {
        async fn tls(&self) -> TlsStream<TcpStream> {
            let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await.unwrap();
            self.tls.connect("127.0.0.1".try_into().unwrap(), tcp).await.unwrap()
        }

        /// The error is the HTTP status.
        async fn open(&self, origin: Option<&str>) -> Result<Ws, u16> {
            let mut request = format!("wss://127.0.0.1:{}/ws", self.port).into_client_request().unwrap();
            if let Some(origin) = origin {
                request.headers_mut().insert("origin", origin.parse().unwrap());
            }
            match tokio_tungstenite::client_async(request, self.tls().await).await {
                Ok((socket, _)) => Ok(socket),
                Err(Error::Http(response)) => Err(response.status().as_u16()),
                Err(e) => panic!("{e}"),
            }
        }

        async fn get(&self, path: &str) -> String {
            let mut tls = self.tls().await;
            tls.write_all(format!("GET {path} HTTP/1.1\r\nHost: any.test\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut response = String::new();
            tls.read_to_string(&mut response).await.unwrap();
            response
        }

        /// Until a slot is free.
        async fn open_soon(&self, origin: &str) -> Ws {
            loop {
                match self.open(Some(origin)).await {
                    Ok(socket) => return socket,
                    Err(status) => assert!([429, 503].contains(&status), "{status}"),
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    fn run<T>(future: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async { tokio::time::timeout(DEADLINE, future).await.expect("the test hangs") })
    }

    async fn send(socket: &mut Ws, request: Value) {
        socket.send(Message::text(request.to_string())).await.unwrap();
    }

    /// The next message that is not a ping.
    async fn next(socket: &mut Ws) -> Message {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Ping(_) => {}
                message => return message,
            }
        }
    }

    async fn read(socket: &mut Ws) -> Value {
        serde_json::from_str(next(socket).await.to_text().unwrap()).unwrap()
    }

    async fn call(socket: &mut Ws, method: &str, params: Value) -> Value {
        send(socket, json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })).await;
        read(socket).await
    }

    async fn assert_closed(socket: &mut Ws, code: CloseCode, reason: &str) {
        let Message::Close(Some(frame)) = next(socket).await else { panic!("no close frame") };
        assert_eq!((frame.code, frame.reason.as_str()), (code, reason));
    }

    #[test]
    fn http_answers() {
        let agent = agent(|_| {});
        run(async {
            let root = agent.client.get("/").await;
            assert!(root.starts_with("HTTP/1.1 200 ") && root.ends_with("\r\n\r\nPrintAgent"), "{root}");
            assert!(agent.client.get("/ws").await.starts_with("HTTP/1.1 400 "));
            assert!(agent.client.get("/other").await.starts_with("HTTP/1.1 404 "));
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn only_secure_origins_can_connect() {
        let strict = agent(|_| {});
        let insecure = agent(|c| c.allow_insecure_origins = true);
        run(async {
            for origin in [None, Some(""), Some("null"), Some("http://a.example.com"), Some("file:///C:/a.html")] {
                assert_eq!(strict.client.open(origin).await.err(), Some(403), "{origin:?}");
            }
            assert!(strict.client.open(Some(B)).await.is_ok());
            assert!(insecure.client.open(Some("http://a.example.com")).await.is_ok());
            assert_eq!(insecure.client.open(None).await.err(), Some(403));
        });
        strict.server.stop(DEADLINE);
        insecure.server.stop(DEADLINE);
    }

    #[test]
    fn hello_list_and_print() {
        let agent = agent(|_| {});
        run(async {
            let mut unknown = agent.client.open(Some(B)).await.unwrap();
            assert_eq!(call(&mut unknown, "getLocalPrinters", json!({})).await["error"]["code"], -32000);
            // Normalized to A, which is allowed
            let mut socket = agent.client.open(Some("https://A.example.com:443")).await.unwrap();
            assert_eq!(call(&mut socket, "agent.hello", json!({})).await["result"]["jobEventsSupported"], true);
            assert_eq!(call(&mut socket, "getLocalPrinters", json!({})).await["result"], json!([]));

            let submitted = call(&mut socket, "print", json!({ "printerName": "HP", "pdfBase64": BASE64_STANDARD.encode("%PDF-1.4") })).await;
            let id = submitted["params"]["jobId"].clone();
            let event = |status| json!({ "jsonrpc": "2.0", "method": "job.statusChanged", "params": { "jobId": id, "status": status } });
            assert_eq!(submitted, event("Submitted"));
            // The print thread and the reply race.
            let mut others = [read(&mut socket).await, read(&mut socket).await];
            others.sort_by_key(|message| message.get("id").is_some());
            assert_eq!(others, [event("Printing"), json!({ "jsonrpc": "2.0", "id": 1, "result": { "jobId": id } })]);
            agent.printed.send(RunResult { exit_code: 0, stderr: String::new() }).unwrap();
            assert_eq!(read(&mut socket).await, event("Completed"));
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn every_message_gets_its_reply_in_order() {
        let agent = agent(|_| {});
        run(async {
            let mut socket = agent.client.open(Some(A)).await.unwrap();
            for raw in ["[]", "{ broken", r#"{"id":"x","method":"print","params":[]}"#, r#"{"id":1.5}"#] {
                socket.feed(Message::text(raw)).await.unwrap();
            }
            socket.feed(Message::binary(&br#"{"id":4,"method":"nope"}"#[..])).await.unwrap();
            socket.feed(Message::binary(&b"\xff\xfe"[..])).await.unwrap();
            socket.flush().await.unwrap();
            for (id, code) in [(Value::Null, -32600), (Value::Null, -32600), (json!("x"), -32602), (json!(1.5), -32600), (json!(4), -32601), (Value::Null, -32600)] {
                let reply = read(&mut socket).await;
                assert_eq!((&reply["id"], &reply["error"]["code"]), (&id, &json!(code)));
            }
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn client_close_is_answered() {
        let agent = agent(|_| {});
        run(async {
            let mut socket = agent.client.open(Some(A)).await.unwrap();
            socket.close(None).await.unwrap();
            assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
            assert!(socket.next().await.is_none());
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn message_of_17_mib_in_one_frame_is_handled() {
        let agent = agent(|_| {});
        run(async {
            let mut socket = agent.client.open(Some(A)).await.unwrap();
            call(&mut socket, "agent.hello", json!({})).await;
            let mut pdf = b"%PDF-1.4".to_vec();
            pdf.resize(17 * MIB / 4 * 3, 0);
            let reply = call(&mut socket, "print", json!({ "printerName": "HP", "pdfBase64": BASE64_STANDARD.encode(pdf) })).await;
            assert_eq!(reply["params"]["status"], "Submitted");
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn message_over_the_limit_closes_the_connection() {
        let agent = agent(|c| c.max_message_bytes = MIB);
        run(async {
            let mut socket = agent.client.open(Some(A)).await.unwrap();
            socket.send(Message::text("x".repeat(MIB))).await.unwrap();
            assert_eq!(read(&mut socket).await["error"]["code"], -32600);
            // Much larger than the buffers in between: the close frame must survive what the client still sends.
            socket.send(Message::text("x".repeat(8 * MIB))).await.unwrap();
            assert_closed(&mut socket, CloseCode::Size, "message too big").await;

            let mut socket = agent.client.open(Some(A)).await.unwrap();
            for (opcode, last) in [(Data::Text, false), (Data::Continue, true)] {
                let frame = Frame::message("x".repeat(MIB / 2 + 1), OpCode::Data(opcode), last);
                socket.send(Message::Frame(frame)).await.unwrap();
            }
            assert_closed(&mut socket, CloseCode::Size, "message too big").await;
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn connection_limit_holds_and_frees_itself() {
        let agent = agent(|c| c.max_active_connections = 3);
        run(async {
            let opened = join_all((0..12).map(|_| agent.client.open(Some(A)))).await;
            let (sockets, refused): (Vec<_>, Vec<_>) = opened.into_iter().partition(Result::is_ok);
            assert_eq!(sockets.len(), 3);
            assert!(refused.into_iter().all(|r| r.err() == Some(503)));
            // A refused origin does not say whether the agent is full.
            assert_eq!(agent.client.open(None).await.err(), Some(403));

            // Closed, dropped, and cut by the server
            let mut sockets: Vec<_> = sockets.into_iter().flatten().collect();
            sockets[0].close(None).await.unwrap();
            sockets[2].send(Message::text("x".repeat(20 * MIB + 1))).await.unwrap();
            drop(sockets);
            let mut again = Vec::new();
            for _ in 0..3 {
                again.push(agent.client.open_soon(A).await);
            }
            assert_eq!(agent.client.open(Some(A)).await.err(), Some(503));
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn a_site_that_is_not_allowed_gets_few_connections() {
        let agent = agent(|_| {});
        run(async {
            let opened = join_all((0..12).map(|_| agent.client.open(Some(B)))).await;
            let (sockets, refused): (Vec<_>, Vec<_>) = opened.into_iter().partition(Result::is_ok);
            assert_eq!(sockets.len(), UNPAIRED_LIMIT);
            assert!(refused.into_iter().all(|r| r.err() == Some(429)));
            // The other sites do not share its limit, and an allowed one has none.
            agent.client.open(Some("https://c.example.com")).await.unwrap();
            let allowed = join_all((0..UNPAIRED_LIMIT + 1).map(|_| agent.client.open(Some(A)))).await;
            assert!(allowed.iter().all(Result::is_ok));

            // A client that leaves during its prompt keeps its place.
            let mut sockets: Vec<_> = sockets.into_iter().flatten().collect();
            let mut prompting = sockets.pop().unwrap();
            send(&mut prompting, json!({ "id": 1, "method": "agent.hello" })).await;
            agent.prompted.recv_timeout(DEADLINE).unwrap();
            drop(prompting);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(agent.client.open(Some(B)).await.err(), Some(429));
            agent.decide.send(Decision::Refused).unwrap();
            let _again = agent.client.open_soon(B).await;
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn open_prompts_do_not_block_the_other_connections() {
        let agent = agent(|c| c.max_active_connections = 4);
        run(async {
            let mut waiting = Vec::new();
            for n in 0..3 {
                let mut socket = agent.client.open(Some(&format!("https://{n}.example.com"))).await.unwrap();
                send(&mut socket, json!({ "id": 1, "method": "agent.hello" })).await;
                agent.prompted.recv_timeout(DEADLINE).unwrap();
                waiting.push(socket);
            }
            let mut socket = agent.client.open(Some(A)).await.unwrap();
            assert!(call(&mut socket, "agent.hello", json!({})).await["result"].is_object());

            // A client that leaves during its prompt keeps its slot, or reconnecting would use up the threads.
            drop(waiting);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(agent.client.open(Some(A)).await.err(), Some(503));
            for _ in 0..3 {
                agent.decide.send(Decision::Refused).unwrap();
            }
            agent.client.open_soon(A).await;
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn broadcast_reaches_only_the_paired_connections() {
        let agent = agent(|_| {});
        run(async {
            // An allowed site is paired from the start, another one after its hello.
            let mut allowed = agent.client.open(Some(A)).await.unwrap();
            let mut unknown = agent.client.open(Some(B)).await.unwrap();
            let changed = json!({ "jsonrpc": "2.0", "method": "printers.changed", "params": {} });
            agent.server.broadcast_to_paired("printers.changed", json!({}));
            assert_eq!(read(&mut allowed).await, changed);
            // The next message is the reply, not the notification.
            assert_eq!(call(&mut unknown, "getLocalPrinters", json!({})).await["error"]["code"], -32000);

            agent.decide.send(Decision::Approved).unwrap();
            assert!(call(&mut unknown, "agent.hello", json!({})).await["result"].is_object());
            agent.server.broadcast_to_paired("printers.changed", json!({}));
            assert_eq!(read(&mut allowed).await, changed);
            assert_eq!(read(&mut unknown).await, changed);

            agent.store.update(|c| c.allowed_origins.retain(|o| o != A)).unwrap();
            agent.server.broadcast_to_paired("printers.changed", json!({}));
            assert_eq!(read(&mut unknown).await, changed);
            assert_eq!(call(&mut allowed, "getLocalPrinters", json!({})).await["error"]["code"], -32000);
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn job_events_arrive_during_a_prompt() {
        let agent = agent(|_| {});
        run(async {
            let mut socket = agent.client.open(Some(B)).await.unwrap();
            agent.decide.send(Decision::Approved).unwrap();
            assert!(call(&mut socket, "agent.hello", json!({})).await["result"].is_object());
            agent.prompted.recv_timeout(DEADLINE).unwrap();
            send(&mut socket, json!({ "id": 1, "method": "print", "params": { "printerName": "HP", "pdfBase64": BASE64_STANDARD.encode("%PDF-1.4") } })).await;
            // Submitted, Printing and the reply
            for _ in 0..3 {
                assert!(read(&mut socket).await.get("error").is_none());
            }

            agent.store.update(|c| c.allowed_origins.retain(|o| o != B)).unwrap();
            send(&mut socket, json!({ "id": 2, "method": "agent.hello" })).await;
            agent.prompted.recv_timeout(DEADLINE).unwrap();
            agent.printed.send(RunResult { exit_code: 0, stderr: String::new() }).unwrap();
            assert_eq!(read(&mut socket).await["params"]["status"], "Completed");
            agent.decide.send(Decision::Refused).unwrap();
            assert_eq!(read(&mut socket).await["error"]["code"], -32000);
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn client_that_never_reads_is_dropped() {
        // The clock is paused: it jumps ahead as soon as everything waits.
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
        runtime.block_on(async {
            let (client, _silent) = duplex(1024);
            let (mut http, relayed) = duplex(1024);
            let relay = tokio::spawn(relay(client, relayed));
            // Otherwise blocked forever, and its slot with it
            let written = timeout(Duration::from_secs(3600), http.write_all(&[0; 1024 * 1024])).await;
            assert!(written.expect("the relay goes on").is_err());
            relay.await.unwrap();
        });
    }

    #[test]
    fn stalled_handshake_does_not_block_a_second_client() {
        let agent = agent(|_| {});
        run(async {
            let _stalled = TcpStream::connect((Ipv4Addr::LOCALHOST, agent.client.port)).await.unwrap();
            assert!(agent.client.open(Some(A)).await.is_ok());
        });
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn stop_closes_the_connections_even_during_a_prompt() {
        let Agent { prompted, decide, server, client, _dir, .. } = agent(|_| {});
        run(async {
            let _stalled = TcpStream::connect((Ipv4Addr::LOCALHOST, client.port)).await.unwrap();
            let idle = client.tls().await;
            let (mut a, mut b) = (client.open(Some(A)).await.unwrap(), client.open(Some(B)).await.unwrap());
            send(&mut b, json!({ "id": 1, "method": "agent.hello" })).await;
            prompted.recv_timeout(DEADLINE).unwrap();

            let stop = thread::spawn(move || {
                let start = Instant::now();
                server.stop(DEADLINE);
                start.elapsed()
            });
            for socket in [&mut a, &mut b] {
                assert_closed(socket, CloseCode::Normal, "shutting down").await;
            }
            drop((a, b, idle));
            let elapsed = tokio::task::spawn_blocking(|| stop.join().unwrap()).await.unwrap();
            assert!(elapsed < LINGER, "{elapsed:?}");
            assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, client.port)).await.is_err());
        });
        drop(decide);
    }

    #[test]
    fn stop_does_not_wait_for_a_silent_client() {
        let agent = agent(|_| {});
        run(async {
            let _socket = agent.client.open(Some(A)).await.unwrap();
            let start = Instant::now();
            thread::scope(|scope| scope.spawn(|| agent.server.stop(Duration::from_millis(100))).join().unwrap());
            assert!(start.elapsed() < LINGER, "{:?}", start.elapsed());
        });
    }

    #[test]
    fn next_port_is_used_when_one_is_taken() {
        let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let agent = agent(|c| c.port_range = vec![port, 0]);
        assert_ne!(agent.server.port, port);
        run(async { assert!(agent.client.open(Some(A)).await.is_ok()) });

        let error = bind(&[port, agent.server.port]).err().unwrap();
        assert!(error.starts_with("Could not bind any port in the configured range"), "{error}");
        assert_eq!(bind(&[]).err().unwrap(), "No port is configured.");
        agent.server.stop(DEADLINE);
    }

    #[test]
    fn port_is_exclusive_and_local() {
        let listener = bind(&[0]).unwrap();
        assert!(SockRef::from(&listener).exclusive_address().unwrap());
        assert!(listener.local_addr().unwrap().ip().is_loopback());
    }
}
