# Private sync validation

This checklist is for a separately authorized development-device run. Host tests need no iCloud access. Keep test data separate from production, including on macOS where the regular application resolves a profile outside the bundle. Never point a test at a real library. Use disposable devices or OS users, dedicated development identities and a private development container isolated from real data. A different bundle ID alone does not isolate a macOS library.

## Offline host check

The Rust integration target sync_cost uses temporary SQLite and in-memory stores. Run with SYNC_DAYS set to 4 first, then 12, 32 or 64, one Cargo job and one Rust test thread. The output fields after COST are transport, phase, session count, downloaded envelopes and bytes, uploaded envelopes and bytes, bridge payload bytes and process CPU microseconds on macOS. Legacy and delta use the same V1 study events. Set CARGO_NET_OFFLINE=true.

The macOS harness supplies MockZone to the production CloudHistory actor. Build only in a disposable source copy with the existing cached dependencies and an empty temporary directory. After checking system pressure, on Apple Silicon use the following commands from the repository root.

```sh
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 RAYON_NUM_THREADS=1
export TMPDIR="$(mktemp -d)/"
SYNC_DAYS=4 nice -n 15 cargo test --offline --locked -j1 --test sync_cost -- --nocapture --test-threads=1
nice -n 15 apps/macos/scripts/build-engine.sh
nice -n 15 apps/macos/scripts/build-engine.sh --mac-build
app=apps/macos
generation=$(readlink "$app/Frameworks/Current")
out=$app/.build/verified/$generation/arm64-apple-macosx/debug
nice -n 15 swiftc -j 1 -parse-as-library -I "$out/Modules" \
  -I "$app/Frameworks/$generation/MenoEngineFFI.xcframework/macos-arm64/Headers" \
  -L "$out" -lmeno_ffi "$out/MenoEngine.build/MenoEngine.swift.o" \
  "$app/Sources/MenoUI/CloudHistory.swift" "$app/Sources/MenoUI/EngineClient.swift" \
  "$app/Tests/HistoryHarness.swift" -o "$TMPDIR/HistoryHarness"
nice -n 15 "$TMPDIR/HistoryHarness"
```

## Signed hardware checks still outstanding

1. On an isolated build host with Xcode, existing Rust iOS targets and authorized development profiles, build the framework with the Apple slices from the iPad README. Verify the two signed clients share the intended development container, private database and compatible V1 schema. Confirm the app resolves only a disposable database. Record OS, build hashes, profile environment and timestamps. Do not log account IDs, asset data or tokens.
2. Use device A and device B with the same disposable iCloud identity, subscriptions and notifications disabled. Start with empty stores. On A create a fictional offline course and sync. On B tap **Settings → iCloud & recovery → Review iCloud sync**. Verify that preview sends no assets. Cancel, then review again and choose **Confirm and sync entire library**. Compare title, goal, progress and version count. Repeat twice, then force quit and repeat. In a development-only transport trace count headers, asset reads, saves and errors. After confirmed echoes, expect zero asset reads or saves on unchanged syncs.
3. Disconnect both. Answer separate new questions, then reconnect A and B and sync A → B → A → B. Compare ordered questions, answers, goals, reviews and recovery versions, ignoring SQLite row numbers. Repeat with contradictory answers to one pending probe and a goal flip. Verify the deterministic branch, visible conflict and separate recovered copy. Archive and restore that copy and verify both peers.
4. Use the prior V1 build on one device and the new client on the other. Start from a disposable pre-sync database with a known event count. Test upgrade, offline rename in the older build, sync from each and upgrade again. Confirm every historical digest is recoverable. Never open a database with an older binary that cannot interpret its study events.
5. Queue three revisions. With a debug stop immediately after the first confirmed save, disconnect and relaunch. Only the remaining records should need saving. Repeat after server success but before the receipt. Confirm one immutable copy per digest. Check the record-already-exists path compares bytes before acknowledgement.
6. Interrupt after staging the last page and before syncFinish. Reopen, verify the old cursor and local projection, then retry. Interrupt immediately after syncFinish and before push. The imported projection must survive and unsent records must drain on retry.
7. In a development-only transport shim, expire the stored token once, omit one asset, change a tag, deliver the child before its parent, then inject an unknown revision. Verify one full rescan on expiration, no cursor advance on invalid input, no reinterpretation as a course deletion, and convergence once valid records arrive. Simulate zone recreation and explicit tombstones separately. Do not delete real server records.
8. Inject an account switch during page delivery and after a save using the shim. If separately authorized, repeat with two disposable test identities on dedicated devices. Confirm the original database refuses the second identity before any upload, the second container has no history, and returning to the first identity reconciles the in-flight record without duplicates.
9. Exercise background suspension, Airplane Mode, throttling, low storage, a large source and an interrupted asset download. Verify readable failure messages and offline study. Measure peak memory, time, real network bytes and request counts in Instruments. Keep synthetic evidence local. A failed step blocks a device-validation claim.

### Item 9 · Interrupted libraries and capacity

For the offline host regression, substitute SpaceHarness.swift for HistoryHarness.swift in the host compile above and use a distinct output executable. Run it once with --small and then without flags. Use the refreshed engine and generated Swift bindings together. The baseline comparison alone defines SPACE_BASELINE to omit tests of the new local cache API. Each run creates its own temporary directory. The mock uses three headers per page to force pagination. Its asset bytes exclude all CloudKit metadata and network overhead.

For separately authorized hardware validation on two disposable devices, complete steps 1–8 first. Use the development container only. Keep production stores and personal accounts out of the test.

1. Seed A with two written courses, an archived sample with grades and an archived notebook of about 110 KiB. Record the four local counts, pending versions, UTF-8 bytes and last completed sync. Compare with a read-only ledger in the test build. Check that preview and cancel send no assets.
2. Confirm on A, join B and run two unchanged exchanges. Record wall time, CPU, memory high-water mark, temporary volume space, SQLite and journal growth, zone pages, identity checks, asset reads and writes, and actual network bytes in Instruments. Separate metadata traffic from assets. Repeat after one grade, five individually synced grades, then five grades before one sync. Each version can include the full course.
3. Use a development shim to force three-header pages. On a fresh B stop after two pages using Airplane Mode, then repeat with background suspension, termination and a simulated throttle. Respect the server retry interval. Reopen, verify the prior cursor, last success and grades, then retry. Six unchanged tagged assets should be reusable if the interrupted pass persisted. Change one tag and expect one additional download. Record what CloudKit actually retains after suspension.
4. With a test-only capacity override, try less than 16 MiB free, space sufficient for the largest individual asset but insufficient for the accumulated batch, and a drop just before commit. Do not fill a real volume. Check the free-space message, no partial projection and no new completion date. Verify an offline answer still works when the database has room. Restore capacity and confirm once. Interrupt an upload after the first receipt and check that only the outstanding version is sent.
5. Simulate a missing or truncated asset, two cycling tokens, a changed account and a token expiration in separate passes. No failed pull should publish a partial course. Return to the original account and retry. An expired committed cursor permits one complete scan. Confirm that abandoned records absent from the new feed never appear. Compare both devices by event identity, question, answer, grade, schedule, archive and recoverable branch. Check cleanup of staged rows after success. Record only aggregate evidence.

The host check cannot establish CKAsset lifetime, OS background behavior, true low-volume write failure, network cost, provisioning or iOS memory pressure. Any unexplained difference blocks a device claim.
