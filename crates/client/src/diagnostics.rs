//! One outbox per signed-in Client. No global sender, persistent spool, or
//! background request tasks: the existing socket drains at most one batch
//! per tick and never waits for a telemetry acknowledgement.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
};

use ripcord_protocol::diagnostics::{
    BATCH_SIZE, Batch, BatchTag, MAX_AGE_MS, Record, Trace, client_operation, now_ms,
};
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
    pending: VecDeque<Record>,
    full: u16,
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
            if record.reason == Reason::Ok {
                return;
            }
            let index = q
                .pending
                .iter()
                .position(|old| old.reason == Reason::Ok)
                .unwrap_or(0);
            q.pending.remove(index);
        }
        q.pending.push_back(record);
    }

    pub fn batch(&self) -> Option<String> {
        let mut q = self.0.lock().unwrap();
        if q.pending.is_empty() {
            return None;
        }
        let now = now_ms();
        let before = q.pending.len();
        q.pending.retain(|r| r.event_ms.abs_diff(now) <= MAX_AGE_MS);
        let expired = (before - q.pending.len()) as u16;
        let mut events = Vec::with_capacity(BATCH_SIZE);
        for (reason, count) in [
            (Reason::Expired, expired),
            (Reason::QueueFull, std::mem::take(&mut q.full)),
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
        events.extend(q.pending.drain(..n));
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
