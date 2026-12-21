use std::sync::{Arc, Mutex};
use std::time::Instant;

const WINDOW: usize = 32;

/// Measurements since a runtime enabled observation. Byte counts include frame prefixes.
#[derive(Clone, Copy, Debug, Default)]
pub struct RuntimeSnapshot {
    pub completed: u64,
    pub failed: u64,
    pub in_flight: u64,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub recent_mean_us: Option<u64>,
}

#[derive(Clone, Default)]
pub struct RuntimeMetrics(Arc<Mutex<Counters>>);

#[derive(Default)]
struct Counters {
    totals: RuntimeSnapshot,
    durations: [u64; WINDOW],
    cursor: usize,
    used: usize,
}

impl RuntimeMetrics {
    pub fn snapshot(&self) -> RuntimeSnapshot {
        let state = self.0.lock().expect("runtime metrics lock");
        let mut totals = state.totals;
        if state.used != 0 {
            let sum: u128 = state.durations[..state.used]
                .iter()
                .map(|&n| u128::from(n))
                .sum();
            totals.recent_mean_us = Some((sum / state.used as u128) as u64);
        }
        totals
    }

    pub(crate) fn begin(&self) -> Call<'_> {
        self.0
            .lock()
            .expect("runtime metrics lock")
            .totals
            .in_flight += 1;
        Call {
            metrics: self,
            start: Instant::now(),
            ok: false,
        }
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
    start: Instant,
    pub(crate) ok: bool,
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        let micros = self.start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        let mut state = self.metrics.0.lock().expect("runtime metrics lock");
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
        let metrics = RuntimeMetrics::default();
        let mut call = metrics.begin();
        assert_eq!(metrics.snapshot().in_flight, 1);
        call.ok = true;
        drop(call);
        drop(metrics.begin());
        let snapshot = metrics.snapshot();
        assert_eq!(
            (snapshot.completed, snapshot.failed, snapshot.in_flight),
            (1, 1, 0)
        );
        assert!(snapshot.recent_mean_us.is_some());
    }
}
