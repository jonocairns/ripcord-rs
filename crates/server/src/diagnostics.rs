use std::{
    cell::Cell,
    sync::Mutex,
    time::{Duration, Instant},
};

use ripcord_protocol::diagnostics::{BATCH_SIZE, Batch, MAX_BYTES, Reason, Stage, Trace, now_ms};
use tracing::field::{Field, Visit};

use crate::{gateway::Session, state::AppState};

// Preserve the public API error while recording a more specific internal cause.
tokio::task_local! {
    pub static CAUSE: Cell<Option<Reason>>;
}

pub fn cause(reason: Reason) {
    let _ = CAUSE.try_with(|cause| cause.set(Some(reason)));
}

pub fn username(identity: &str) -> Option<&str> {
    // Legacy accounts can contain URLs, email addresses and free text.
    (!identity.is_empty()
        && identity.len() <= 64
        && identity
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-')))
    .then_some(identity)
}

pub async fn receive(
    state: &AppState,
    session: &Session,
    name: Option<&str>,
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
        dropped(Reason::RateLimited);
        return Ok(());
    }
    if text.len() > MAX_BYTES {
        dropped(Reason::TooLarge);
        return Ok(());
    }
    let Ok(batch) = serde_json::from_str::<Batch>(text) else {
        dropped(Reason::Malformed);
        return Ok(());
    };
    if !(1..=BATCH_SIZE).contains(&batch.events.len()) {
        dropped(Reason::TooLarge);
        return Ok(());
    }
    let now = now_ms();
    if let Err(reason) = batch.events.iter().try_for_each(|e| e.validate_client(now)) {
        dropped(reason);
        return Ok(());
    }
    let version = session
        .token_version
        .load(std::sync::atomic::Ordering::SeqCst);
    if crate::gateway::check_account(state, session.user_id, version).await? {
        dropped(Reason::Forbidden);
        return Ok(());
    }
    for event in batch.events {
        event.write(false, name, None);
    }
    Ok(())
}

// No peer-controlled keys. Emit the first drop immediately, then one count
// per reason per window, even if the offending connection goes away.
fn dropped(reason: Reason) {
    static DROPS: Mutex<Vec<(Reason, u16)>> = Mutex::new(Vec::new());
    let mut drops = DROPS.lock().unwrap();
    if let Some((_, count)) = drops.iter_mut().find(|(r, _)| *r == reason) {
        *count = count.saturating_add(1);
        return;
    }
    drops.push((reason, 0));
    let emit = move |count| {
        let mut event =
            Trace::new("diagnostics.drop", None, None).record(Stage::Deliver, reason, 0);
        event.count = count;
        event.write(true, None, None);
    };
    emit(1);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let mut drops = DROPS.lock().unwrap();
        let index = drops.iter().position(|(r, _)| *r == reason).unwrap();
        let (_, count) = drops.swap_remove(index);
        if count > 0 {
            emit(count);
        }
    });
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
