import MenoEngine
import SwiftUI

#if os(macOS)
import AppKit
#endif

/// Model, data and preferences. Reached from the gear in the corner or ⌘,.
struct SettingsView: View {
    @Bindable var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var key = ""
    @State private var keyNote: String?
    @State private var path = ""

    private var settings: SettingsStore { model.settings }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Settings").font(.ui(15, weight: .semibold))
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(SecondaryButtonStyle())
                    .keyboardShortcut(.defaultAction)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
            Rectangle().fill(Palette.hairline).frame(height: 1)

            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    if model.demo {
                        Text("Demo mode: the offline sample model and a temporary database. Nothing is read from or saved to your settings, and the database is deleted when you quit.")
                            .font(.ui(12.5))
                            .foregroundStyle(Palette.info)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 9)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Palette.info.tint, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    }
                    modelSection
                    dataSection
                    preferences
                }
                .padding(20)
            }
        }
        .frame(width: 540, height: 640)
        .background(Palette.page)
        .font(.ui(13))
        .foregroundStyle(Palette.foreground)
        .preferredColorScheme(settings.appearance.scheme)
        .onAppear { path = model.demo ? model.databasePath : settings.databasePath }
    }

    // MARK: Model & provider

    private var modelSection: some View {
        @Bindable var settings = settings
        return Section(title: "Model & provider") {
            Row("Provider") {
                Picker("Provider", selection: $settings.provider) {
                    ForEach(ProviderChoice.allCases) { Text($0.label).tag($0) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .onChange(of: settings.provider) {
                    key = ""
                    keyNote = nil
                    model.applyModel()
                }
            }
            Row("API key") {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        SecureField(keyPlaceholder, text: $key)
                            .textFieldStyle(.roundedBorder)
                            .onSubmit(saveKey)
                        Button("Save", action: saveKey).disabled(key.trimmingCharacters(in: .whitespaces).isEmpty)
                        if settings.hasStoredKey[settings.provider] == true {
                            Button("Remove") {
                                key = ""
                                keyNote = settings.storeKey("", for: settings.provider) ? "Removed from the keychain." : "The keychain refused."
                                model.applyModel()
                            }
                        }
                    }
                    Text(keyNote ?? keyHelp).font(.ui(11.5)).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true)
                }
            }
            Row("Model") {
                TextField(defaultModel(provider: settings.provider == .anthropic ? .anthropic : .openAiCompatible) ?? "The model name your server expects", text: $settings.modelOverride)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit { model.applyModel() }
            }
            Row("Base URL") {
                TextField(settings.provider == .anthropic ? "https://api.anthropic.com" : "https://api.openai.com/v1", text: $settings.baseURL)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit { model.applyModel() }
            }
            if settings.provider == .anthropic {
                Row("Refusals") {
                    Toggle("Fall back to another model when a request is refused", isOn: $settings.refusalFallback)
                        .onChange(of: settings.refusalFallback) { model.applyModel() }
                }
            }
            Row("Status") {
                HStack(spacing: 7) {
                    Circle().fill(model.modelStatus?.ready == true ? Palette.success : Palette.warning).frame(width: 7, height: 7)
                    Text(model.modelStatus.map { $0.ready ? $0.description : ($0.problem ?? "No model") } ?? "Not started")
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
            }
        }
        .disabled(model.demo)
        .onDisappear { model.applyModel() }
    }

    private var keyPlaceholder: String {
        settings.hasStoredKey[settings.provider] == true ? "A key is stored. Enter a new one to replace it." : "Paste your key"
    }

    private var keyHelp: String {
        if settings.usingEnvironmentKey {
            return "Using \(settings.provider.environmentKey) from the environment. Save a key here to keep one in the keychain instead."
        }
        return "Kept in your macOS keychain. It is never written to a file or to the database."
    }

    private func saveKey() {
        guard !key.trimmingCharacters(in: .whitespaces).isEmpty else { return }
        if settings.storeKey(key, for: settings.provider) {
            keyNote = "Saved to the keychain."
            key = ""
        } else {
            keyNote = "The keychain refused to store the key."
        }
        model.applyModel()
    }

    // MARK: Engine & data

    private var dataSection: some View {
        Section(title: "Engine & data") {
            Row("Database") {
                VStack(alignment: .leading, spacing: 6) {
                    TextField(defaultDatabasePath(), text: $path)
                        .textFieldStyle(.roundedBorder)
                        .font(.mono(11.5))
                        .disabled(model.demo)
                        .onSubmit(useDatabase)
                    HStack(spacing: 8) {
                        #if os(macOS)
                        Button("Reveal in Finder") {
                            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: model.databasePath)])
                        }
                        .disabled(model.databasePath.isEmpty)
                        #endif
                        if !model.demo && path != settings.databasePath {
                            Button("Use this database", action: useDatabase)
                        }
                        if !model.demo && settings.databasePath != defaultDatabasePath() {
                            Button("Use the default") {
                                path = defaultDatabasePath()
                                useDatabase()
                            }
                        }
                    }
                    Text("One SQLite file holds every course and an append-only log of everything you have done. All progress is replayed from that log.")
                        .font(.ui(11.5))
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Row("Checks") {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        Button("Optimise FSRS parameters") { Task { await model.optimise() } }
                        Button("Check calibration") { Task { await model.checkCalibration() } }
                    }
                    HStack(spacing: 8) {
                        Button("Verify event-log replay") { Task { await model.verifyReplay() } }
                        if model.reportRunning { ProgressView().controlSize(.small) }
                    }
                    if let report = model.report {
                        Text(report)
                            .font(.mono(11.5))
                            .lineSpacing(2)
                            .foregroundStyle(Palette.foreground.opacity(0.85))
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    } else {
                        Text("These run on the active course\(model.active.map { ", \($0.title)" } ?? "").")
                            .font(.ui(11.5))
                            .foregroundStyle(Palette.muted)
                    }
                }
                .disabled(model.active == nil || model.reportRunning)
            }
        }
    }

    private func useDatabase() {
        let chosen = path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !model.demo, !chosen.isEmpty, chosen != settings.databasePath else { return }
        settings.databasePath = (chosen as NSString).expandingTildeInPath
        path = settings.databasePath
        settings.lastCourse = nil
        Task { await model.start() }
    }

    // MARK: Preferences

    private var preferences: some View {
        @Bindable var settings = settings
        return Section(title: "Preferences") {
            Row("Answering") {
                Toggle("Ask how sure I am (1–5) with each answer", isOn: $settings.showConfidence)
            }
            Row("Appearance") {
                Picker("Appearance", selection: $settings.appearance) {
                    ForEach(Appearance.allCases) { Text($0.label).tag($0) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(maxWidth: 240)
            }
        }
    }
}

private struct Section<Content: View>: View {
    let title: String
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Eyebrow(text: title)
            Card(padding: 14) {
                VStack(alignment: .leading, spacing: 13) { content }
            }
        }
    }
}

private struct Row<Content: View>: View {
    let label: String
    @ViewBuilder var content: Content

    init(_ label: String, @ViewBuilder content: () -> Content) {
        self.label = label
        self.content = content()
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(label).foregroundStyle(Palette.muted).frame(width: 84, alignment: .leading)
            content.frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
