//! Observe callbacks from the worker. No logging, serialization or network
//! work on the output thread. Silence and a missing device are distinct.
use std::time::{Duration, Instant};

use ripcord_client::diagnostics::{Action, Reason, Stage};
use tokio::sync::watch;

pub(super) struct Probe {
    pub action: Action,
    start: Instant,
    subscribed: bool,
    received: bool,
    late: bool,
    done: bool,
    video: Option<watch::Receiver<()>>,
}

impl Probe {
    pub fn new(action: Action, video: Option<watch::Receiver<()>>) -> Self {
        Self {
            action,
            video,
            start: Instant::now(),
            subscribed: false,
            received: false,
            late: false,
            done: false,
        }
    }

    pub fn subscribed(&mut self) {
        if !self.subscribed && !self.done {
            self.action.stage(Stage::Subscribe, Reason::Ok);
            self.subscribed = true;
            self.start = Instant::now();
        }
    }

    pub fn failed(&mut self) {
        if !self.done {
            self.action.stage(Stage::Subscribe, Reason::SubscribeFailed);
            self.done = true;
        }
    }

    pub fn waiting(&self) -> bool {
        !self.done && (self.subscribed || self.video.is_some())
    }

    pub fn check(&mut self, audio: (bool, bool), deafened: bool) {
        if !self.waiting() {
            return;
        }
        let (received, played, first, missing) = match &self.video {
            Some(frames) => {
                let new = frames.has_changed().unwrap_or(false);
                (new, new, Stage::FirstVideo, Reason::NoVideo)
            }
            None => (audio.0, audio.1, Stage::FirstAudio, Reason::NoAudio),
        };
        if received && !self.received {
            self.action.stage(first, Reason::Ok);
            self.received = true;
            self.start = Instant::now();
        }
        if played && self.received {
            self.action.stage(Stage::Playback, Reason::Ok);
            self.done = true;
        } else if !self.late && self.start.elapsed() >= Duration::from_secs(10) {
            if !self.subscribed {
                self.action.stage(Stage::Subscribe, Reason::Timeout);
            } else if !self.received {
                self.action.stage(first, missing);
            } else if !deafened {
                self.action.stage(Stage::Playback, Reason::Timeout);
            } else {
                self.start = Instant::now();
                return;
            }
            self.late = true;
        }
    }
}

pub(super) fn result<T, E>(
    action: &Action,
    stage: Stage,
    failure: Reason,
    result: Result<T, E>,
) -> Result<T, E> {
    action.stage(stage, if result.is_ok() { Reason::Ok } else { failure });
    result
}
