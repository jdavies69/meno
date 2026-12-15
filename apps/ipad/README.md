# Meno on iPad

The iPadOS 17 app uses the local MenoUI package, the same UniFFI bindings, Rust reducer and SQLite store as macOS. It keeps one local database in Application Support. The files picker reads documents while their security scope is available. There is no startup demo override. A hosted tutor still needs a connection to generate and grade new questions.

## Build

With Xcode selected and the Rust arm64 iOS and simulator standard libraries available, run these commands from the repository root. Generate the XCFramework before opening the project. A later macOS-only engine build replaces it with a single slice.

```sh
CARGO_BUILD_JOBS=2 nice -n 15 apps/macos/scripts/build-engine.sh --apple
nice -n 15 xcodebuild -project apps/ipad/Meno.xcodeproj -scheme Meno \
  -destination 'generic/platform=iOS Simulator' -jobs 2 CODE_SIGNING_ALLOWED=NO build
```

Device sync needs a provisioned app ID and CloudKit container on the same team for both platforms. The project uses manual signing with no team selected. The example identifiers are app.meno.Meno and iCloud.app.meno.Meno. No credentials or profiles ship in this repository. The macOS bundle script accepts MENO_CLOUDKIT=1, MENO_PROFILE and MENO_SIGN_IDENTITY for a provisioned build. Ordinary ad-hoc builds keep the cloud action unavailable.

## Sync and recovery

Use **Settings → iCloud & recovery → Sync now** on each device. Sync the originating device first. Newly enrolled local courses get independent IDs, so separately imported copies stay separate. Sync again after offline study or an interrupted exchange. No background subscriptions or automatic uploads are enabled.

Sync covers all courses, including archived ones, their source material, model-generated content, transcripts and progress. Provider credentials, sign-in data and local preferences are excluded. The app binds a database to the first CloudKit user identity and refuses a different one. The private MenoHistoryV1 zone holds immutable MenoRevision records with one history asset each. The record name is its SHA-256 digest. Downloads page through zone changes from the beginning. The first version favors recovery over storage efficiency and transfers full history snapshots. Large libraries may be expensive to transfer or exceed iCloud limits.

The SQLite journal stores version 1 snapshots and their parent hashes. Local work is captured before import. Invalid versions, incomplete ancestry, duplicate event IDs, invalid source anchors and failed replays abort the transaction. The reducer rebuilds review rows at their closing event positions. Event sequence numbers are local and can change during import.

Concurrent branches are ordered by event count and then revision hash. Independent study attempts can be appended as intact branches after a shared tutoring history and checked by replay. Conflicting answers, repeated questions and incompatible edits retain alternate versions for recovery. The selected projection is deterministic across delivery orders. A course deletion wins over stale edits. Missing CloudKit records never stand for deletions. Earlier revisions remain available, including the last local state before deleting a synced course. **Recover a copy** creates a separate course with its own identity. There is no permanent cloud purge or retention limit in this version.

Use the current engine on all devices. Old courses default to Deeper understanding. Older binaries cannot consume new study-goal events. The local self-test uses only disposable stores and a synthetic account string. It never invokes CloudKit.
