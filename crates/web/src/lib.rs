//! The demonstration without a server.
//!
//! The page is the dashboard of `edgepredict-server`. This crate takes the place of the HTTP API:
//! it simulates the fridges, runs the monitor on them and answers with the same JSON.

use std::fmt::Write;

use edgepredict_core::pretrained::PRETRAINED;
use edgepredict_core::{Event, FridgeConfig, Monitor, RawSample, RawTemp, Severity, Status};
use edgepredict_sim::demo::{Actor, HISTORY, LIMIT_C, cast, epoch};
use edgepredict_sim::{SAMPLE_SECONDS, Simulator};
use serde::Serialize;
use wasm_bindgen::prelude::wasm_bindgen;

/// Points in a chart, as on the server.
const CHART_POINTS: u32 = 720;

struct Shown {
    actor: Actor,
    simulator: Simulator,
    monitor: Monitor,
    samples: Vec<RawSample>,
    events: Vec<Event>,
}

#[derive(Serialize)]
struct FridgeView<'a> {
    id: &'a str,
    name: &'a str,
    limit_c: f64,
    status: Option<&'a Status>,
}

#[derive(Serialize)]
struct EventView {
    #[serde(flatten)]
    event: Event,
    severity: Severity,
}

#[derive(Serialize)]
struct Point {
    at: u32,
    air: Option<f64>,
    probe: Option<f64>,
    room: Option<f64>,
    mains: bool,
}

/// All fridges of the demonstration.
#[wasm_bindgen]
pub struct Demo {
    fridges: Vec<Shown>,
}

#[wasm_bindgen]
impl Demo {
    /// Prepares fridges with a month of history that ends today.
    #[wasm_bindgen(constructor)]
    pub fn new(now: u32) -> Self {
        let config = FridgeConfig { limit_c: LIMIT_C };
        let fridges = cast().into_iter().map(|actor| Shown {
            simulator: actor.simulator(epoch(now)),
            actor,
            monitor: Monitor::new(config, &PRETRAINED),
            samples: Vec::new(),
            events: Vec::new(),
        });
        let mut demo = Self { fridges: fridges.collect() };
        demo.advance(HISTORY / SAMPLE_SECONDS);
        demo
    }

    /// Lets every fridge take `steps` more samples.
    pub fn advance(&mut self, steps: u32) {
        for fridge in &mut self.fridges {
            for _ in 0..steps {
                let sample = fridge.simulator.next_sample().0;
                fridge.events.extend(fridge.monitor.step(&sample).events);
                fridge.samples.push(sample);
            }
        }
    }

    /// Same as `GET /api/v1/fridges`.
    pub fn list(&self) -> String {
        let view = |fridge: &Shown| {
            let Actor { id, name, .. } = fridge.actor;
            let status = fridge.monitor.status();
            to_json(&FridgeView { id, name, limit_c: LIMIT_C, status })
        };
        format!("[{}]", self.fridges.iter().map(view).collect::<Vec<_>>().join(","))
    }

    /// Same as `GET /api/v1/fridges/{id}/history`.
    pub fn history(&self, id: &str, hours: u32) -> String {
        let period = (hours.saturating_mul(3600) / CHART_POINTS).max(SAMPLE_SECONDS);
        let points =
            self.window(id, hours).chunk_by(|a, b| a.at / period == b.at / period).map(|group| {
                Point {
                    at: group[0].at / period * period,
                    air: mean(group, |sample| sample.air),
                    probe: mean(group, |sample| sample.probe),
                    room: mean(group, |sample| sample.room),
                    mains: group.iter().all(|sample| sample.mains),
                }
            });
        to_json(&points.collect::<Vec<_>>())
    }

    /// Same as `GET /api/v1/fridges/{id}/events`.
    pub fn events(&self, id: &str) -> String {
        let events = self.find(id).map_or(&[][..], |fridge| &fridge.events);
        let view = |event: &Event| EventView { severity: event.kind.severity(), event: *event };
        to_json(&events.iter().rev().take(100).map(view).collect::<Vec<_>>())
    }

    /// Same as `GET /api/v1/fridges/{id}/samples.csv`.
    pub fn csv(&self, id: &str, hours: u32) -> String {
        let mut csv = String::from("unix_seconds,air_c,probe_c,room_c,mains\n");
        let text = |temp: Option<RawTemp>| temp.map_or(String::new(), |t| t.celsius().to_string());
        for s in self.window(id, hours) {
            let (air, probe, room) = (text(s.air), text(s.probe), text(s.room));
            writeln!(csv, "{},{air},{probe},{room},{}", s.at, u8::from(s.mains))
                .expect("writing to a string cannot fail");
        }
        csv
    }

    fn find(&self, id: &str) -> Option<&Shown> {
        self.fridges.iter().find(|fridge| fridge.actor.id == id)
    }

    fn window(&self, id: &str, hours: u32) -> &[RawSample] {
        let samples = self.find(id).map_or(&[][..], |fridge| &fridge.samples);
        let last = samples.last().map_or(0, |sample| sample.at);
        let from = last.saturating_sub(hours.saturating_mul(3600));
        &samples[samples.partition_point(|sample| sample.at < from)..]
    }
}

fn mean(samples: &[RawSample], channel: impl Fn(&RawSample) -> Option<RawTemp>) -> Option<f64> {
    // The reset value of the sensor is not a measurement.
    let valid = samples.iter().filter_map(channel).filter(|&t| t != RawTemp::POWER_ON_RESET);
    let (sum, count) = valid.fold((0.0, 0_u32), |(sum, n), t| (sum + t.celsius(), n + 1));
    (count > 0).then(|| sum / f64::from(count))
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("these types always serialise")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn answers_what_the_dashboard_asks_for() {
        let mut demo = Demo::new(1_800_000_000);
        demo.advance(60 * 2);
        let list: Value = serde_json::from_str(&demo.list()).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 4);
        assert_eq!(list[0]["id"], "butcher");
        assert_eq!(list[0]["status"]["condition"], "power_cut");

        let events: Value = serde_json::from_str(&demo.events("butcher")).unwrap();
        assert!(events.as_array().unwrap().iter().any(|event| event["kind"] == "power_cut"));

        let points: Value = serde_json::from_str(&demo.history("butcher", 24)).unwrap();
        let points = points.as_array().unwrap();
        assert!((700..=722).contains(&points.len()), "{}", points.len());
        assert_eq!(points.last().unwrap()["mains"], false);

        assert_eq!(demo.csv("butcher", 1).lines().count(), 122);
        assert_eq!(demo.history("unknown", 24), "[]");
    }
}
