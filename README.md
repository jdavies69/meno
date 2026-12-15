# Meno

[![CI](https://github.com/jdavies69/meno/actions/workflows/ci.yml/badge.svg)](https://github.com/jdavies69/meno/actions/workflows/ci.yml)
[![MIT License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Meno is a macOS app and command-line tool for studying an article, your notes, or a topic. Answer questions in your own words, work through follow-ups, and review each concept when it’s due.

![Meno asking a follow-up question in the built-in Raft course](docs/screenshots/study.png)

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

The build produces a locally signed app. Omit `--args --demo` to use your own courses. In **Settings**, choose **Continue with ChatGPT** to use eligible plan usage, or choose **Use an API key** and paste an OpenAI or Anthropic key. Meno detects recognized keys and checks the connection before saving. For a custom endpoint, open **Advanced**.

Click **Meno** in the top bar to add material. There is one box for everything: type a topic, paste a link or your notes, or drop files and folders onto it, then press Return. Meno works out which it was given and says so under the box. Links to web pages and to PDFs both work, and dropped files can be text, Markdown, PDF, RTF, HTML, or Word. Several files become one course.

Building a course takes a few model calls and can take minutes. You can go back to a course you already have and keep studying while it builds; the top bar shows that a build is running and tells you when the new course is ready. **Cancel** stops a build and saves nothing.

![Meno’s course list while a long PDF is read in parts, with one course archived](docs/screenshots/courses.png)

The top bar holds everything else: the course menu switches between courses, **Skill map** shows your progress, and **End** closes a sitting. Each course in the list has a **…** menu to add to it, rename it, archive it, or delete it. **Add to this course** (also in the course menu) points the input box at that course: give it more notes, a link or a file, say what else it should cover, or paste an outline such as an exam's content list. The course keeps everything you have already studied in it. If a course is more than you want right now, open **Skill map** and set an area or a single concept aside: nothing is asked about it and it is not counted, what you have learned about it is kept, and **Bring back** returns it. Archiving hides a course and keeps its history, so you can restore it later from **Archived** at the bottom of the list. Deleting a synced course leaves its earlier versions available for recovery. Deleting an unsynced course is permanent.

macOS ties a saved API key to the exact build that stored it, so after you rebuild the app it asks once for permission to read the key again. See [Contributing](CONTRIBUTING.md#keychain-prompts-after-a-rebuild) for ways to avoid that while developing.

### Video lessons on Mac

Choose **Videos** in the top bar or on a course in **Courses**. Create an overview of the main ideas or a personalized review. Reviews prioritize up to four concepts using your mistakes, recall and practice history. In **Skill map** or beside a source during study, choose **Watch explanation** for a single concept. You can close the sheet and keep studying while Meno makes a video.

Video lessons and follow-up questions require **GPT-6.3 Astra** on the ChatGPT plan selected in Settings. Meno checks access before sending course material and discards responses that do not confirm GPT-6.3 Astra. It never switches models or uses API keys for videos. Your regular study settings stay the same. Requests count toward your [ChatGPT usage](https://chatgpt.com/settings/usage). Cancelling stops local work and discards the result of a request already sent.

Meno sends selected course passages, relevant concept descriptions and study cues such as a misconception. It leaves your original answers out of the video request. **Ask** pauses playback and sends your question with the current scene’s source. Use **Source** to check what the lesson says. Generated explanations can make mistakes. **Self-check** lets you try a new question and compare your answer privately. Watching and self-checks never affect grades or scheduling.

GPT-6.3 Astra writes the narration, plans each diagram and creates the self-check. Your Mac animates the diagrams in Meno’s typography and colors and reads the script with an installed system voice. The video and its thumbnail keep the light or dark appearance you used when creating it.

Choose **Settings → Video narration** or **Videos → Narration** to preview a voice and set the pace for new lessons. Automatic chooses a matching Apple voice for each lesson, preferring Premium and Enhanced voices. A named voice applies to lessons in that language. To add voices, choose **More voices…** and use the information button beside **System voice** in **Accessibility → Read & Speak**. Return to Meno after the download finishes.

For an existing video, open its **…** menu and choose **Change narration…**. Preview the opening lines and select **Update narration** to replace that recording. Meno keeps the Astra script, appearance and study history, adjusts the chapter times to the new audio and makes no further model request. You can cancel while Meno works. The current recording stays available until the new one is ready.

Videos, transcripts, passages and self-checks are saved under `~/Library/Application Support/Meno/Videos` on this Mac, outside iCloud history. Replay works offline. **Save a copy** exports a narrated 720p MP4. The interactive controls stay in Meno. Use the video’s **…** menu to make a fresh version as your progress changes or delete the saved one. After changing the material, study plan or goal, you can remove older videos from the course’s Videos sheet. Deleting a course removes its local videos.

The offline demo cannot generate videos. To test the built app with GPT-6.3 Astra on your selected ChatGPT plan, run the command below with a new output path. It uses the built-in Raft example in a temporary course and checks the saved video and audio tracks.

```sh
apps/macos/build/Meno.app/Contents/MacOS/Meno --video-sample "$HOME/Downloads/Meno-Raft-Astra.mp4" --with-chatgpt
```

### Study goals and iPad

Choose **Courses → … → Study goal**. Existing courses keep Deeper understanding. Exam readiness uses four-option questions and requires four consecutive independent correct choices for each concept. It does not predict an exam score.

The [iPad project and iCloud setup](apps/ipad/README.md) share the Mac engine. Provisioned builds offer manual sync in Settings. Study history stays local until you choose to sync.

## Study your own material

To use the terminal for your own courses, install the command from the checkout. Make sure Cargo's bin directory (`~/.cargo/bin` by default) is on your `PATH`.

```sh
cargo install --locked --path crates/cli
```

Set up a model in your shell. With Anthropic, set `ANTHROPIC_API_KEY`. For OpenAI, set `MENO_PROVIDER=openai`, `OPENAI_API_KEY`, and `MENO_MODEL` to a model that supports strict JSON Schema output. For another OpenAI-compatible server, also set `OPENAI_BASE_URL` to its API base URL and provide a key if the server requires one.

```sh
meno start "how rainbows form"
```

You can give `meno start` a public article URL, a link to a PDF, or a local text, Markdown, or PDF file. Wrap paths and topics with spaces in quotes. For a topic alone, the model writes the source.

A source can be up to 400,000 characters, which is roughly 130 pages. Long sources are read in parts, so a study guide or a textbook chapter takes longer to build than an article. Split anything larger into one course per chapter. A scanned PDF has no text to read, so convert it to text first.

Your first session starts with a short check of what you know. Type `:skip` during that check to start from the material. Use `:q` to stop and `meno study` to pick up again. `meno status` shows your skill map, and `meno courses` lists saved courses and their IDs. To study a particular course, run `meno study --course ID`. When the source for a concept is shown, you can type a question about it; it is answered from that source or not at all. `meno known` lists what you understand across all your courses; a new course is matched against it, so its first check starts from what you already know.

`meno add ID "more on financing"` adds to a course; it takes a URL, a file, or a few words on what else to cover. `meno areas` lists the parts of a course, `meno aside ID "Elections"` sets one aside (a concept's name works too), and `meno back ID "Elections"` returns it. To tidy up, rename a course with `meno rename ID "New name"`, hide it with `meno archive ID`, and bring it back with `meno restore ID`. `meno courses --archived` lists what you have put away. `meno delete ID --yes` removes a course and its study history for good.

## Track your progress

The skill map shows what’s due, what you’ve mastered, and which concepts depend on one another. Select a concept in the macOS app to see its next review, read the source, or practice it.

![Meno’s skill map showing six concepts and their prerequisites in the Raft course](docs/screenshots/skill-map.png)

## Data and model requests

Courses, study history, and progress live in a local SQLite database. On the CLI, the default is `~/.local/share/meno/meno.db` when `XDG_DATA_HOME` is unset. Set `MENO_DB` or pass `--db PATH` to use a different file. The macOS app shows its database location in **Settings** and stores API keys and ChatGPT credentials in the macOS Keychain.

When you study your own material, Meno sends course text and your answers to the model endpoint you configure. The offline demo uses an included sample and an offline grader and discards progress when you exit.

## Development

The SwiftUI app and the CLI share the Rust engine. It uses FSRS to schedule reviews and a prerequisite graph to track what each concept depends on.

- [Contributing](CONTRIBUTING.md)
- [Engine design](DESIGN.md)
- [Security reporting](SECURITY.md)
- [MIT license](LICENSE)
