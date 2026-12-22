//! 浏览计数去重：同一 IP 对同一专辑在窗口期内只计一次。

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_KEYS: usize = 10_000;

pub struct ViewDedup {
    window: Duration,
    seen: Mutex<HashMap<(i64, String), Instant>>,
}

impl ViewDedup {
    pub fn new(window: Duration) -> Self {
        Self { window, seen: Mutex::new(HashMap::new()) }
    }

    pub fn should_count(&self, album_id: i64, ip: &str) -> bool {
        let Ok(mut seen) = self.seen.lock() else {
            tracing::error!("浏览去重锁中毒，本次按可计数处理");
            return true;
        };
        let now = Instant::now();
        if seen.len() >= MAX_KEYS {
            let window = self.window;
            seen.retain(|_, at| now.duration_since(*at) < window);
        }
        let key = (album_id, ip.to_string());
        if let Some(at) = seen.get(&key) {
            if now.duration_since(*at) < self.window {
                return false;
            }
        }
        seen.insert(key, now);
        true
    }
}
