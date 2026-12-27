//! Cost of the code that would run on the device.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use edgepredict_core::pretrained::PRETRAINED;
use edgepredict_core::{FridgeConfig, Monitor, RawSample};
use edgepredict_sim::{Incident, Population, Rng, Simulator, sample_setup};

const DAY: u32 = 86_400;

fn samples(outage: bool) -> (Monitor, Vec<RawSample>) {
    let (spec, shop) = sample_setup(Population::Standard, &mut Rng::new(1, 0));
    let mut simulator = Simulator::new(spec, shop, 0, 1);
    if outage {
        simulator.add_incident(Incident::PowerCut { from: 4 * DAY, until: u32::MAX });
    }
    let mut monitor = Monitor::new(FridgeConfig::default(), &PRETRAINED);
    while simulator.elapsed() < 4 * DAY + 600 {
        monitor.step(&simulator.next_sample().0);
    }
    (monitor, (0..240).map(|_| simulator.next_sample().0).collect())
}

fn benches(c: &mut Criterion) {
    for (name, outage) in [("two hours, normal", false), ("two hours, power cut", true)] {
        let (monitor, samples) = samples(outage);
        c.bench_function(name, |b| {
            b.iter_batched_ref(
                || monitor.clone(),
                |monitor| {
                    for sample in &samples {
                        black_box(monitor.step(black_box(sample)));
                    }
                },
                BatchSize::SmallInput,
            );
        });
    }
    let (spec, shop) = sample_setup(Population::Standard, &mut Rng::new(1, 0));
    let mut simulator = Simulator::new(spec, shop, 0, 1);
    c.bench_function("simulate one sample", |b| b.iter(|| simulator.next_sample()));
}

criterion_group!(group, benches);
criterion_main!(group);
