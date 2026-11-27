//! Token buckets by key, in memory only: the keys (IP addresses among them) are never written anywhere.

use std::collections::HashMap;
use std::time::{Duration, Instant};

struct Bucket {
    tokens: f64,
    at: Instant,
}

pub struct Limiter {
    burst: f64,
    every: Duration,
    max_keys: usize,
    buckets: HashMap<String, Bucket>,
}

impl Limiter {
    /// `burst` at once, then one more per `every`; at most `max_keys` keys are tracked.
    pub fn new(burst: u32, every: Duration, max_keys: usize) -> Limiter {
        Limiter {
            burst: f64::from(burst),
            every,
            max_keys,
            buckets: HashMap::new(),
        }
    }

    fn refill(&self, b: &Bucket, now: Instant) -> f64 {
        let gained = now.saturating_duration_since(b.at).as_secs_f64() / self.every.as_secs_f64();
        (b.tokens + gained).min(self.burst)
    }

    /// Takes one token for `key`. False when it has none, or when the table is full of keys still refilling: a flood
    /// of new keys is refused rather than allowed to grow the table.
    pub fn take(&mut self, key: &str, now: Instant) -> bool {
        if !self.buckets.contains_key(key) && self.buckets.len() >= self.max_keys {
            let full: Vec<String> = self
                .buckets
                .iter()
                .filter(|(_, b)| self.refill(b, now) >= self.burst)
                .map(|(k, _)| k.clone())
                .collect();
            for k in full {
                self.buckets.remove(&k);
            }
            if self.buckets.len() >= self.max_keys {
                return false;
            }
        }
        let burst = self.burst;
        let tokens = self.buckets.get(key).map_or(burst, |b| self.refill(b, now));
        if tokens < 1.0 {
            return false;
        }
        self.buckets.insert(
            key.to_string(),
            Bucket {
                tokens: tokens - 1.0,
                at: now,
            },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_then_refill() {
        let t = Instant::now();
        let mut l = Limiter::new(2, Duration::from_secs(10), 100);
        assert!(l.take("a", t) && l.take("a", t));
        assert!(!l.take("a", t));
        assert!(l.take("b", t), "keys are separate");
        assert!(!l.take("a", t + Duration::from_secs(9)));
        assert!(l.take("a", t + Duration::from_secs(10)));
        assert!(!l.take("a", t + Duration::from_secs(11)));
    }

    #[test]
    fn a_full_table_drops_refilled_keys_and_refuses_new_ones_otherwise() {
        let t = Instant::now();
        let mut l = Limiter::new(1, Duration::from_secs(10), 2);
        assert!(l.take("a", t) && l.take("b", t));
        assert!(!l.take("c", t), "both still refilling");
        assert!(l.take("c", t + Duration::from_secs(10)), "refilled keys make room");
        assert_eq!(l.buckets.len(), 1);
    }
}
