//! Runs the monitor from `edgepredict-core` against simulated fridges.

use edgepredict_core::monitor::Sensor;
use edgepredict_core::pretrained::PRETRAINED;
use edgepredict_core::{
    Condition, Confidence, EventKind, FridgeConfig, Monitor, RawSample, RawTemp, TimeLeft,
};
use edgepredict_sim::{Incident, Population, Rng, Simulator, sample_setup};
use proptest::prelude::{ProptestConfig, any, prop_assert, prop_assert_eq, proptest};

const HOUR: u32 = 3600;
/// Three in the morning, when nobody opens the door.
const NIGHT: u32 = 4 * 24 * HOUR + 3 * HOUR;

fn fridge(seed: u64, incident: Option<Incident>) -> (Simulator, Monitor) {
    let (spec, shop) = sample_setup(Population::Standard, &mut Rng::new(seed, 0));
    let mut simulator = Simulator::new(spec, shop, 0, seed);
    if let Some(incident) = incident {
        simulator.add_incident(incident);
    }
    (simulator, Monitor::new(FridgeConfig::default(), &PRETRAINED))
}

/// Runs until `until`, passing every sample through `change`, and collects the events.
fn run(
    simulator: &mut Simulator,
    monitor: &mut Monitor,
    until: u32,
    change: impl Fn(&mut RawSample),
) -> Vec<EventKind> {
    let mut events = Vec::new();
    while simulator.elapsed() < until {
        let (mut sample, _) = simulator.next_sample();
        change(&mut sample);
        events.extend(monitor.step(&sample).events.iter().map(|event| event.kind));
    }
    events
}

fn unchanged(_: &mut RawSample) {}

#[test]
fn a_dead_compressor_is_noticed_although_the_power_is_on() {
    let incident = Incident::CompressorFailure { from: NIGHT };
    let (mut simulator, mut monitor) = fridge(1, Some(incident));
    assert_eq!(run(&mut simulator, &mut monitor, NIGHT, unchanged), []);
    let events = run(&mut simulator, &mut monitor, NIGHT + 3 * HOUR, unchanged);
    assert_eq!(events.first(), Some(&EventKind::NotCooling));
    assert!(monitor.status().unwrap().time_left.is_some());
}

#[test]
fn a_forgotten_door_is_reported_and_so_is_closing_it() {
    let incident = Incident::DoorLeftOpen { from: NIGHT, until: NIGHT + 1500 };
    let (mut simulator, mut monitor) = fridge(1, Some(incident));
    let events = run(&mut simulator, &mut monitor, NIGHT + 2 * HOUR, unchanged);
    assert_eq!(events.first(), Some(&EventKind::DoorLeftOpen));
    assert!(events.iter().any(|event| matches!(event, EventKind::DoorClosed { .. })));
    assert_eq!(monitor.status().unwrap().condition, Condition::Normal);
}

#[test]
fn a_flicker_is_not_a_power_cut() {
    let incident = Incident::PowerCut { from: NIGHT, until: NIGHT + 30 };
    let (mut simulator, mut monitor) = fridge(1, Some(incident));
    assert_eq!(run(&mut simulator, &mut monitor, NIGHT + HOUR, unchanged), []);
}

#[test]
fn a_power_cut_is_measured_from_its_beginning() {
    let incident = Incident::PowerCut { from: NIGHT, until: NIGHT + HOUR };
    let (mut simulator, mut monitor) = fridge(1, Some(incident));
    let events = run(&mut simulator, &mut monitor, NIGHT + 3 * HOUR, unchanged);
    assert_eq!(events[0], EventKind::PowerCut);
    assert!(events.contains(&EventKind::PowerRestored { minutes: 60 }), "{events:?}");
    assert_eq!(monitor.status().unwrap().condition, Condition::Normal);
}

#[test]
fn a_lost_probe_lowers_the_confidence_but_not_the_guard() {
    let incident = Incident::PowerCut { from: NIGHT, until: u32::MAX };
    let (mut simulator, mut monitor) = fridge(1, Some(incident));
    run(&mut simulator, &mut monitor, NIGHT + 600, unchanged);
    let events = run(&mut simulator, &mut monitor, NIGHT + 1200, |s| s.probe = None);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, EventKind::SensorFailed { sensor: Sensor::Probe, .. }))
    );
    assert!(matches!(
        monitor.status().unwrap().time_left,
        Some(TimeLeft::Within { confidence: Confidence::Low, .. })
    ));
}

#[test]
fn without_inside_sensors_the_monitor_admits_to_be_blind() {
    let (mut simulator, mut monitor) = fridge(1, None);
    run(&mut simulator, &mut monitor, NIGHT, unchanged);
    let silent = |s: &mut RawSample| (s.air, s.probe) = (None, None);
    run(&mut simulator, &mut monitor, NIGHT + 600, silent);
    let status = *monitor.status().unwrap();
    assert_eq!((status.condition, status.time_left), (Condition::Blind, None));
    assert!(status.alarm);
    run(&mut simulator, &mut monitor, NIGHT + 900, unchanged);
    assert_eq!(monitor.status().unwrap().condition, Condition::Normal);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    /// Broken sensors and clocks can send anything. Nothing may panic, and every number shown
    /// to a person must make sense.
    #[test]
    fn nonsense_never_breaks_the_monitor(
        steps in proptest::collection::vec(
            (0..5000_u32, any::<Option<i16>>(), -200..900_i16, any::<Option<i16>>(), any::<bool>()),
            1..200,
        ),
    ) {
        let mut monitor = Monitor::new(FridgeConfig::default(), &PRETRAINED);
        let mut at = 0_u32;
        for (wait, air, probe, room, mains) in steps {
            at += wait;
            let sample = RawSample {
                at,
                air: air.map(RawTemp),
                probe: Some(RawTemp(probe)),
                room: room.map(RawTemp),
                mains,
            };
            let step = monitor.step(&sample);
            if let Some(TimeLeft::Within { low, likely, high, .. }) = step.status.time_left {
                prop_assert!(low.is_finite() && likely.is_finite() && high.is_finite());
                prop_assert!(0.0 <= low && low <= high, "{low} {likely} {high}");
            }
            prop_assert_eq!(monitor.step(&sample).status, step.status, "repeats change nothing");
        }
    }
}
