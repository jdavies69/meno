<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg">
    <img src="docs/assets/banner-light.svg" alt="Meno" width="520">
  </picture>
</p>

<p align="center"><strong>Socratic study and spaced repetition for macOS, iPad, and the terminal.</strong></p>

<p align="center">
  <a href="https://jdavies69.github.io/meno/">Website</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#video-lessons-on-mac">Video lessons</a> ·
  <a href="DESIGN.md">Engine design</a>
</p>

<p align="center">
  <a href="https://github.com/jdavies69/meno/actions/workflows/ci.yml"><img src="https://github.com/jdavies69/meno/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2563eb" alt="MIT License"></a>
</p>

Meno turns an article, a PDF, your notes, or a topic into a prerequisite graph of concepts. Answer questions in your own words, work through follow-ups when part of an idea is missing, and review each concept right before you forget it.

![Meno asking a follow-up question in the built-in Raft course](docs/screenshots/study.png)

## How it works

1. **Ingest any material.** Paste a link, drop PDFs, Markdown, Word, RTF, HTML, or folders of notes, or name a topic. Long sources (up to ~130 pages) are extracted in parts while you keep studying.
2. **Place where you actually are.** Each new course opens with a short diagnostic over its prerequisite graph, seeded by your cross-course record (`What you understand` / `meno known`) so you start at the real edge of what you know.
3. **Probe, apply, and verify.** Questions rotate across recall, explanation, edge cases, prerequisite connections, and worked **Apply** problems for procedures. The Rust engine verifies every grader claim against exact quotes in your answer and narrows in with follow-ups on gaps.
4. **Ask the source.** Once a passage is shown, ask a direct question about it — answered strictly from that passage with verbatim quotes, or declined when the text does not cover it.
5. **Review on FSRS + FIRe.** Passing an advanced concept flows fractional implicit review credit back to its prerequisites, so you spend time on what is actually fading.

![Meno’s skill map showing six concepts, prerequisites, stability, and source highlights](docs/screenshots/skill-map.png)

## Get started

### Offline terminal demo

Install [stable Rust](https://rustup.rs/), clone the repo, and run the built-in Raft course offline (no API key or network required):

```sh
git clone https://github.com/jdavies69/meno.git
cd meno
cargo run --locked -p meno -- demo
```

Answer in your own words, type `idk` to reveal the source, or type `:map` to see your progress.

### macOS app

Requires macOS 14+, stable Rust, and Xcode Command Line Tools (`xcode-select --install`).

```sh
./apps/macos/scripts/bundle.sh --engine
open apps/macos/build/Meno.app --args --demo
```

Omit `--args --demo` to study your own courses. In **Settings**, choose **Continue with ChatGPT** to use eligible plan usage, or **Use an API key** for OpenAI, Anthropic, or a custom OpenAI-compatible endpoint under **Advanced**.

![Meno’s course list while a long PDF is read in parts](docs/screenshots/courses.png)

- **Courses & editing:** Click **Meno** in the top bar to add material. Use a course’s **…** menu to add more notes or an exam syllabus, switch its study goal to **Exam readiness** (four-option drills), rename, archive, or delete it.
- **Set areas aside:** Open **Skill map** to set an area or concept aside without losing what you already learned; **Bring back** restores it anytime.
- **Rebuilding during development:** macOS ties saved Keychain credentials to the exact build signature; see [Contributing](CONTRIBUTING.md#keychain-prompts-after-a-rebuild) to avoid repeated prompts.

### CLI for your own material

```sh
cargo install --locked --path crates/cli
```

Set `ANTHROPIC_API_KEY` (or `MENO_PROVIDER=openai`, `OPENAI_API_KEY`, and `MENO_MODEL`; optionally `OPENAI_BASE_URL`), then start a course from a topic, URL, PDF, or file:

```sh
meno start "how rainbows form"
```

Common commands: `meno study`, `meno status`, `meno courses`, `meno known`, `meno add ID "more on financing"`, `meno areas`, `meno aside ID "Area"`, `meno back ID "Area"`, `meno archive ID`, `meno restore ID`, `meno delete ID --yes`. Type `:skip` during placement or `:q` to stop.

### iPad & manual iCloud sync

The [iPad app and CloudKit sync guide](apps/ipad/README.md) share the same Rust engine and SQLite history. Provisioned Mac and iPad builds offer manual, append-only iCloud sync with deterministic branch recovery. Study history stays local until you choose to sync.

## Video lessons on Mac

Choose **Videos** in the top bar or on a course to generate an overview or a personalized review (prioritizing up to four concepts from your mistakes and recall history), or choose **Watch explanation** on any single concept.

- **Animated locally:** GPT-6.3 Astra on your connected ChatGPT plan writes the script, diagram plan, and private self-check; your Mac renders the animated diagrams in Meno’s typography and narrates them with an installed Apple system voice (configurable under **Settings → Video narration**, with offline voice swaps via **Change narration…**).
- **Interactive & offline:** Pause to **Ask** about the current scene’s source, open **Source**, or try **Self-check** without affecting grades or scheduling. Videos save locally under `~/Library/Application Support/Meno/Videos` and export as 720p MP4s.
- **Model requirement:** Video lessons require **GPT-6.3 Astra** on the ChatGPT plan selected in Settings and never fall back to API billing. Test the built app with a temporary Raft course via:

```sh
apps/macos/build/Meno.app/Contents/MacOS/Meno --video-sample "$HOME/Downloads/Meno-Raft-Astra.mp4" --with-chatgpt
```

## Data and model requests

- **Local storage:** Courses, transcripts, and progress live in a local SQLite database (`~/.local/share/meno/meno.db` on the CLI, override with `MENO_DB` or `--db PATH`; shown in **Settings** on macOS). API keys and ChatGPT credentials are stored in the macOS Keychain.
- **Model requests:** Studying your own material sends course passages, your answers, and (when creating a new course) up to 150 mastered concept statements to your configured provider. The offline demo uses the included sample and offline grader with no network calls.

## Development

The SwiftUI apps and CLI share the Rust engine (`crates/core`, `crates/engine`, `crates/ffi`, `crates/cli`).

- [Contributing](CONTRIBUTING.md)
- [Engine design](DESIGN.md)
- [iPad & iCloud setup](apps/ipad/README.md)
- [Security reporting](SECURITY.md)
- [MIT license](LICENSE)
