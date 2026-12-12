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

The screenshots in `docs/screenshots` are renders of the offline demo. After a change to the interface, render every screen and copy the ones the README uses.

```sh
./apps/macos/build/Meno.app/Contents/MacOS/Meno --snapshot "$meno_test_dir/screens"
cp "$meno_test_dir/screens/03-study-follow-up-dark.png" docs/screenshots/study.png
cp "$meno_test_dir/screens/11-map-dark.png" docs/screenshots/skill-map.png
cp "$meno_test_dir/screens/13-courses-building-dark.png" docs/screenshots/courses.png
```

Fetching a PDF over the network is covered by a test that is skipped by default. Run it with `cargo test -p meno-engine -- --ignored remote_pdf`.

### Keychain prompts after a rebuild

macOS ties a keychain item to the exact build that saved it unless the app is signed by an Apple developer team. A locally signed build therefore asks once, on its first launch after each rebuild, for permission to read an API key that an earlier build saved. Meno asks for the key at most once per launch, and never in `--demo`.

To avoid the prompt while developing, do one of the following.

- Pass the key in the environment instead of saving it. A key in the environment is used ahead of a saved one, and the keychain is left alone.

  ```sh
  open apps/macos/build/Meno.app --env ANTHROPIC_API_KEY="$ANTHROPIC_API_KEY"
  ```

- Sign with an Apple developer identity, which macOS recognizes across rebuilds.

  ```sh
  MENO_SIGN_IDENTITY="Apple Development: Your Name (TEAMID)" ./apps/macos/scripts/bundle.sh
  ```

A self-signed certificate does not help, because it carries no team identifier.

The build generates the Swift bindings and XCFramework from `crates/ffi`. Changes to the bridge belong in that crate. See [the engine design](DESIGN.md) for the flow from source material to study sessions.

Open a pull request with a short description of the change and the checks you ran. For interface changes, include screenshots using the sample course where possible.
