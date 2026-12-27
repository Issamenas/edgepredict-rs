# Architecture

## Dependencies

```mermaid
flowchart BT
    core["core<br>no_std"]
    device["device<br>no_std"] --> core
    sim --> core
    lab --> core
    lab --> sim
    server --> core
    cli --> device
    cli --> lab
    cli --> server
    cli --> sim
    web --> core
    web --> sim
```

Everything points to `core`. It knows nothing about networks, files or simulations.

## The path of a sample

```mermaid
sequenceDiagram
    participant D as Device
    participant A as HTTP API
    participant E as Engine thread
    participant S as SQLite
    D->>D: measure, decide, queue
    D->>A: POST samples
    A->>E: bounded queue
    E->>E: Monitor::step for each new sample
    E->>S: samples and events in one transaction
    S-->>E: on disk
    E-->>A: acknowledged up to time t
    A-->>D: 200
    D->>D: forget samples up to t
    E-)A: status to open dashboards
```

If any step fails, the device sends the same samples again. The server recognises them by their time and skips them.

## Decisions

### The device and the server run the same code
The device must work without a network, and the server must explain what the device decided. One `no_std` crate for both rules out disagreement. The price is that `core` can use neither allocation nor `std` mathematics.

### Samples are the only truth
The server does not save the monitor's state. After a restart it replays stored samples. A crash cannot leave a half-updated state, and improved logic can be applied to old data. Startup time grows with history, so this suits dozens of fridges, not thousands. The food limit is fixed once samples exist, because changing it would silently rewrite past alarms.

### One thread owns all state
A `Monitor` needs its samples in order. A single engine thread with a bounded queue gives that without locks. When the queue is full, clients get `503` and retry.

### Samples are identified by time, not by a counter
A counter restarts when a device loses power, which is exactly when the data matters. Time needs a correct clock, so the server refuses samples more than ten minutes in the future: a single one would block all later samples.

### SQLite with full synchronisation
Confirmed samples must survive a power cut, since power cuts are the subject. A shop has a few fridges sending a sample every 30 seconds, so the slower commit does not matter.

### No machine learning framework
Ridge regression and conformal calibration take about 200 lines, and the result must run without an operating system. A framework would add more than it removes.

### The dashboard is a single file
No build step, no CDN, no external font. It works on a shop's local network without internet.

### The live demo has no server
The real server needs a disk and one process that never stops, which free static hosting does not offer. The demo therefore compiles the simulator and `core` to WebAssembly and answers the dashboard in the visitor's browser with the same JSON. It does not show the HTTP API, the database or recovery after a crash; `edgepredict demo` and the tests do.

`crates/web/build.sh` builds it into `dist/`, and `vercel.json` publishes that folder.

## Security

- The server listens on this computer only. It refuses any other address without a token of at least 16 characters.
- Writing needs the token. **Reading does not**, so anyone on the network can see temperatures.
- There is no TLS. Use it on a trusted network or behind a reverse proxy that adds it.
- Request size, batch size and identifiers are limited. A content security policy blocks external resources.

## Cost on the device

Measured with `cargo bench -p edgepredict-lab` on one core of an Intel Xeon at 2.1 GHz, **not on a microcontroller**:

| Work | Time | Per sample |
|---|---:|---:|
| Two hours of normal operation, 240 samples | 12 µs | 0.05 µs |
| Two hours of power cut, 240 samples | 63 µs | 0.26 µs |

The ESP32-C3 has no floating-point unit and will be far slower. How much is unknown until it is measured, but the time between samples is 30 seconds.
