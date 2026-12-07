# Meno

[![CI](https://github.com/jdavies69/meno/actions/workflows/ci.yml/badge.svg)](https://github.com/jdavies69/meno/actions/workflows/ci.yml)
[![MIT License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Meno is a macOS app and command-line tool for studying an article, your notes, or a topic. Answer questions in your own words, work through follow-ups, and review each concept when it’s due.

![Meno’s Study tab asking a follow-up question in the built-in Raft course](docs/screenshots/study.png)

## Try the offline demo

Install [stable Rust](https://rustup.rs/), then clone the repository.

```sh
git clone https://github.com/jdavies69/meno.git
cd meno
cargo run --locked -p meno -- demo
```

The demo includes a sample course and runs offline once built. Answer a question, type `idk` to see the source, or type `:map` to see your progress.

### macOS app

Build on macOS 14 or later with stable Rust and the Xcode Command Line Tools. Run `xcode-select --install` if the tools are missing.

```sh
./apps/macos/scripts/bundle.sh --engine
open apps/macos/build/Meno.app --args --demo
```

The build produces a locally signed app. Omit `--args --demo` to use your own courses. Set your model provider in **Settings**, then add material in **Courses**.

## Study your own material

To use the terminal for your own courses, install the command from the checkout. Make sure Cargo's bin directory (`~/.cargo/bin` by default) is on your `PATH`.

```sh
cargo install --locked --path crates/cli
```

Set up a model in your shell. With Anthropic, set `ANTHROPIC_API_KEY`. For OpenAI, set `MENO_PROVIDER=openai`, `OPENAI_API_KEY`, and `MENO_MODEL` to a model that supports strict JSON Schema output. For another OpenAI-compatible server, also set `OPENAI_BASE_URL` to its API base URL and provide a key if the server requires one.

```sh
meno start "how rainbows form"
```

You can give `meno start` a public article URL or a local plain-text or Markdown file. Wrap paths and topics with spaces in quotes. For a topic alone, the model writes the source.

Your first session starts with a short check of what you know. Type `:skip` during that check to start from the material. Use `:q` to stop and `meno study` to pick up again. `meno status` shows your skill map, and `meno courses` lists saved courses and their IDs. To study a particular course, run `meno study --course ID`.

## Track your progress

The skill map shows what’s due, what you’ve mastered, and which concepts depend on one another. Select a concept in the macOS app to see its next review, read the source, or practice it.

![Meno’s skill map showing six concepts and their prerequisites in the Raft course](docs/screenshots/skill-map.png)

## Data and model requests

Courses, study history, and progress live in a local SQLite database. On the CLI, the default is `~/.local/share/meno/meno.db` when `XDG_DATA_HOME` is unset. Set `MENO_DB` or pass `--db PATH` to use a different file. The macOS app shows its database location in **Settings** and stores API keys in the macOS Keychain.

When you study your own material, Meno sends course text and your answers to the model endpoint you configure. The offline demo uses an included sample and an offline grader and discards progress when you exit.

## Development

The SwiftUI app and the CLI share the Rust engine. It uses FSRS to schedule reviews and a prerequisite graph to track what each concept depends on.

- [Contributing](CONTRIBUTING.md)
- [Engine design](DESIGN.md)
- [Security reporting](SECURITY.md)
- [MIT license](LICENSE)
