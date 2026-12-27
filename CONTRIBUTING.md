# Contributing

Recordings of real fridges are the most useful contribution. See [docs/real-fridge.md](docs/real-fridge.md) and open an issue with the CSV file and a short description of the fridge.

## Before a pull request

```bash
cargo fmt --all
```
```bash
cargo clippy --workspace --all-targets -- -D warnings
```
```bash
cargo test --workspace
```

`core` and `device` must also compile without an operating system:

```bash
rustup target add riscv32imc-unknown-none-elf
```
```bash
cargo build -p edgepredict-device --target riscv32imc-unknown-none-elf
```

## Changing the simulator, the features or the model

Two commands regenerate the model and the report. Run them in this order and commit the changed files; CI checks that they match the code.

```bash
cargo run --release -- train
```
```bash
cargo run --release -- evaluate
```

Do not tune against `evaluate`: its fridges are the final test. Use other seeds during development, and report results that got worse as well.
