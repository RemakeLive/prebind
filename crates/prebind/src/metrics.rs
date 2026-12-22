use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};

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

/// Timing and outcome for a dispatched call, without argument or return values.
#[derive(Clone, Debug, Serialize)]
pub struct CallTrace {
    pub method: String,
    pub elapsed_us: u64,
    pub ok: bool,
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
    trace_min_us: Option<u64>,
    traces: VecDeque<CallTrace>,
    provider: String,
    started_ns: u64,
}

fn unix_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u128::from(u64::MAX)) as u64
}

impl RuntimeMetrics {
    pub(crate) fn new(contract: &crate::Contract) -> Self {
        Self(Arc::new(Mutex::new(Counters {
            methods: contract
                .methods
                .iter()
                .map(|method| (method.name.clone(), MethodSnapshot::default()))
                .collect(),
            provider: contract.name.clone(),
            started_ns: unix_nanos(),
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
    pub fn to_json(&self) -> Value {
        let state = self.0.lock().expect("runtime metrics lock");
        json!({
            "runtime": state.snapshot(),
            "latency_thresholds_us": LATENCY_THRESHOLDS_US,
            "methods": state.methods().collect::<BTreeMap<_, _>>(),
        })
    }

    /// Clear buffered traces, then record calls at or above `min_us`, or disable
    /// tracing with `None`. The buffer retains only the newest 32 matching calls.
    pub fn trace_calls(&self, min_us: Option<u64>) {
        let mut state = self.0.lock().expect("runtime metrics lock");
        state.traces.clear();
        state.trace_min_us = min_us;
    }

    /// Remove and return buffered traces, oldest first.
    pub fn drain_traces(&self) -> Vec<CallTrace> {
        self.0
            .lock()
            .expect("runtime metrics lock")
            .traces
            .drain(..)
            .collect()
    }

    /// Build an OTLP JSON `ExportMetricsServiceRequest` with cumulative method metrics.
    /// Does not send the payload or reset counters.
    pub fn otlp_json(&self) -> Value {
        let state = self.0.lock().expect("runtime metrics lock");
        let start = state.started_ns.to_string();
        let time = unix_nanos().max(state.started_ns).to_string();
        let mut duration = Vec::new();
        let mut failures = Vec::new();
        for (name, counts) in state
            .methods
            .iter()
            .filter(|(_, counts)| counts.completed != 0 || counts.failed != 0)
        {
            let attributes = json!([{"key": "prebind.method", "value": {"stringValue": name}}]);
            let count = counts
                .latency_buckets
                .into_iter()
                .fold(0_u64, u64::saturating_add);
            duration.push(json!({
                "attributes": attributes,
                "startTimeUnixNano": start,
                "timeUnixNano": time,
                "count": count.to_string(),
                "bucketCounts": counts.latency_buckets.map(|count| count.to_string()),
                "explicitBounds": LATENCY_THRESHOLDS_US,
                "sum": counts.total_us,
                "max": counts.max_us,
            }));
            failures.push(json!({
                "attributes": attributes,
                "startTimeUnixNano": start,
                "timeUnixNano": time,
                "asInt": counts.failed.to_string(),
            }));
        }
        let metrics = if duration.is_empty() {
            vec![]
        } else {
            vec![
                json!({
                    "name": "prebind.call.duration",
                    "unit": "us",
                    "histogram": {"aggregationTemporality": 2, "dataPoints": duration},
                }),
                json!({
                    "name": "prebind.call.failures",
                    "unit": "{call}",
                    "sum": {"aggregationTemporality": 2, "isMonotonic": true, "dataPoints": failures},
                }),
            ]
        };
        json!({"resourceMetrics": [{
            "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": state.provider}}]},
            "scopeMetrics": [{"scope": {"name": "prebind.runtime"}, "metrics": metrics}],
        }]})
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

    fn finish(&mut self, method: &str, ok: bool, micros: u64) {
        self.methods
            .get_mut(method)
            .expect("known dispatched method")
            .finish(ok, micros);
        self.totals.in_flight -= 1;
        let total = if ok {
            &mut self.totals.completed
        } else {
            &mut self.totals.failed
        };
        *total = total.saturating_add(1);
        self.durations[self.cursor] = micros;
        self.cursor = (self.cursor + 1) % WINDOW;
        self.used = (self.used + 1).min(WINDOW);
        if self.trace_min_us.is_some_and(|min| micros >= min) {
            if self.traces.len() == WINDOW {
                self.traces.pop_front();
            }
            self.traces.push_back(CallTrace {
                method: method.to_owned(),
                elapsed_us: micros,
                ok,
            });
        }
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
        state.finish(self.method, self.ok, micros);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_metrics() -> RuntimeMetrics {
        RuntimeMetrics::new(&crate::Contract {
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
        })
    }

    fn record(metrics: &RuntimeMetrics, method: &str, ok: bool, micros: u64) {
        let mut state = metrics.0.lock().unwrap();
        state.totals.in_flight += 1;
        state.methods.get_mut(method).unwrap().in_flight += 1;
        state.finish(method, ok, micros);
    }

    #[test]
    fn records_both_call_outcomes() {
        let metrics = new_metrics();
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

    #[test]
    fn traces_are_opt_in_inclusive_and_cleared_on_reconfiguration() {
        let metrics = new_metrics();
        record(&metrics, "ok", true, 1_000);
        assert!(metrics.drain_traces().is_empty());
        metrics.trace_calls(Some(100));
        record(&metrics, "ok", true, 99);
        record(&metrics, "fail", false, 100);
        record(&metrics, "ok", true, 101);
        assert_eq!(
            json!(metrics.drain_traces()),
            json!([
                {"method": "fail", "elapsed_us": 100, "ok": false},
                {"method": "ok", "elapsed_us": 101, "ok": true},
            ])
        );
        record(&metrics, "fail", false, 100);
        metrics.trace_calls(Some(0));
        assert!(metrics.drain_traces().is_empty());
        record(&metrics, "ok", true, 0);
        metrics.trace_calls(None);
        record(&metrics, "fail", false, 1_000);
        assert!(metrics.drain_traces().is_empty());
    }

    #[test]
    fn traces_evict_the_oldest_and_drain_in_order() {
        let metrics = new_metrics();
        metrics.trace_calls(Some(0));
        for micros in 0..35 {
            record(&metrics, "ok", true, micros);
        }
        let traces = metrics.drain_traces();
        assert_eq!(traces.len(), 32);
        assert!(traces.iter().map(|trace| trace.elapsed_us).eq(3..35));
        assert!(metrics.drain_traces().is_empty());
        let mut call = metrics.begin("ok");
        call.ok = true;
        drop(call);
        let traces = metrics.drain_traces();
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].method, "ok");
        assert!(traces[0].ok);
    }

    #[test]
    fn otlp_exports_cumulative_histograms_and_failures_with_shared_timestamps() {
        let metrics = new_metrics();
        let started_ns = metrics.0.lock().unwrap().started_ns.to_string();
        record(&metrics, "ok", true, 10);
        record(&metrics, "ok", false, 1_000_001);
        record(&metrics, "fail", true, 100);
        let _in_flight = metrics.begin("unused");
        let payload = metrics.otlp_json();
        let resource = &payload["resourceMetrics"][0];
        assert_eq!(
            resource["resource"]["attributes"],
            json!([
                {"key": "service.name", "value": {"stringValue": "stats"}}
            ])
        );
        let scope = &resource["scopeMetrics"][0];
        assert_eq!(scope["scope"]["name"], "prebind.runtime");
        let exported = scope["metrics"].as_array().unwrap();
        assert_eq!(exported.len(), 2);
        let histogram = &exported[0]["histogram"];
        let failures = &exported[1]["sum"];
        assert_eq!(exported[0]["name"], "prebind.call.duration");
        assert_eq!(exported[0]["unit"], "us");
        assert_eq!(histogram["aggregationTemporality"], 2);
        assert_eq!(exported[1]["name"], "prebind.call.failures");
        assert_eq!(exported[1]["unit"], "{call}");
        assert_eq!(failures["aggregationTemporality"], 2);
        assert_eq!(failures["isMonotonic"], true);
        let histogram_points = histogram["dataPoints"].as_array().unwrap();
        let failure_points = failures["dataPoints"].as_array().unwrap();
        assert_eq!(histogram_points.len(), 2);
        assert_eq!(failure_points.len(), 2);
        let timestamp = &histogram_points[0]["timeUnixNano"];
        assert!(timestamp.as_str().unwrap().parse::<u64>().unwrap() >= started_ns.parse().unwrap());
        for point in histogram_points.iter().chain(failure_points) {
            assert_eq!(point["startTimeUnixNano"], started_ns);
            assert_eq!(&point["timeUnixNano"], timestamp);
        }
        for (i, name) in ["fail", "ok"].into_iter().enumerate() {
            let attributes = json!([{"key": "prebind.method", "value": {"stringValue": name}}]);
            assert_eq!(histogram_points[i]["attributes"], attributes);
            assert_eq!(failure_points[i]["attributes"], attributes);
            assert_eq!(
                histogram_points[i]["explicitBounds"],
                json!(LATENCY_THRESHOLDS_US)
            );
        }
        assert_eq!(histogram_points[0]["count"], "1");
        assert_eq!(
            histogram_points[0]["bucketCounts"],
            json!(["0", "1", "0", "0", "0", "0", "0"])
        );
        assert_eq!(failure_points[0]["asInt"], "0");
        assert_eq!(histogram_points[1]["count"], "2");
        assert_eq!(
            histogram_points[1]["bucketCounts"],
            json!(["1", "0", "0", "0", "0", "0", "1"])
        );
        assert_eq!(histogram_points[1]["sum"], 1_000_011);
        assert_eq!(histogram_points[1]["max"], 1_000_001);
        assert_eq!(failure_points[1]["asInt"], "1");
        assert_eq!(metrics.methods()["ok"].completed, 1);
    }

    #[test]
    fn otlp_omits_metrics_until_a_call_has_finished() {
        let metrics = new_metrics();
        let export =
            || metrics.otlp_json()["resourceMetrics"][0]["scopeMetrics"][0]["metrics"].clone();
        assert_eq!(export(), json!([]));
        let call = metrics.begin("ok");
        assert_eq!(export(), json!([]));
        drop(call);
        assert_eq!(export().as_array().unwrap().len(), 2);
    }
}
