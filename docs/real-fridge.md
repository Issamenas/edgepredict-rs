# Test it on a real fridge

All results so far come from a simulator. You can check the prediction against reality with two thermometers and an evening. No electronics are needed.

## What you need

- A fridge **without food that could spoil**. Fill it with water bottles instead. Do not use a fridge that stores medicine.
- A thermometer that can be read without opening the door, for example one with a cable or a wireless one.
- A second thermometer for the room.

## Steps

1. Put the inside thermometer into a small bottle of water (about 150 ml) in the middle of the fridge. Wait until the next day.
2. Note both temperatures, then unplug the fridge. This is minute 0.
3. Note both temperatures every 10 to 20 minutes. **Keep the door closed.**
4. Stop when the bottle is a little above 8 °C, and plug the fridge back in. Many manufacturers advise waiting some minutes before restarting a compressor; check the manual.
5. Save the readings as `readings.csv`:

```csv
minutes,probe_c,room_c
0,4.2,26.0
20,4.7,26.0
40,5.2,26.1
```

6. Compare:

```bash
cargo run --release -- analyze readings.csv
```

The table shows the predicted time left at each reading next to the time that was really left. Use `--limit` for another temperature.

## How to read the result

Expect worse numbers than in the [report](results.md). Your test has no air sensor and no days of normal operation, so every prediction is marked as low confidence. The first ones depend mostly on the average simulated fridge; those after 20 to 40 minutes on your measurements.

One fridge proves little. Ten warm-ups of different fridges, published with their failures, would be real evidence.
