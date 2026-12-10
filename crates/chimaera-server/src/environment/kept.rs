//! A bounded map of results that each serve for a while: an environment
//! capture's (`powershell::Captures`) and an agent probe's
//! (`agent_probe::probe_env::Envs`). How long an entry serves depends on
//! the value (a failure is retried sooner than a success is read again).

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A digest key: what a result depends on, hashed (the inputs may be
/// secrets).
pub(crate) type Key = [u8; 32];

pub(crate) struct Kept<V> {
    entries: HashMap<Key, (Instant, V)>,
    max: usize,
    serves: fn(&V) -> Duration,
}

impl<V> Kept<V> {
    /// At most `max` entries, each serving for `serves(value)`.
    pub(crate) fn new(max: usize, serves: fn(&V) -> Duration) -> Self {
        Kept {
            entries: HashMap::new(),
            max,
            serves,
        }
    }

    /// The value kept for `key` if it still serves at `now`.
    pub(crate) fn get(&self, key: &Key, now: Instant) -> Option<&V> {
        let (at, value) = self.entries.get(key)?;
        (now.saturating_duration_since(*at) < (self.serves)(value)).then_some(value)
    }

    /// Keep `value` for `key` from now.
    pub(crate) fn insert(&mut self, key: Key, value: V) {
        self.insert_at(key, value, Instant::now());
    }

    /// Keep `value` for `key` from `at`: entries past their time go first,
    /// then the oldest while the map is full.
    pub(crate) fn insert_at(&mut self, key: Key, value: V, at: Instant) {
        let serves = self.serves;
        self.entries
            .retain(|_, (when, v)| at.saturating_duration_since(*when) < serves(v));
        while self.entries.len() >= self.max && !self.entries.contains_key(&key) {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (when, _))| *when)
                .map(|(k, _)| *k)
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, (at, value));
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serves(ok: &bool) -> Duration {
        Duration::from_secs(if *ok { 100 } else { 10 })
    }

    #[test]
    fn each_value_serves_for_its_own_time_and_the_oldest_goes_when_full() {
        let mut kept = Kept::new(2, serves);
        let at = Instant::now();
        kept.insert_at([1; 32], true, at);
        kept.insert_at([2; 32], false, at + Duration::from_secs(1));
        let later = at + Duration::from_secs(20);
        assert_eq!(kept.get(&[1; 32], later), Some(&true));
        assert_eq!(
            kept.get(&[2; 32], later),
            None,
            "a failure is retried sooner"
        );
        assert!(kept.get(&[1; 32], at + Duration::from_secs(100)).is_none());
        // Full: the oldest goes for a new key, never for a key already kept.
        kept.insert_at([2; 32], true, at + Duration::from_secs(2));
        kept.insert_at([3; 32], true, at + Duration::from_secs(3));
        assert!(kept.get(&[1; 32], at + Duration::from_secs(3)).is_none());
        assert!(kept.get(&[2; 32], at + Duration::from_secs(3)).is_some());
        assert!(kept.get(&[3; 32], at + Duration::from_secs(3)).is_some());
        kept.clear();
        assert!(kept.get(&[3; 32], at + Duration::from_secs(3)).is_none());
    }
}
