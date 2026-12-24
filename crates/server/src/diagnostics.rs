use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use ripcord_protocol::diagnostics::{BATCH_SIZE, Batch, MAX_BYTES, Reason, Stage, Trace};
use tracing::field::{Field, Visit};

use crate::{gateway::Session, state::AppState};

// Preserve the public API error while recording a more specific internal cause.
tokio::task_local! {
    pub static CAUSE: Cell<Option<Reason>>;
}

pub fn cause(reason: Reason) {
    let _ = CAUSE.try_with(|cause| cause.set(Some(reason)));
}

pub fn username(identity: &str) -> &str {
    // Legacy accounts can contain URLs, email addresses and free text.
    if !identity.is_empty()
        && identity.len() <= 64
        && identity
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
    {
        identity
    } else {
        ""
    }
}

pub async fn receive(
    state: &AppState,
    session: &Session,
    drops: &mut Drops<'_>,
    text: &str,
) -> Result<(), (u16, String)> {
    // The ordinary gateway already bounds the complete frame. Spend a permit
    // before parsing or rechecking credentials, including for invalid uploads.
    if state
        .limits
        .diagnostics
        .consume(&session.user_id.to_string())
        .is_err()
    {
        drops.record(Reason::RateLimited);
        return Ok(());
    }
    if text.len() > MAX_BYTES {
        drops.record(Reason::TooLarge);
        return Ok(());
    }
    let Ok(batch) = serde_json::from_str::<Batch>(text) else {
        drops.record(Reason::Malformed);
        return Ok(());
    };
    if !(1..=BATCH_SIZE).contains(&batch.events.len()) {
        drops.record(Reason::TooLarge);
        return Ok(());
    }
    if let Err(reason) = batch.events.iter().try_for_each(|e| e.validate_client()) {
        drops.record(reason);
        return Ok(());
    }
    let version = session
        .token_version
        .load(std::sync::atomic::Ordering::SeqCst);
    let check = crate::gateway::check_account(state, session.user_id, version);
    match tokio::time::timeout(Duration::from_millis(100), check).await {
        Err(_) => drops.record(Reason::Timeout),
        Ok(Err((ripcord_protocol::close::SERVER_SHUTDOWN, _))) => drops.record(Reason::Storage),
        Ok(Err(revoked)) => return Err(revoked),
        Ok(Ok(true)) => drops.record(Reason::Forbidden),
        Ok(Ok(false)) => {
            for event in batch.events {
                event.write(false, drops.name, None);
            }
        }
    }
    Ok(())
}

// One bounded set of reasons per open socket. Malformed and rate-limited
// batches have no trustworthy event count, so the unit is always batches.
pub struct Drops<'a> {
    name: Option<&'a str>,
    counts: Vec<(Reason, u16)>,
}

impl<'a> Drops<'a> {
    pub fn new(name: Option<&'a str>) -> Self {
        Self {
            name,
            counts: Vec::new(),
        }
    }

    fn record(&mut self, reason: Reason) {
        if let Some((_, count)) = self.counts.iter_mut().find(|(r, _)| *r == reason) {
            *count = count.saturating_add(1);
        } else {
            self.counts.push((reason, 0));
            self.emit(reason, 1);
        }
    }

    fn emit(&self, reason: Reason, count: u16) {
        let mut event =
            Trace::new("diagnostics.drop", None, None).record(Stage::Deliver, reason, 0);
        event.count = count;
        event.write(true, self.name, None);
    }

    pub fn flush(&mut self) {
        while let Some((reason, count)) = self.counts.pop() {
            if count > 0 {
                self.emit(reason, count);
            }
        }
    }
}

impl Drop for Drops<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// SQLx includes statement text in the very same event as the elapsed time.
/// Never route those events to the formatter, even under RUST_LOG=trace.
pub struct SlowDatabase;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for SlowDatabase {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        event.record(&mut SlowDatabase);
    }
}

impl Visit for SlowDatabase {
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
    fn record_f64(&mut self, field: &Field, seconds: f64) {
        let stage = match field.name() {
            "elapsed_secs" => Stage::Query,
            "acquired_after_secs" => Stage::Acquire,
            _ => return,
        };
        let duration = Duration::from_secs_f64(seconds);
        let trace = Trace::started("database", Instant::now() - duration);
        trace.record(stage, Reason::Slow, 0).write(true, None, None);
    }
}
