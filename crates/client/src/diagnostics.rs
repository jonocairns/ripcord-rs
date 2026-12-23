//! One outbox per signed-in Client. No global sender, persistent spool, or
//! background request tasks: the existing socket drains at most one batch
//! per tick. A subsequent WebSocket pong confirms transport, not acceptance.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::Instant,
};

use ripcord_protocol::diagnostics::{BATCH_SIZE, Batch, BatchTag, Record, Trace, client_operation};
pub use ripcord_protocol::diagnostics::{Reason, Stage};

use crate::Error;

const CAPACITY: usize = 96;

#[derive(Default, Clone)]
pub(crate) struct Outbox(Arc<Mutex<Queue>>);

#[derive(Default)]
struct Queue {
    // In-memory boundary only. Neither id is a diagnostic field.
    owner: Option<(String, i64)>,
    closed: bool,
    pending: VecDeque<Queued>,
    in_flight: usize,
    full: u16,
    interrupted: u16,
}

struct Queued {
    event: Record,
    queued: Instant,
    attempts: u8,
}

impl Outbox {
    pub fn bind(&self, server: &str, account: i64) -> bool {
        let mut q = self.0.lock().unwrap();
        if q.closed
            || q.owner
                .as_ref()
                .is_some_and(|(s, a)| s != server || *a != account)
        {
            *q = Queue {
                closed: true,
                ..Default::default()
            };
            return false;
        }
        q.owner = Some((server.into(), account));
        q.in_flight = 0;
        true
    }

    pub fn close(&self) {
        *self.0.lock().unwrap() = Queue {
            closed: true,
            ..Default::default()
        };
    }

    fn push(&self, record: Record) {
        let mut q = self.0.lock().unwrap();
        if q.owner.is_none() {
            return;
        }
        if q.pending.len() == CAPACITY {
            q.full = q.full.saturating_add(1);
            if record.reason.success() {
                return;
            }
            let index = q
                .pending
                .iter()
                .enumerate()
                .skip(q.in_flight)
                .find(|(_, old)| old.event.reason.success())
                .map_or(q.in_flight, |(i, _)| i);
            q.pending.remove(index);
        }
        q.pending.push_back(Queued {
            event: record,
            queued: Instant::now(),
            attempts: 0,
        });
    }

    pub fn finish(&self, delivered: bool) {
        let mut q = self.0.lock().unwrap();
        let n = std::mem::take(&mut q.in_flight);
        if delivered {
            q.pending.drain(..n);
        } else {
            // Keep the original span IDs for one retry. Never recursively
            // enqueue a failed delivery of a drop summary.
            let before = q.pending.len();
            q.pending.retain(|e| e.attempts < 2);
            q.interrupted = q
                .interrupted
                .saturating_add((before - q.pending.len()) as u16);
        }
    }

    pub fn batch(&self) -> Option<String> {
        let mut q = self.0.lock().unwrap();
        if q.in_flight != 0 || (q.pending.is_empty() && q.interrupted == 0) {
            return None;
        }
        let before = q.pending.len();
        q.pending.retain_mut(|r| {
            r.event.age_ms = r.queued.elapsed().as_millis() as u64;
            !r.event.expired()
        });
        let expired = (before - q.pending.len()) as u16;
        let mut events = Vec::with_capacity(BATCH_SIZE);
        for (reason, count) in [
            (Reason::Expired, expired),
            (Reason::QueueFull, std::mem::take(&mut q.full)),
            (Reason::Interrupted, std::mem::take(&mut q.interrupted)),
        ] {
            if count > 0 {
                let mut summary =
                    Trace::new("diagnostics.drop", None, None).record(Stage::Deliver, reason, 0);
                summary.count = count;
                summary.write(false, None, None);
                events.push(summary);
            }
        }
        let n = (BATCH_SIZE - events.len()).min(q.pending.len());
        q.in_flight = n;
        for item in q.pending.iter_mut().take(n) {
            item.attempts += 1;
            events.push(item.event.clone());
        }
        drop(q);
        Some(
            serde_json::to_string(&Batch {
                t: BatchTag::Diagnostics,
                events,
            })
            .expect("typed diagnostics"),
        )
    }
}

/// Clone into the work belonging to this action only, e.g. a voice join's
/// admission, media connection and first playback. Never store on an account.
#[derive(Clone)]
pub struct Action(Arc<Inner>);

struct Inner {
    trace: Trace,
    outbox: Outbox,
    retries: AtomicU16,
}

impl Action {
    pub(crate) fn new(outbox: &Outbox, operation: &'static str, channel: Option<i64>) -> Self {
        let operation = match operation {
            "/login" | "/verify-2fa" | "/info" => operation,
            op if client_operation(op) => op,
            _ => "unknown",
        };
        Self(Arc::new(Inner {
            trace: Trace::new(operation, channel, None),
            outbox: outbox.clone(),
            retries: AtomicU16::new(0),
        }))
    }

