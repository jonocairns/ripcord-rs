use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::error::ApiError;

/// A fixed-window counter per key. Expired windows are dropped as the map
/// grows, so memory stays proportional to recently active keys.
pub struct RateLimiter {
    max: u32,
    window: Duration,
    windows: Mutex<HashMap<String, (Instant, u32)>>,
}

impl RateLimiter {
    pub fn new(max: u32, window: Duration) -> Self {
        RateLimiter {
            max,
            window,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// Spends one attempt for `key`, or returns how long until the next.
    pub fn consume(&self, key: &str) -> Result<(), Duration> {
        let now = Instant::now();
        let mut windows = self.windows.lock().expect("rate limiter lock");
        if windows.len() >= 1024 {
            windows.retain(|_, (start, _)| now.duration_since(*start) < self.window);
        }
        let (start, count) = windows.entry(key.to_string()).or_insert((now, 0));
        if now.duration_since(*start) >= self.window {
            *start = now;
            *count = 0;
        }
        if *count >= self.max {
            return Err(self.window - now.duration_since(*start));
        }
        *count += 1;
        Ok(())
    }

    pub fn check(&self, key: &str, message: &str) -> Result<(), ApiError> {
        self.consume(key)
            .map_err(|wait| ApiError::rate_limited(message, wait.as_millis() as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_each_key_separately() {
        let limiter = RateLimiter::new(2, Duration::from_secs(60));
        assert!(limiter.consume("a").is_ok());
        assert!(limiter.consume("a").is_ok());
        assert!(limiter.consume("a").is_err());
        assert!(limiter.consume("b").is_ok());
    }
}
