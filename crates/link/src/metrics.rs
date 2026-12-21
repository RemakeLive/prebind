use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;

const WINDOW: usize = 32;

/// Inclusive latency thresholds, in microseconds. The last bucket counts larger values.
pub const LATENCY_THRESHOLDS_US: [u64; 6] = [10, 100, 1_000, 10_000, 100_000, 1_000_000];

/// Measurements since a runtime enabled observation. Byte counts include frame prefixes.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct RuntimeSnapshot {
    pub completed: u64,
    pub failed: u64,
    pub in_flight: u64,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub recent_mean_us: Option<u64>,
}

/// Counts and elapsed time for one dispatched method. A batch counts as one call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MethodSnapshot {
    pub completed: u64,
    pub failed: u64,
    pub in_flight: u64,
    pub total_us: u64,
    pub max_us: u64,
    /// Noncumulative counts corresponding to [`LATENCY_THRESHOLDS_US`] plus overflow.
    pub latency_buckets: [u64; LATENCY_THRESHOLDS_US.len() + 1],
}

#[derive(Clone, Default)]
pub struct RuntimeMetrics(Arc<Mutex<Counters>>);

#[derive(Default)]
struct Counters {
    totals: RuntimeSnapshot,
    durations: [u64; WINDOW],
    cursor: usize,
    used: usize,
    methods: BTreeMap<String, MethodSnapshot>,
}

impl RuntimeMetrics {
    pub(crate) fn new(contract: &crate::Contract) -> Self {
        Self(Arc::new(Mutex::new(Counters {
            methods: contract
                .methods
                .iter()
                .map(|method| (method.name.clone(), MethodSnapshot::default()))
                .collect(),
            ..Counters::default()
        })))
    }

    pub fn snapshot(&self) -> RuntimeSnapshot {
        self.0.lock().expect("runtime metrics lock").snapshot()
    }

    /// Return a snapshot of dispatched methods, excluding untouched methods.
    pub fn methods(&self) -> BTreeMap<String, MethodSnapshot> {
        self.0
            .lock()
            .expect("runtime metrics lock")
            .methods()
            .map(|(name, counts)| (name.clone(), *counts))
            .collect()
    }

    /// Export aggregate and per-method metrics without recording argument or return values.
    pub fn to_json(&self) -> serde_json::Value {
        let state = self.0.lock().expect("runtime metrics lock");
        serde_json::json!({
            "runtime": state.snapshot(),
            "latency_thresholds_us": LATENCY_THRESHOLDS_US,
            "methods": state.methods().collect::<BTreeMap<_, _>>(),
        })
    }

    pub(crate) fn begin<'a>(&'a self, method: &'a str) -> Call<'a> {
        let mut state = self.0.lock().expect("runtime metrics lock");
        state.totals.in_flight += 1;
        state
            .methods
            .get_mut(method)
            .expect("known dispatched method")
            .in_flight += 1;
        Call {
            metrics: self,
            method,
            start: Instant::now(),
            ok: false,
        }
    }
}

impl Counters {
    fn snapshot(&self) -> RuntimeSnapshot {
        let mut totals = self.totals;
        if self.used != 0 {
            let sum: u128 = self.durations[..self.used]
                .iter()
                .map(|&n| u128::from(n))
                .sum();
            totals.recent_mean_us = Some((sum / self.used as u128) as u64);
        }
        totals
    }

    fn methods(&self) -> impl Iterator<Item = (&String, &MethodSnapshot)> {
        self.methods.iter().filter(|(_, counts)| {
            counts.completed != 0 || counts.failed != 0 || counts.in_flight != 0
        })
    }
}

impl MethodSnapshot {
    fn finish(&mut self, ok: bool, micros: u64) {
        self.in_flight -= 1;
        let count = if ok {
            &mut self.completed
        } else {
            &mut self.failed
        };
        *count = count.saturating_add(1);
        self.total_us = self.total_us.saturating_add(micros);
        self.max_us = self.max_us.max(micros);
        let bucket = LATENCY_THRESHOLDS_US.partition_point(|&threshold| threshold < micros);
        self.latency_buckets[bucket] = self.latency_buckets[bucket].saturating_add(1);
    }
}

impl crate::process::Meter for RuntimeMetrics {
    fn bytes(&self, send: bool, count: usize) {
        let mut state = self.0.lock().expect("runtime metrics lock");
        let total = if send {
            &mut state.totals.request_bytes
        } else {
            &mut state.totals.response_bytes
        };
        *total = total.saturating_add(count as u64);
    }
}

pub(crate) struct Call<'a> {
    metrics: &'a RuntimeMetrics,
    method: &'a str,
    start: Instant,
    pub(crate) ok: bool,
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        let micros = self.start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        let mut state = self.metrics.0.lock().expect("runtime metrics lock");
        state
            .methods
            .get_mut(self.method)
            .expect("known dispatched method")
            .finish(self.ok, micros);
        state.totals.in_flight -= 1;
        let total = if self.ok {
            &mut state.totals.completed
        } else {
            &mut state.totals.failed
        };
        *total = total.saturating_add(1);
        let cursor = state.cursor;
        state.durations[cursor] = micros;
        state.cursor = (cursor + 1) % WINDOW;
        state.used = (state.used + 1).min(WINDOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_both_call_outcomes() {
        let metrics = RuntimeMetrics::new(&crate::Contract {
            name: "stats".into(),
            version: 1,
            methods: ["ok", "fail", "unused"]
                .into_iter()
                .map(|name| crate::Method {
                    name: name.into(),
                    params: vec![],
                    output: crate::Type::Unit,
                })
                .collect(),
        });
        let mut call = metrics.begin("ok");
        assert_eq!(metrics.snapshot().in_flight, 1);
        assert_eq!(metrics.methods()["ok"].in_flight, 1);
        call.ok = true;
        drop(call);
        drop(metrics.begin("fail"));
        let snapshot = metrics.snapshot();
        assert_eq!(
            (snapshot.completed, snapshot.failed, snapshot.in_flight),
            (1, 1, 0)
        );
        assert!(snapshot.recent_mean_us.is_some());
        assert_eq!(metrics.methods()["ok"].completed, 1);
        assert_eq!(metrics.methods()["fail"].failed, 1);
        assert!(!metrics.methods().contains_key("unused"));
        assert_eq!(metrics.to_json()["methods"]["fail"]["failed"], 1);
    }

    #[test]
    fn latency_thresholds_are_inclusive_with_a_separate_overflow_bucket() {
        let mut snapshot = MethodSnapshot::default();
        for duration in LATENCY_THRESHOLDS_US.into_iter().chain([1_000_001]) {
            snapshot.in_flight = 1;
            snapshot.finish(true, duration);
        }
        assert_eq!(snapshot.latency_buckets, [1; 7]);
        assert_eq!(snapshot.max_us, 1_000_001);
        assert_eq!(snapshot.total_us, 2_111_111);
    }
}
