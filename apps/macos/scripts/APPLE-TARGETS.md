# Local build checklist

1. Use a private source copy with Python 3.9+, Swift 5.10+, native Rust and Cargo supporting edition 2024, and the locked dependencies available locally. Mac builds need the macOS SDK and target macOS 14. iPad builds additionally need full Xcode, an iOS 17 or newer device and simulator SDK, and Rust support for both `aarch64-apple-ios` and `aarch64-apple-ios-sim`. The simulator target is Apple Silicon only. No account, signing profile or running simulator is needed for these build checks.

2. From the repository root, check the selected SDKs. Skip the last two commands for Mac work.

```sh
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 RAYON_NUM_THREADS=1
b=apps/macos/scripts/build-engine.sh
gate=apps/macos/scripts/apple-preflight.py
python3 "$gate" --sdk macosx
python3 "$gate" --sdk iphoneos
python3 "$gate" --sdk iphonesimulator
```

3. Choose one path. Keep Xcode closed during generation. Use the wrappers for builds so an engine switch cannot race SwiftPM selection.

| Goal | First | Then |
| --- | --- | --- |
| New Mac generation | `nice -n 15 "$b"` | `nice -n 15 "$b" --mac-build` |
| New complete Apple generation | `nice -n 15 "$b" --apple` | `nice -n 15 "$b" --ipad-build` |
| Use either existing generation on Mac | `nice -n 15 "$b" --check` | `nice -n 15 "$b" --mac-build` |
| Check existing iPad build inputs | `nice -n 15 "$b" --check-apple` | `nice -n 15 "$b" --ipad-build` |

The Mac command prints the executable path. The iPad command builds the shared Meno scheme for separate generic device and simulator destinations with signing disabled. Do not launch a normal build against a real profile for testing.

4. If a prerequisite is missing, stop. The previous generation stays in place. If Mac work is urgent and the selected Apple generation is stale, use a separate clean source copy without generated products. Rebuild a stale Apple set with `--apple` when both SDKs are available. Do not copy one archive, a header or a generated Swift file into an older set. To restore the previous managed generation, use `nice -n 15 "$b" --rollback` with matching Rust sources. This deliberate action can select a Mac-only predecessor. A first migration leaves legacy artifacts untouched but the new package reads only managed generations.

Each build creates a private generation containing the static XCFramework, shared Swift bindings and a local receipt. The build compares UniFFI output for every slice, checks every Mach-O member, exercises the offline Swift bridge, and checks iPad modules with their real SDKs for Apple builds. The Current symlink switches atomically on the same filesystem. An interrupted job can leave an unselected folder. No automated pruning is performed. Old generations, source-keyed Cargo outputs and per-generation Swift scratch directories take disk space. Native SwiftPM or Xcode calls outside the wrappers bypass locking and freshness checks.

A newer SDK is normal. A minimum OS version above the supported floor is an error. Use `python3 "$gate" --list --arch "$(uname -m)" macosx path/to/libmeno_ffi.a` to identify the member. If the Rust standard library is too new, use an already compatible toolchain or set `MENO_BUILD_STD=1` with matching rust-src, Cargo supporting build-std and all required dependencies cached. `MENO_CARGO_CONFIG` can name a trusted absolute Cargo configuration for an offline directory source. The wrapper does not change system settings or enable unstable features itself.

For isolated failure tests run `nice -n 15 python3 -B apps/macos/Tests/EngineSets.py -v` and `nice -n 15 python3 -B apps/macos/Tests/ApplePreflight.py -v` sequentially. Simulated metadata is confined to temporary test directories. These tests do not qualify a device build.
