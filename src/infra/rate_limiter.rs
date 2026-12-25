use redis::aio::ConnectionManager;
use redis::Script;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct RateLimiter {
    connection: Option<ConnectionManager>,
    script: Arc<Script>,
    fallback: Arc<LocalCounter>,
    limit: isize,
    window: Duration,
}

pub struct RateLimited;

const KEY: &str = "ratelimit:user:";

/// Increments the counter and sets its TTL atomically. `TTL < 0` also covers a
/// counter that was left without an expiry, so such a key heals itself.
const INCR_WITH_TTL: &str = r"
local count = redis.call('INCR', KEYS[1])
if redis.call('TTL', KEYS[1]) < 0 then
    redis.call('EXPIRE', KEYS[1], ARGV[1])
end
return count
";

impl RateLimiter {
    pub fn new(
        connection: Option<ConnectionManager>,
        limit: usize,
        window_interval: Duration,
    ) -> Self {
        Self {
            connection,
            script: Arc::new(Script::new(INCR_WITH_TTL)),
            fallback: Arc::new(LocalCounter::default()),
            limit: limit as isize,
            window: window_interval,
        }
    }

    pub async fn check(&self, user_id: u64) -> Result<(), RateLimited> {
        let count = match self.redis_hit(user_id).await {
            Some(count) => count,
            None => self.fallback.hit(user_id, self.window, Instant::now()),
        };

        if count > self.limit {
            return Err(RateLimited);
        }

        Ok(())
    }

    /// Returns `None` when Redis is absent or the call failed.
    async fn redis_hit(&self, user_id: u64) -> Option<isize> {
        let Some(mut connection) = self.connection.clone() else {
            log::warn!("redis connection is not set, using in-process rate limiter");
            return None;
        };

        self.script
            .key(format!("{KEY}{user_id}"))
            .arg(self.window.as_secs())
            .invoke_async(&mut connection)
            .await
            .inspect_err(|err| {
                log::error!(
                    "redis rate limit failed, using in-process rate limiter: {}",
                    err
                )
            })
            .ok()
    }
}

/// In-process fixed-window counter, used while Redis is unavailable.
#[derive(Default)]
struct LocalCounter {
    windows: Mutex<HashMap<u64, Window>>,
}

struct Window {
    started_at: Instant,
    count: isize,
}

impl LocalCounter {
    /// Registers a hit and returns the number of hits in the user's current window.
    fn hit(&self, user_id: u64, window: Duration, now: Instant) -> isize {
        let mut windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);

        // Dropping every expired window keeps the map limited to recently active users.
        windows.retain(|_, w| now.saturating_duration_since(w.started_at) < window);

        let entry = windows.entry(user_id).or_insert(Window {
            started_at: now,
            count: 0,
        });
        entry.count = entry.count.saturating_add(1);
        entry.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn limits_without_redis_and_shares_state_between_clones() {
        let limiter = RateLimiter::new(None, 2, WINDOW);

        assert!(limiter.check(1).await.is_ok(), "under limit");
        assert!(limiter.clone().check(1).await.is_ok(), "at limit");
        assert!(limiter.clone().check(1).await.is_err(), "over limit");
        assert!(limiter.check(2).await.is_ok(), "other user is unaffected");
    }

    #[test]
    fn window_is_fixed_and_resets_on_expiry() {
        let counter = LocalCounter::default();
        let start = Instant::now();

        assert_eq!(counter.hit(1, WINDOW, start), 1);
        let almost = start + WINDOW - Duration::from_secs(1);
        assert_eq!(counter.hit(1, WINDOW, almost), 2);
        // The second hit must not have extended the window.
        assert_eq!(counter.hit(1, WINDOW, start + WINDOW), 1);
    }

    #[test]
    fn expired_windows_are_pruned() {
        let counter = LocalCounter::default();
        let start = Instant::now();

        for user_id in 0..100 {
            counter.hit(user_id, WINDOW, start);
        }
        assert_eq!(counter.windows.lock().unwrap().len(), 100);

        counter.hit(1000, WINDOW, start + WINDOW);
        assert_eq!(counter.windows.lock().unwrap().len(), 1);
    }
}
