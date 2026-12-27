# HTTP API

JSON over HTTP. Times are Unix seconds, temperatures °C unless stated otherwise. Errors look like `{"error": "unknown fridge"}`.

If the server has a token, `PUT` and `POST` need the header `Authorization: Bearer <token>`.

| Method and path | Purpose |
|---|---|
| `GET /healthz` | `ok` if the engine answers |
| `GET /api/v1/fridges` | All fridges with their current status |
| `PUT /api/v1/fridges/{id}` | Register or rename a fridge |
| `POST /api/v1/fridges/{id}/samples` | Upload samples |
| `GET /api/v1/fridges/{id}/history?hours=24` | Points for a chart, thinned out for long periods |
| `GET /api/v1/fridges/{id}/events` | The latest 100 events |
| `GET /api/v1/fridges/{id}/samples.csv?hours=24` | Raw samples as CSV |
| `GET /api/v1/stream` | Server-sent events: one fridge object per change |

`hours` is limited to 744 (31 days).

## Register

```json
{ "name": "Meat fridge", "limit_c": 8.0 }
```

The identifier has 1 to 40 characters out of `a-z`, `0-9` and `-`. The limit cannot change once samples exist (`409`).

## Upload

```json
{ "samples": [ { "at": 1798380330, "air": 68, "probe": 72, "room": 410, "mains": true } ] }
```

Temperatures are integers in 1/16 °C, the native unit of a DS18B20 sensor: 68 means 4.25 °C. Use `null` when a sensor does not answer. An upload holds at most 1000 samples.

```json
{ "acknowledged": 1798380330, "stored": 1, "repeated": 0 }
```

Everything up to `acknowledged` is on disk and can be forgotten by the device. Sending samples twice is harmless. Samples older than the newest stored one are ignored.

## Status

```json
{
  "at": 1798385400,
  "condition": "power_cut",
  "since": 1798380330,
  "air_c": 8.0, "probe_c": 6.875, "room_c": 32.875,
  "mains": false,
  "time_left": { "kind": "within", "low": 41.3, "likely": 56.5, "high": 78.8, "confidence": "calibrated" },
  "above_limit_since": null,
  "learned": true,
  "degrading": null,
  "alarm": true
}
```

- `condition`: `normal`, `door_open`, `power_cut`, `not_cooling` or `blind`.
- `time_left`: `null` while cooling works; otherwise `within` (minutes), `reached` or `not_expected`.
- `degrading`: `null`, `weak_cooling` or `heat_entering`.
- `learned`: whether enough compressor cycles were seen.

## Status codes

| Code | Meaning | What a device should do |
|---|---|---|
| 401 | Missing or wrong token | Stop and report |
| 404 | Unknown fridge | Register first |
| 409 | The limit is fixed | Register with the old limit |
| 413, 415, 422 | Invalid request | Do not repeat unchanged |
| 503 | Busy | Try again later |