    pub fn local(operation: &'static str) -> Self {
        Self::new(&Outbox::default(), operation, None)
    }

    /// Keep only the destination and channel. Each user action starts a new root.
    pub fn fresh(&self, operation: &'static str) -> Self {
        Self::new(&self.0.outbox, operation, self.0.trace.channel())
    }

    pub(crate) fn outbox(&self) -> &Outbox {
        &self.0.outbox
    }
    pub(crate) fn traceparent(&self) -> String {
        self.0.trace.traceparent()
    }

    pub fn stage(&self, stage: Stage, reason: Reason) {
        let record = self
            .0
            .trace
            .record(stage, reason, self.0.retries.load(Ordering::Relaxed));
        record.write(false, None, None);
        self.0.outbox.push(record);
    }

    pub fn retry(&self) {
        let _ = self
            .0
            .retries
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                Some(n.saturating_add(1))
            });
    }

    pub(crate) fn result<T>(&self, stage: Stage, result: &Result<T, Error>) {
        self.stage(stage, result.as_ref().err().map_or(Reason::Ok, reason));
    }
}

pub(crate) fn reason(error: &Error) -> Reason {
    match error {
        Error::Api(body) => body.code.into(),
        Error::Http(e) if e.is_timeout() => Reason::Timeout,
        Error::Http(e) if e.is_body() => Reason::Interrupted,
        Error::Http(e) => e
            .status()
            .map_or(Reason::Network, |s| Reason::http(s.as_u16())),
        Error::WebSocket(_) => Reason::ConnectionFailed,
        Error::Closed(Some(info)) => Reason::close(info.code),
        Error::Closed(None) => Reason::Closed,
        Error::Protocol(_) => Reason::Protocol,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn record(reason: Reason) -> Record {
        Trace::new("voice.join", Some(2), None).record(Stage::Permission, reason, 0)
    }

    #[test]
    fn pre_auth_and_retired_session_events_never_cross_accounts_or_servers() {
        for (server, account) in [("other", 1), ("server", 2), ("server", 1)] {
            let outbox = Outbox::default();
            outbox.push(record(Reason::Ok));
            assert!(outbox.bind("server", 1));
            assert!(outbox.batch().is_none());
            outbox.push(record(Reason::Forbidden));
            if (server, account) == ("server", 1) {
                outbox.close();
            }
            assert!(!outbox.bind(server, account));
            outbox.push(record(Reason::Closed));
            assert!(outbox.batch().is_none());
        }
    }

    #[test]
    fn slow_socket_bounds_memory_preserves_failure_and_reports_discarded_events() {
        let outbox = Outbox::default();
        assert!(outbox.bind("server", 1));
        for _ in 0..CAPACITY * 10 {
            outbox.push(record(Reason::Ok));
        }
        outbox.push(record(Reason::Forbidden));
        assert!(outbox.bind("server", 1));
        {
            let mut q = outbox.0.lock().unwrap();
            assert_eq!(q.pending.len(), CAPACITY);
            q.pending[1].queued -= Duration::from_secs(90);
        }
        let mut counts = [0usize; 4];
        while let Some(json) = outbox.batch() {
            outbox.finish(true);
            assert!(json.len() <= ripcord_protocol::diagnostics::MAX_BYTES);
            let batch: Batch = serde_json::from_str(&json).unwrap();
            assert!(batch.events.len() <= BATCH_SIZE);
            for event in batch.events {
                let i = match event.reason {
                    Reason::Ok => 0,
                    Reason::Forbidden => 1,
                    Reason::Expired => 2,
                    Reason::QueueFull => 3,
                    other => panic!("unexpected {other:?}"),
                };
                counts[i] += usize::from(event.count);
            }
        }
        assert_eq!(counts, [CAPACITY - 2, 1, 1, CAPACITY * 9 + 1]);
    }

    #[test]
    fn failures_survive_an_outage_without_using_the_client_clock() {
        let q = Outbox::default();
        q.bind("server", 1);
        q.push(record(Reason::Timeout));
        let first: serde_json::Value = serde_json::from_str(&q.batch().unwrap()).unwrap();
        assert!(q.batch().is_none());
        q.finish(false);
        q.0.lock().unwrap().pending[0].queued -= Duration::from_secs(90);
        q.bind("server", 1);
        let retry: serde_json::Value = serde_json::from_str(&q.batch().unwrap()).unwrap();
        assert_eq!(first["events"][0]["span_id"], retry["events"][0]["span_id"]);
        assert!(retry["events"][0]["age_ms"].as_u64().unwrap() >= 90_000);
        assert!(retry["events"][0].get("event_ms").is_none());
        q.finish(false);
        let drops: Batch = serde_json::from_str(&q.batch().unwrap()).unwrap();
        assert_eq!(drops.events[0].reason, Reason::Interrupted);
        assert_eq!(drops.events[0].count, 1);
        q.finish(false);
        assert!(q.batch().is_none());
    }
}
