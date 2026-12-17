//! Token-bucket speed limiter (IDM's "Speed Limiter"). One limiter can be shared across a
//! download's segments (or globally across downloads) to cap aggregate throughput.
//!
//! The byte-accounting is in [`Bucket::take`], which is pure in its time argument so it can
//! be unit-tested without sleeping; [`RateLimiter::acquire`] wraps it with a real sleep.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Internal bucket state.
struct Bucket {
    /// Refill rate in bytes/second; `0` means unlimited.
    rate: u64,
    /// Currently available tokens (bytes).
    tokens: f64,
    /// Last time tokens were refilled.
    last: Instant,
}

impl Bucket {
    /// Account for `n` bytes at time `now`, returning how long the caller must wait before
    /// sending them (zero when tokens were available). Refills based on elapsed time and a
    /// one-second burst cap, then consumes. When `n` exceeds what is available the bucket goes
    /// *negative*: the debt is carried, so the next caller waits for it too and concurrent
    /// callers queue behind each other instead of each sleeping the same short interval.
    fn take(&mut self, n: u64, now: Instant) -> Duration {
        if self.rate == 0 {
            return Duration::ZERO;
        }
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        let cap = self.rate as f64; // 1 second of burst
        self.tokens = (self.tokens + elapsed * self.rate as f64).min(cap);
        self.last = now;

        self.tokens -= n as f64;
        if self.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-self.tokens / self.rate as f64)
        }
    }
}

/// A shared speed limiter.
pub struct RateLimiter {
    bucket: Mutex<Bucket>,
}

impl RateLimiter {
    /// New limiter at `rate` bytes/second (`0` = unlimited).
    pub fn new(rate: u64) -> std::sync::Arc<RateLimiter> {
        std::sync::Arc::new(RateLimiter {
            bucket: Mutex::new(Bucket {
                rate,
                tokens: rate as f64, // start with a full second of burst
                last: Instant::now(),
            }),
        })
    }

    /// The current rate in bytes/second (`0` = unlimited).
    pub fn rate(&self) -> u64 {
        self.bucket.lock().unwrap().rate
    }

    /// Change the rate at runtime (`0` = unlimited).
    pub fn set_rate(&self, rate: u64) {
        let mut b = self.bucket.lock().unwrap();
        b.rate = rate;
        b.tokens = b.tokens.min(rate as f64);
    }

    /// Wait as long as needed to send `n` bytes without exceeding the rate.
    pub async fn acquire(&self, n: u64) {
        let wait = {
            let mut b = self.bucket.lock().unwrap();
            b.take(n, Instant::now())
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlimited_never_waits() {
        let mut b = Bucket {
            rate: 0,
            tokens: 0.0,
            last: Instant::now(),
        };
        assert_eq!(b.take(1_000_000, Instant::now()), Duration::ZERO);
    }

    #[test]
    fn waits_when_empty_then_refills() {
        let t0 = Instant::now();
        let mut b = Bucket {
            rate: 1000, // 1000 B/s
            tokens: 0.0,
            last: t0,
        };
        // No tokens yet: asking for 500 B must wait ~0.5s.
        let w = b.take(500, t0);
        assert!(
            (w.as_secs_f64() - 0.5).abs() < 1e-6,
            "expected ~0.5s, got {w:?}"
        );
        // The 500 B were let through on credit. One second later 1000 B have refilled, 500 of
        // which repay that debt — so 800 B more must wait for the missing 300 B (0.3s). (The
        // old bucket forgot the debt here, which let real traffic run at 2–9x the limit.)
        let w2 = b.take(800, t0 + Duration::from_secs(1));
        assert!((w2.as_secs_f64() - 0.3).abs() < 1e-6, "got {w2:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_callers_share_one_budget() {
        const RATE: u64 = 200_000;
        let limiter = RateLimiter::new(RATE);
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let started = Instant::now();
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let (limiter, sent) = (limiter.clone(), sent.clone());
                tokio::spawn(async move {
                    while started.elapsed() < Duration::from_millis(1000) {
                        limiter.acquire(16_384).await;
                        sent.fetch_add(16_384, std::sync::atomic::Ordering::Relaxed);
                    }
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        let secs = started.elapsed().as_secs_f64();
        let total = sent.load(std::sync::atomic::Ordering::Relaxed) as f64;
        // One second of burst plus the rate for the elapsed time, with slack for the chunk
        // each of the 8 callers is allowed to finish.
        let allowed = RATE as f64 * (1.0 + secs) + 8.0 * 16_384.0;
        assert!(
            total <= allowed,
            "sent {total} B in {secs:.2}s, allowed {allowed}"
        );
    }

    #[test]
    fn burst_capped_at_one_second() {
        let t0 = Instant::now();
        let mut b = Bucket {
            rate: 1000,
            tokens: 1000.0,
            last: t0,
        };
        // Idle 10s then ask for 5000: tokens are capped at 1000 (1s burst), so we still
        // wait for the 4000-byte shortfall ≈ 4s.
        let w = b.take(5000, t0 + Duration::from_secs(10));
        assert!((w.as_secs_f64() - 4.0).abs() < 1e-6, "got {w:?}");
    }
}
