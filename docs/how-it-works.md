# How it works

## The question

Once cooling stops, the food probe warms towards room temperature:

```
dT/dt = w · (room − T)
```

Solving for the moment the probe reaches its limit gives

```
time left = ln((room − T) / (room − limit)) / w
```

`T`, `room` and `limit` are known. The **warming coefficient `w`** is not: a full fridge warms slowly, an empty one quickly. Predicting the time means estimating `w`.

## 1. Learn the fridge during normal operation

The air temperature of a healthy fridge swings up and down as the compressor switches. [`cycle.rs`](../crates/core/src/cycle.rs) finds the turning points and averages how fast the air warms, how fast it cools and how long the compressor works. No current sensor is needed. About eight cycles are enough to start.

## 2. Watch the outage itself

[`holdover.rs`](../crates/core/src/holdover.rs) keeps a few running sums from the moment cooling stops. After some time, the measured warming says more than the history.

## 3. Combine both

[`model.rs`](../crates/core/src/model.rs) predicts `ln w` from 13 features with ridge regression. There is one model for each of seven stages (0, 10, 20, 40, 60, 90 and 150 minutes), because history matters most at first and measurements later. Predicting the logarithm keeps `w` positive and makes relative errors count equally.

Why so simple? The formula already carries the physics, so the model only has to learn one number. It fits in a few kilobytes, runs on a microcontroller and can be read.

## 4. Say how sure it is

Split conformal prediction turns errors on 2000 separate fridges into a 90 % range. Each fridge contributes one error per stage, so that long outages do not count more. The guarantee has a condition: new fridges must resemble those of the calibration. Simulated ones do; real ones may not.

A novelty check marks unusual inputs as low confidence. The [results](results.md) show that it catches little.

## 5. Decide what is wrong

[`monitor.rs`](../crates/core/src/monitor.rs) uses these rules:

| Condition | Evidence |
|---|---|
| Power cut | No mains voltage for a minute |
| Door open | Air jumps up quickly, then stays well above this fridge's usual peak for ten minutes |
| Not cooling | Air stays too warm for this fridge, without the sudden jump of a door |
| Blind | No inside sensor delivers a plausible value |

An open door that lasts more than 45 minutes is treated as a failure to cool.

## 6. Notice slow wear

[`health.rs`](../crates/core/src/health.rs) computes a daily effort: compressor work divided by the temperature difference to the room. The first ten days are the baseline. After that, a CUSUM chart adds up small excesses, so that a lasting change of a few percent is found while a single hot day is not. If the fridge also warms faster between two cooling phases, heat is getting in; otherwise the cooling itself is weaker.

A fridge that is already failing during its first ten days gets a wrong baseline.

## Where the training data comes from

[`sim`](../crates/sim) models the air, wall, food and probe bottle as separate heat stores, with a fan, thermostat, customers, restocking, weather, and sensors that are noisy, offset and sometimes silent. The predictor knows none of this and assumes a single heat store. That gap is deliberate: with the same equations on both sides, the results would only show that algebra works.

Fridges for training, calibration, development and the final test come from separate random seeds. The random generator and mathematical functions are the same on every platform, so CI can verify the committed model and report byte by byte.
