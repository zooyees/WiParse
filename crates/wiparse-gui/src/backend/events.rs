use crossbeam_channel::{bounded, Receiver, Sender};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct EventBus {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    epoch: std::sync::OnceLock<uuid::Uuid>,
    seq: AtomicU64,
    subscribers: Mutex<Vec<Subscriber>>,
    history: Mutex<History>,
}

const MAX_SUBSCRIBERS: usize = 32;
const SUBSCRIBER_CAPACITY: usize = 1024;
const HISTORY_CAPACITY: usize = 512;

const HISTORY_BYTES: usize = 8 * 1024 * 1024;
const SUBSCRIBER_BYTES: usize = 12 * 1024 * 1024;

#[derive(Default)]
struct History {
    bytes: usize,
    entries: VecDeque<(u64, Arc<str>)>,
}

struct Subscriber {
    tx: Sender<EventLine>,
    pending: Arc<AtomicUsize>,
}

// Count a line through the HTTP write, including a stalled socket. Queue
// rejection, disconnect and normal delivery all release the same reservation.
#[derive(Debug)]
pub struct EventLine {
    text: Arc<str>,
    pending: Arc<AtomicUsize>,
}
impl Drop for EventLine {
    fn drop(&mut self) { self.pending.fetch_sub(self.text.len(), Ordering::Relaxed); }
}
impl std::ops::Deref for EventLine {
    type Target = str;
    fn deref(&self) -> &str { &self.text }
}
impl std::fmt::Display for EventLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.text) }
}
impl Subscriber {
    fn enqueue(&self, text: Arc<str>) -> bool {
        // Only one publisher can enqueue at a time under the subscribers lock.
        if text.len() > SUBSCRIBER_BYTES.saturating_sub(self.pending.load(Ordering::Relaxed)) {
            return false;
        }
        self.pending.fetch_add(text.len(), Ordering::Relaxed);
        self.tx.try_send(EventLine { text, pending: self.pending.clone() }).is_ok()
    }
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, event_type: &str, data: Value, session_id: Option<String>) {
        self.publish_payload(event_type, data, session_id);
    }

    pub(crate) fn publish_payload(&self, event_type: &str, data: impl serde::Serialize, session_id: Option<String>) {
        // A publish and the subscribe replay cut must be ordered together.
        let Ok(mut subs) = self.inner.subscribers.lock() else {
            return;
        };
        let seq = self.inner.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let envelope = EventEnvelope {
            event_type: event_type.into(),
            seq,
            ts: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            session_id,
            data,
        };
        let line = match serde_json::to_string(&envelope) {
            Ok(s) => Arc::<str>::from(s),
            Err(_) => return,
        };
        if let Ok(mut history) = self.inner.history.lock() {
            // An over-budget entry retains only its sequence as a replay gap.
            let stored: Arc<str> = if line.len() > HISTORY_BYTES { "".into() } else { line.clone() };
            history.bytes += stored.len();
            history.entries.push_back((seq, stored));
            while history.entries.len() > HISTORY_CAPACITY || history.bytes > HISTORY_BYTES {
                if let Some((_, old)) = history.entries.pop_front() { history.bytes -= old.len(); }
            }
        }
        subs.retain(|sub| sub.enqueue(line.clone()));
    }

    pub fn subscribe(&self, since_seq: u64) -> Result<Receiver<EventLine>, &'static str> {
        let (tx, rx) = bounded(SUBSCRIBER_CAPACITY);
        let subscriber = Subscriber { tx, pending: Arc::default() };
        if let Ok(mut subs) = self.inner.subscribers.lock() {
            if subs.len() >= MAX_SUBSCRIBERS {
                return Err("too many event subscribers");
            }
            // greet with current seq so clients can sync
            let seq = self.inner.seq.load(Ordering::SeqCst);
            let (oldest, mut replay): (Option<u64>, Vec<Arc<str>>) = self
                .inner
                .history
                .lock()
                .ok()
                .map(|h| {
                    (
                        h.entries.front().map(|x| x.0),
                        h.entries.iter()
                            .filter(|(n, _)| *n > since_seq)
                            .map(|(_, s)| s.clone())
                            .collect(),
                    )
                })
                .unwrap_or_default();
            let dropped = replay.iter().any(|line| line.is_empty());
            replay.retain(|line| !line.is_empty());
            let gap = dropped ||
                since_seq > 0 && oldest.is_some_and(|first| since_seq.saturating_add(1) < first);
            let hello = json!({
                "type": "subscribed",
                "seq": seq,
                "ts": chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "data": { "since_seq": since_seq, "replayed": replay.len(), "gap": gap, "oldest_seq": oldest }
            });
            if !subscriber.enqueue(hello.to_string().into()) { return Err("subscription unavailable"); }
            for line in replay {
                if !subscriber.enqueue(line) { return Err("replay too large"); }
            }
            subs.push(subscriber);
            return Ok(rx);
        }
        Err("event bus unavailable")
    }

    /// Copy only the requested slice. Parsing outside the lock keeps RX responsive.
    pub(super) fn page(&self, p: &Value) -> Result<Value, &'static str> {
        let epoch = self.inner.epoch.get_or_init(uuid::Uuid::new_v4).to_string();
        if p.get("epoch")
            .is_some_and(|v| v.as_str() != Some(epoch.as_str()))
        {
            return Err("EVENTS.SESSION_CHANGED: restart with since_seq=0");
        }
        let since = p["since_seq"].as_u64().unwrap_or(0);
        let limit = p["limit"].as_u64().unwrap_or(32);
        if !(1..=128).contains(&limit)
            || !p.as_object().is_some_and(|o| {
                o.iter().all(|(k, v)| {
                    k == "epoch" || matches!(k.as_str(), "since_seq" | "limit") && v.is_u64()
                })
            })
        {
            return Err("EVENTS.INVALID_PAGE");
        }
        let h = self
            .inner
            .history
            .lock()
            .map_err(|_| "EVENTS.UNAVAILABLE")?;
        let newest = h.entries.back().map_or(0, |e| e.0);
        if since > newest {
            return Err("EVENTS.SEQUENCE_RESET: restart with since_seq=0");
        }
        let oldest = h.entries.front().map(|e| e.0);
        let mut budget = 512 * 1024;
        let mut next = since;
        let mut lines = Vec::new();
        let mut omitted = Vec::new();
        for (seq, s) in h.entries
            .iter()
            .filter(|(seq, _)| *seq > since)
            .take(limit as usize)
        {
            if s.is_empty() || s.len() > 512 * 1024 {
                omitted.push(*seq);
            } else if s.len() > budget {
                break;
            } else {
                budget -= s.len();
                lines.push(s.clone());
            }
            next = *seq;
        }
        drop(h);
        let events = lines
            .iter()
            .map(|s| serde_json::from_str::<Value>(s))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "EVENTS.BAD_RECORD")?;
        Ok(
            json!({"epoch":epoch,"events":events,"next_seq":next,"oldest_seq":oldest,"latest_seq":newest,
            "has_more":next<newest,"oversized_sequences":omitted,
            "gap":!omitted.is_empty()||oldest.is_some_and(|s|since.saturating_add(1)<s)}),
        )
    }

    pub fn next_seq(&self) -> u64 {
        self.inner.seq.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
struct EventEnvelope<T> {
    #[serde(rename = "type")]
    pub event_type: String,
    pub seq: u64,
    pub ts: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub data: T,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_events_after_requested_sequence() {
        let bus = EventBus::new();
        bus.publish("one", json!({}), None);
        bus.publish("two", json!({}), None);

        let rx = bus.subscribe(1).expect("subscribe");
        let hello: Value = serde_json::from_str(&rx.recv().expect("hello")).expect("json");
        assert_eq!(hello["data"]["gap"], false);
        assert_eq!(hello["data"]["replayed"], 1);
        let replay: Value = serde_json::from_str(&rx.recv().expect("replay")).expect("json");
        assert_eq!(replay["type"], "two");
        assert_eq!(replay["seq"], 2);
    }

    #[test]
    fn reports_gap_when_requested_history_was_evicted() {
        let bus = EventBus::new();
        for n in 0..(HISTORY_CAPACITY + 2) {
            bus.publish("sample", json!({ "n": n }), None);
        }

        let rx = bus.subscribe(1).expect("subscribe");
        let hello: Value = serde_json::from_str(&rx.recv().expect("hello")).expect("json");
        assert_eq!(hello["data"]["gap"], true);
        assert_eq!(hello["data"]["oldest_seq"], 3);
        assert_eq!(hello["data"]["replayed"], HISTORY_CAPACITY);
    }

    #[test]
    fn enforces_subscriber_limit() {
        let bus = EventBus::new();
        let subscribers: Vec<_> = (0..MAX_SUBSCRIBERS)
            .map(|_| bus.subscribe(0).expect("within limit"))
            .collect();
        assert!(bus.subscribe(0).is_err());
        drop(subscribers);
    }
}

#[test]
fn mcp_event_cursor_replays_without_loss_or_duplicates() {
    let bus = EventBus::new();
    for i in 0..520 {
        bus.publish("offline", json!(i), None);
    }
    let first = bus.page(&json!({"limit":2})).unwrap();
    assert_eq!(first["gap"], true);
    assert!(EventBus::new()
        .page(&json!({"epoch":first["epoch"]}))
        .is_err());
    assert_eq!(first["next_seq"], 10);
    let next = bus.page(&json!({"since_seq":10})).unwrap();
    assert_eq!(next["events"][0]["seq"], 11);
    assert_eq!(next["gap"], false);
    assert!(bus.page(&json!({"limit":0})).is_err());
    assert!(bus.page(&json!({"since_seq":521})).is_err());
}

#[test]
fn scope_preview_slow_readers_share_lines_and_hit_byte_limits() {
    let bus = EventBus::new();
    let slow = bus.subscribe(0).unwrap();
    let fast = bus.subscribe(0).unwrap();
    slow.recv().unwrap();
    fast.recv().unwrap();
    let payload = "x".repeat(470_000);
    for i in 1..=40 {
        bus.publish("wave", json!(payload), None);
        let current = fast.recv().unwrap();
        if i == 1 {
            let other = slow.recv().unwrap();
            assert!(Arc::ptr_eq(&current.text, &other.text));
        }
    }
    let page = bus.page(&json!({"since_seq":1})).unwrap();
    assert_eq!(page["gap"], true);
    assert_eq!(page["latest_seq"], 40);
    let n = slow.len();
    assert!(n > 0 && n < 38);
    assert_eq!(slow.try_iter().count(), n);
    assert!(matches!(slow.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected)));
    let h = bus.inner.history.lock().unwrap();
    assert!(h.bytes <= HISTORY_BYTES && h.entries.len() < 40);
    println!("history_bytes={} retained={} slow_queued={} fast=40", h.bytes, h.entries.len(), n);
}

#[test]
fn scope_preview_oversized_event_keeps_sequence_and_gap() {
    let bus = EventBus::new();
    bus.publish("oversize", json!("x".repeat(HISTORY_BYTES)), None);
    bus.publish("serial", json!(123), None);
    let page = bus.page(&json!({})).unwrap();
    assert_eq!(page["oversized_sequences"], json!([1]));
    assert_eq!(page["events"][0]["seq"], 2);
    assert_eq!(page["next_seq"], 2);
    let rx = bus.subscribe(0).unwrap();
    let hello: Value = serde_json::from_str(&rx.recv().unwrap()).unwrap();
    assert_eq!(hello["data"]["gap"], true);
    assert_eq!(hello["data"]["replayed"], 1);
}
