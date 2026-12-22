use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use serde_json::{Value, json};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// One WebSocket client. Everything written to it goes through its channel, which keeps the order.
pub struct Connection {
    pub id: u64,
    pub origin: String,
    pub paired: AtomicBool,
    pub active_jobs: AtomicUsize,
    sender: UnboundedSender<String>,
}

impl Connection {
    pub fn new(origin: String, paired: bool) -> (Arc<Self>, UnboundedReceiver<String>) {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let (sender, receiver) = mpsc::unbounded_channel();
        let connection = Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            origin,
            paired: AtomicBool::new(paired),
            active_jobs: AtomicUsize::new(0),
            sender,
        };
        (Arc::new(connection), receiver)
    }

    /// Ignored once the peer is gone.
    pub fn send(&self, text: String) {
        let _ = self.sender.send(text);
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_arrive_in_order_on_their_own_connection() {
        let (a, mut from_a) = Connection::new("https://a.example.com".into(), true);
        let (b, mut from_b) = Connection::new("https://b.example.com".into(), false);
        assert_ne!(a.id, b.id);
        a.send("first".into());
        a.notify("printers.changed", json!({ "x": 1 }));
        assert_eq!(from_a.try_recv().unwrap(), "first");
        assert_eq!(serde_json::from_str::<Value>(&from_a.try_recv().unwrap()).unwrap(), json!({ "jsonrpc": "2.0", "method": "printers.changed", "params": { "x": 1 } }));
        assert!(from_b.try_recv().is_err());
    }

    #[test]
    fn closed_peer_is_ignored() {
        let (conn, receiver) = Connection::new("https://a.example.com".into(), true);
        drop(receiver);
        conn.send("lost".into());
    }
}
