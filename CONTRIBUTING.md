# Contributing to Meno

Use [GitHub Issues](https://github.com/jdavies69/meno/issues) for bugs and feature ideas. For bug reports, include your platform, the commit or version, and steps to reproduce the issue. The built-in demo is a good way to share a reproducible example without sharing study material.

## Run the checks

Install stable Rust and run these from the repository root.

```sh
cargo test --locked --workspace
cargo run --locked -p meno -- eval
```

For macOS changes, install the Xcode Command Line Tools, build the app, and run the offline integration check.

```sh
./apps/macos/scripts/bundle.sh --engine
meno_test_dir="$(mktemp -d)"
./apps/macos/build/Meno.app/Contents/MacOS/Meno --selftest "$meno_test_dir/meno.db"
```

The build generates the Swift bindings and XCFramework from `crates/ffi`. Changes to the bridge belong in that crate. See [the engine design](DESIGN.md) for the flow from source material to study sessions.

Open a pull request with a short description of the change and the checks you ran. For interface changes, include screenshots using the sample course where possible.
