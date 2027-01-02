use std::num::NonZeroU32;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sw_core::{ChunkPos, ChunkRect, MortonKey, Tick};

use crate::ChunkStore;
use crate::config::StoreConfig;
use crate::error::StoreError;

/// Adds latency and an operation rate limit to every call of `inner` (S14 disk injection).
pub struct SlowStore<S> {
    inner: S,
    latency: Duration,
    bucket: Option<Mutex<TokenBucket>>,
}

struct TokenBucket {
    per_second: f64,
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(ops_per_second: NonZeroU32) -> Self {
        let per_second = f64::from(ops_per_second.get());
        Self {
            per_second,
            tokens: per_second,
            last_refill: Instant::now(),
        }
    }

    fn acquire(&mut self) {
        loop {
            let now = Instant::now();
            let refill = now.duration_since(self.last_refill).as_secs_f64() * self.per_second;
            self.tokens = (self.tokens + refill).min(self.per_second);
            self.last_refill = now;
            if self.tokens >= 1.0 {
                self.tokens -= 1.0;
                return;
            }
            let missing = 1.0 - self.tokens;
            std::thread::sleep(Duration::from_secs_f64(missing / self.per_second));
        }
    }
}

impl<S: ChunkStore> SlowStore<S> {
    pub fn new(inner: S, cfg: &StoreConfig) -> Result<Self, StoreError> {
        let latency = Duration::try_from_secs_f64(cfg.disk_latency_ms / 1000.0)
            .map_err(|e| StoreError::Config(format!("disk_latency_ms: {e}")))?;
        Ok(Self {
            inner,
            latency,
            bucket: NonZeroU32::new(cfg.disk_iops_cap).map(|cap| Mutex::new(TokenBucket::new(cap))),
        })
    }

    fn throttle(&self) {
        if let Some(bucket) = &self.bucket {
            bucket.lock().expect("token bucket poisoned").acquire();
        }
        std::thread::sleep(self.latency);
    }
}

impl<S: ChunkStore> ChunkStore for SlowStore<S> {
    fn get_at(
        &self,
        key: MortonKey,
        max_tick: Tick,
    ) -> Result<Option<(Tick, Vec<u8>)>, StoreError> {
        self.throttle();
        self.inner.get_at(key, max_tick)
    }

    fn put_batch(&self, items: &[(MortonKey, Tick, Vec<u8>)]) -> Result<(), StoreError> {
        self.throttle();
        self.inner.put_batch(items)
    }

    fn scan_rect_at(
        &self,
        rect: ChunkRect,
        max_tick: Tick,
        f: &mut dyn FnMut(ChunkPos, Tick, &[u8]),
    ) -> Result<(), StoreError> {
        self.throttle();
        self.inner.scan_rect_at(rect, max_tick, f)
    }

    fn scan_all(&self, f: &mut dyn FnMut(MortonKey, Tick, &[u8])) -> Result<(), StoreError> {
        self.throttle();
        self.inner.scan_all(f)
    }

    fn gc_before(&self, keep_from: Tick) -> Result<u64, StoreError> {
        self.throttle();
        self.inner.gc_before(keep_from)
    }

    fn put_meta(&self, name: &str, tick: Tick, bytes: &[u8]) -> Result<(), StoreError> {
        self.throttle();
        self.inner.put_meta(name, tick, bytes)
    }

    fn get_meta(&self, name: &str, tick: Tick) -> Result<Option<Vec<u8>>, StoreError> {
        self.throttle();
        self.inner.get_meta(name, tick)
    }

    fn flush(&self) -> Result<(), StoreError> {
        self.throttle();
        self.inner.flush()
    }

    fn approx_size_bytes(&self) -> u64 {
        self.inner.approx_size_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{MemStore, open_mem};
    use sw_core::Config;

    fn slow(latency_ms: f64, iops_cap: u32) -> Result<SlowStore<MemStore>, StoreError> {
        let cfg = Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap();
        let cfg = StoreConfig {
            disk_latency_ms: latency_ms,
            disk_iops_cap: iops_cap,
            ..StoreConfig::from_config(&cfg).unwrap()
        };
        SlowStore::new(open_mem(tempfile::tempdir().unwrap().path())?, &cfg)
    }

    fn time_reads(store: &dyn ChunkStore, reads: u32) -> Duration {
        let started = Instant::now();
        for _ in 0..reads {
            store.get_latest(MortonKey(1)).unwrap();
        }
        started.elapsed()
    }

    #[test]
    fn latency_applies_to_every_operation() {
        let store = slow(10.0, 0).unwrap();
        assert!(time_reads(&store, 5) >= Duration::from_millis(50));
    }

    #[test]
    fn iops_cap_allows_one_second_of_burst_then_limits_the_rate() {
        let store = slow(0.0, 50).unwrap();
        // 50 burst tokens, then 10 more at 50 per second.
        assert!(time_reads(&store, 60) >= Duration::from_millis(190));
    }

    #[test]
    fn delegates_to_the_wrapped_store() {
        let store = slow(0.0, 0).unwrap();
        let key = MortonKey(7);
        store.put_batch(&[(key, Tick(2), vec![1])]).unwrap();
        assert_eq!(
            store.get_at(key, Tick(3)).unwrap(),
            Some((Tick(2), vec![1]))
        );
    }

    #[test]
    fn impossible_latency_is_a_config_error() {
        for latency in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(matches!(slow(latency, 0), Err(StoreError::Config(_))));
        }
    }
}
