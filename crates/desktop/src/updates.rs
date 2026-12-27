//! One worker owns the check and download. Only the app's quit path can take
//! the verified installer, and a later check must never replace it.

mod feed;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    sync::{mpsc, watch},
    time,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Release {
    pub version: String,
    pub notes: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Status {
    Checking,
    Current,
    Downloading {
        release: Release,
        bytes: u64,
        total: Option<u64>,
    },
    Ready(Release),
    Failed(Option<Release>),
    Untrusted,
}

#[derive(Debug)]
enum Failure {
    Untrusted,
    Ordinary {
        transient: bool,
        release: Option<Release>,
    },
}

impl Failure {
    fn status(self) -> Status {
        match self {
            Self::Untrusted => Status::Untrusted,
            Self::Ordinary { release, .. } => Status::Failed(release),
        }
    }
}

pub(crate) struct Updater {
    pub status: watch::Receiver<Status>,
    publish: watch::Sender<Status>,
    requests: mpsc::Sender<()>,
    pending: Arc<Mutex<Option<feed::Pending>>>,
}

pub(crate) fn start(cx: &mut gpui::App) -> Option<Updater> {
    if !feed::enabled() {
        return None;
    }

    let (publish, status) = watch::channel(Status::Checking);
    let (requests, rx) = mpsc::channel(1);
    let pending = Arc::new(Mutex::new(None));
    let updater = Updater {
        status,
        publish: publish.clone(),
        requests,
        pending: pending.clone(),
    };
    drop(crate::net::spawn(cx, async move {
        // On /RESTART, NSIS may still be exiting as this process starts.
        #[cfg(windows)]
        tokio::spawn(async {
            time::sleep(Duration::from_secs(10)).await;
            let _ = tokio::task::spawn_blocking(|| feed::cleanup(&std::env::temp_dir())).await;
        });
        run(rx, &publish, || async {
            let download = feed::check(|release, bytes, total| {
                publish.send_replace(Status::Downloading {
                    release,
                    bytes,
                    total,
                });
            })
            .await?;
            let Some(download) = download else {
                return Ok(Status::Current);
            };
            let ready = Status::Ready(download.release.clone());
            *pending.lock().unwrap() = Some(download);
            Ok(ready)
        })
        .await;
    }));
    Some(updater)
}

impl Updater {
    pub fn check(&self) {
        if matches!(
            *self.status.borrow(),
            Status::Current | Status::Failed(_) | Status::Untrusted
        ) {
            let _ = self.requests.try_send(());
        }
    }

    pub fn install(&self, restart: bool) -> bool {
        let Some(download) = self.pending.lock().unwrap().take() else {
            return false;
        };
        match download.install(restart) {
            Ok(()) => true,
            Err(error) => {
                self.publish.send_replace(error.status());
                false
            }
        }
    }
}

async fn run<F: Future<Output = Result<Status, Failure>>>(
    mut requests: mpsc::Receiver<()>,
    publish: &watch::Sender<Status>,
    check: impl Fn() -> F,
) {
    // The first tick is immediate. After sleep, check once rather than
    // catching up on every interval missed while the machine was off.
    let mut timer = time::interval(Duration::from_hours(6));
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = timer.tick() => (),
            request = requests.recv() => if request.is_none() { return; },
        }
        if matches!(*publish.borrow(), Status::Ready(_)) {
            continue;
        }

        // Retry the whole operation. Verifying the metadata again does not
        // reset the budget for a repeatedly failing download.
        let mut delays = [15, 30, 45].into_iter();
        loop {
            publish.send_replace(Status::Checking);
            let result = check().await;
            if let Err(Failure::Ordinary {
                transient: true, ..
            }) = result
                && let Some(seconds) = delays.next()
            {
                time::sleep(Duration::from_secs(seconds)).await;
                continue;
            }
            publish.send_replace(result.unwrap_or_else(Failure::status));
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn retries_downloads_then_offers_manual_install_until_the_next_check() {
        let release = Release {
            version: "1.2.3".into(),
            notes: "New features".into(),
            url: "https://example.org/installer.exe".into(),
        };
        let (publish, mut status) = watch::channel(Status::Checking);
        let (requests, rx) = mpsc::channel(1);
        let start = time::Instant::now();
        let (attempts, mut times) = mpsc::unbounded_channel();
        let update = release.clone();
        let worker = tokio::spawn(async move {
            run(rx, &publish, || async {
                let elapsed = start.elapsed().as_secs();
                attempts.send(elapsed).unwrap();
                if elapsed >= 21600 {
                    return Ok(Status::Ready(update.clone()));
                }
                publish.send_replace(Status::Downloading {
                    release: update.clone(),
                    bytes: 5,
                    total: Some(10),
                });
                Err(Failure::Ordinary {
                    transient: true,
                    release: Some(update.clone()),
                })
            })
            .await;
        });

        for seconds in [0, 15, 45, 90] {
            assert_eq!(times.recv().await, Some(seconds));
        }
        assert_eq!(*status.borrow(), Status::Failed(Some(release.clone())));
        assert_eq!(times.recv().await, Some(21600));
        assert_eq!(*status.borrow_and_update(), Status::Ready(release));

        // Neither a manual request nor a scheduled check replaces a pending installer.
        requests.send(()).await.unwrap();
        time::sleep(Duration::from_hours(7)).await;
        assert!(!status.has_changed().unwrap());
        drop(requests);
        worker.await.unwrap();
    }
}
