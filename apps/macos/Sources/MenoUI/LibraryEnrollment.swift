import MenoEngine
import SwiftUI

/// Shared by the Settings sheet and the isolated host review.
struct LibraryEnrollment: View {
    @Bindable var model: AppModel
    var blocked = false
    @Binding var reviewing: Bool
    @State private var showVersions = false

    private func bytes(_ count: Int64) -> String {
        count == 0 ? "0 bytes" : ByteCountFormatter.string(fromByteCount: count, countStyle: .file)
    }

    var body: some View {
        #if os(iOS) || MENO_PAD_CHECK
        if showVersions {
            VStack(alignment: .leading, spacing: 12) {
                Button { showVersions = false } label: {
                    Label("Back to iCloud", systemImage: "chevron.left")
                }.buttonStyle(SubtleButtonStyle())
                Text("Recover a copy offline").font(.headline)
                RecoveryList(versions: model.versions, enabled: model.canSync && !blocked, reviewing: $reviewing) { version in
                    showVersions = false
                    Task { await model.recover(version) }
                }
            }
        } else { overview }
        #else
        overview
        #endif
    }

    private var overview: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let local = model.library {
                Label(local.bound ? "Linked library" : "Set up iCloud", systemImage: "icloud")
                    .font(.headline)
                if local.bound {
                    Text("Changes stay on this device until you sync. Review and confirm each transfer.")
                } else if local.active + local.archived == 0 && local.pending == 0 {
                    Text("Adding a second device? Finish syncing your first device, then use the same iCloud account here.")
                } else {
                    Text("Start on the device with your courses. Then review and confirm on your other device using the same iCloud account.")
                }
                VStack(alignment: .leading, spacing: 6) {
                    Text("On this device").font(.subheadline.bold())
                    Text("\(local.active) active · \(local.archived) archived · \(local.transcripts) transcript entries")
                    Text("\(bytes(local.sourceBytes)) of source text")
                    Divider()
                    Group {
                        if local.pending == 0 {
                            Text("No pending local versions")
                        } else {
                            Text("\(local.pending) pending \(local.pending == 1 ? "version" : "versions") · \(bytes(local.uploadBytes)) of local history data")
                        }
                    }.fontWeight(.medium)
                    Text("Each version includes a full course snapshot. Actual transfer and temporary space can differ after checking iCloud.")
                        .font(.footnote).foregroundStyle(.secondary)
                    if let ms = local.completed {
                        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
                        Text("Last completed sync \(date.formatted(date: .abbreviated, time: .standard))")
                    } else {
                        Text("No completed sync recorded on this device")
                    }
                    if local.unfinished {
                        Label("Previous transfer unconfirmed. Review to resume.", systemImage: "arrow.clockwise")
                    }
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 10))
                Text("The entire library syncs both ways, including archived courses, source material, tutor conversations, answers, grades and recoverable deleted versions. Keys and account credentials stay on this device.")
                Text(local.active + local.archived == 0 && local.pending == 0
                     ? "Expect a download from your other device. The size is unknown until sync. An empty device won’t erase other courses."
                     : "Download size is unknown until sync. Imports and repairs can transfer the whole library. Separate copies stay separate.")
                    .foregroundStyle(.secondary)
            }
            if !model.syncNote.isEmpty && model.syncNote != "Synced" {
                Text(model.syncNote).fontWeight(.medium).accessibilityLabel("Sync status. " + model.syncNote)
            }
            #if os(iOS) || MENO_CLOUDKIT || MENO_PRIVATE_REVIEW
            if model.canCancelTransfer {
                HStack {
                    ProgressView().controlSize(.small)
                    Button(model.checkingAccount ? "Cancel review" : "Stop sync") { model.cancelSync() }
                        .disabled(model.stopping)
                        .keyboardShortcut(.cancelAction)
                }
            } else if let id = model.approvalID {
                Label(model.library?.bound == true ? "Linked iCloud account verified" : "Current iCloud account available",
                      systemImage: "checkmark.circle")
                    .font(.headline)
                Text("Check the Apple Account in system settings. Confirming links this library to that account and exchanges private history now. Stopping keeps completed transfers.")
                ViewThatFits(in: .horizontal) {
                    HStack { actions(id) }
                    VStack(alignment: .leading) { actions(id) }
                }
            } else if !model.syncing {
                Text("Review checks your iCloud account only. Nothing transfers until you confirm.")
                    .foregroundStyle(.secondary)
                Button("Review iCloud sync") { Task { await model.reviewSync() } }
                    #if os(iOS) || MENO_PAD_CHECK
                    .buttonStyle(SecondaryButtonStyle())
                    #endif
                    .keyboardShortcut("i", modifiers: [.command, .shift])
                    .disabled(!model.canSync || blocked || reviewing)
                if !model.canSync { Text("Finish your current task or clear the answer before syncing.") }
            }
            #else
            Text("Sync requires a build signed for CloudKit. Local recovery works offline.")
            #endif
            if !model.versions.isEmpty && model.approvalID == nil && !model.syncing {
                #if os(iOS) || MENO_PAD_CHECK
                Button("Recover a copy offline") { showVersions = true }
                    .keyboardShortcut("r", modifiers: [.command, .shift])
                    .buttonStyle(SecondaryButtonStyle())
                    .disabled(blocked)
                #else
                DisclosureGroup("Recover a copy offline") {
                    RecoveryList(versions: model.versions, enabled: model.canSync && !blocked, reviewing: $reviewing, preview: model.previewHistory) { version in
                        Task { await model.recover(version) }
                    }
                }
                #endif
            }
        }
        .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder private func actions(_ id: UUID) -> some View {
        Button("Cancel") { model.cancelSync() }.keyboardShortcut(.cancelAction)
        Button("Confirm and sync entire library") { Task { await model.confirmSync(id) } }
            .buttonStyle(.borderedProminent)
            .disabled(!model.canSync || blocked)
            .keyboardShortcut("s", modifiers: [.command, .shift])
    }
}
