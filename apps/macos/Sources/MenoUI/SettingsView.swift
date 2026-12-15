import MenoEngine
import SwiftUI

#if os(macOS)
import AppKit
#endif

/// Model, data and preferences. Reached from the gear in the corner or ⌘,.
struct SettingsView: View {
    @Bindable var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @State private var key = ""
    @State private var keyProvider: ProviderChoice?
    @State private var keyNote: String?
    @State private var accountNote: String?
    @State private var showAdvanced = false
    @State private var showCustomEndpoint = false
    @State private var hostedNote: String?
    @State private var chatGPTModelIDs: [String]?
    @State private var advancedProvider: ProviderChoice = .openAI
    @State private var advancedKey = ""
    @State private var advancedBase = ""
    @State private var advancedModel = ""
    @State private var advancedFallback = true
    @State private var advancedNote: String?
    @State private var connectionTask: Task<Void, Never>?
    @State private var showingSafety = false
    @State private var reviewingHistory = false
    @State private var activity: ConnectionActivity?

    private enum ConnectionActivity: String {
        case authorizing = "Waiting for ChatGPT sign-in…"
        case testing = "Checking the connection…"
        case signingOut = "Signing out…"
    }

    private var settings: SettingsStore { model.settings }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Settings").font(.ui(15, weight: .semibold))
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(SecondaryButtonStyle())
                    .keyboardShortcut(reviewingHistory || model.approvalID != nil || model.syncing ? nil : .cancelAction)
                    .disabled(activity != nil || model.syncing)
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
                    if !model.demo { historySection }
                    #if !MENO_PRIVATE_REVIEW || !MENO_PAD_CHECK
                    Group {
                        modelSection
                        #if os(macOS)
                        narrationSection
                        #endif
                        dataSection
                        preferences
                    }.disabled(model.syncing)
                    #else
                    preferences.disabled(model.syncing)
                    #endif
                }
                .padding(20)
            }
        }
        #if os(macOS) && MENO_PAD_CHECK
        .frame(width: 375, height: 780)
        #elseif os(macOS)
        .frame(width: 540, height: 640)
        #else
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        #endif
        .background(Palette.page)
        .font(.ui(13))
        .foregroundStyle(Palette.foreground)
        .preferredColorScheme(settings.appearance.scheme)
        .interactiveDismissDisabled(activity != nil || model.syncing)
        .task { await model.loadVersions() }
        .onDisappear {
            if model.approvalID != nil || model.checkingAccount { model.cancelSync() }
        }
        .onAppear {
            model.refreshModelStatus()
            advancedBase = settings.baseURL
            advancedModel = settings.modelOverride
            advancedFallback = settings.refusalFallback
            if ProviderChoice.advancedAPI.contains(settings.provider) {
                advancedProvider = settings.provider
            }
        }
        .onDisappear { connectionTask?.cancel() }
    }

    // MARK: Model & provider

    private var modelSection: some View {
        Section(title: "Model connection") {
            Toggle("Use the offline tutor for all courses", isOn: Binding(
                get: { settings.offlineNotes }, set: { model.setOfflineNotes($0) }))
                .disabled(model.building || model.working || connectionBusy)
            if settings.offlineNotes {
                Text("Local questions use simple facts in your notes. Turn this off to use a connected tutor again.")
                    .fixedSize(horizontal:false, vertical:true)
            } else {
                connections
            }
        }
        .disabled(model.demo)
    }

    private var connections: some View {
        Group {
            chatGPTConnection

            DisclosureGroup("Advanced", isExpanded: $showAdvanced) {
                VStack(alignment: .leading, spacing: 14) {
                    if !ProviderChoice.advancedAPI.contains(settings.provider) {
                        hostedConnection
                        Hairline()
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Use an API key").font(.ui(12.5, weight: .medium))
                        apiKeyConnection
                    }
                    Hairline()
                    DisclosureGroup("Custom endpoint", isExpanded: $showCustomEndpoint) {
                        advancedConnection.padding(.top, 10)
                    }
                    if settings.usingEnvironmentKey, let name = settings.provider.environmentKey {
                        Text("Using \(name) from the environment.").font(.ui(11.5)).foregroundStyle(Palette.muted)
                    } else if settings.storedKeyUnreadable {
                        Text("macOS did not let Meno read the stored key. Quit and reopen Meno to be asked again, or save the key again.")
                            .font(.ui(11.5)).foregroundStyle(Palette.muted)
                    }
                }
                .padding(.top, 10)
            }
            .disabled(connectionBusy)
            .task(id: showAdvanced ? activeChatGPTAccount?.id : nil) {
                await loadChatGPTModels()
            }

            if let activity {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(activity.rawValue).font(.ui(12)).foregroundStyle(Palette.muted)
                    Spacer()
                    if activity == .authorizing { Button("Cancel") { connectionTask?.cancel() } }
                }
            }
        }
        .disabled(model.demo)
    }

    private var connectionBusy: Bool { activity != nil || !model.canChangeConnection }

    private var activeChatGPTAccount: ChatGPTAccount? {
        guard settings.provider == .chatGPT else { return nil }
        return settings.chatGPT.account(settings.chatGPTAccountID)
    }

    private var chatGPTConnection: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let account = activeChatGPTAccount, account.credentials != nil {
                Text("Using your ChatGPT plan").font(.ui(13, weight: .semibold))
                if let email = account.email, !email.isEmpty {
                    Text(email).font(.ui(12)).foregroundStyle(Palette.muted)
                }
                HStack(spacing: 12) {
                    Link("Manage usage", destination: URL(string: "https://chatgpt.com/settings/usage")!)
                    Button("Reconnect") { signIn(account) }.disabled(connectionBusy)
                    Button("Sign out") { signOut(account) }.disabled(connectionBusy)
                }
            } else {
                Button(activeChatGPTAccount?.planConsentRequired == true ? "Enable ChatGPT plan usage" : "Continue with ChatGPT") {
                    signIn(activeChatGPTAccount)
                }
                    .buttonStyle(PrimaryButtonStyle())
                    .disabled(connectionBusy)
                Text("Use an eligible ChatGPT plan to study with Meno.")
                    .font(.ui(11.5)).foregroundStyle(Palette.muted)
            }
            if let accountNote {
                Text(accountNote).font(.ui(11.5)).foregroundStyle(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var enteredKey: String { key.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var detectedProvider: ProviderChoice? { ProviderChoice.detect(key: enteredKey) }

    private var apiKeyConnection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SecureField("Paste your API key", text: $key)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(connectKey)
                    .onChange(of: key) { keyNote = nil }
                Button("Connect", action: connectKey)
                    .disabled(enteredKey.isEmpty || (detectedProvider ?? keyProvider) == nil)
            }
            if let detectedProvider {
                Text("Detected \(detectedProvider.label)").font(.ui(11.5)).foregroundStyle(Palette.muted)
            } else if !enteredKey.isEmpty {
                Picker("Provider", selection: $keyProvider) {
                    Text("Choose provider").tag(nil as ProviderChoice?)
                    ForEach(ProviderChoice.hostedAPI) { Text($0.label).tag(Optional($0)) }
                }
            }
            if let keyNote {
                Text(keyNote).font(.ui(11.5)).foregroundStyle(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(ProviderChoice.hostedAPI.filter { settings.hasStoredKey[$0] == true }) { provider in
                HStack(spacing: 10) {
                    Text("\(provider.label) key saved").foregroundStyle(Palette.muted)
                    Spacer()
                    if settings.provider != provider { Button("Use") { select(provider) } }
                    Button("Remove") {
                        if settings.storeKey("", for: provider) {
                            keyNote = "Removed \(provider.label) key."
                            if settings.provider == provider { model.applyModel(retryStudy: false) }
                        } else {
                            keyNote = "Meno could not remove the key from Keychain."
                        }
                    }
                }
                .font(.ui(12))
            }
        }
    }

    private var hostedConnection: some View {
        let provider = settings.provider
        let options = settings.hostedOptions(for: provider)
        let presets = provider == .anthropicHosted ? HostedModel.anthropic : HostedModel.openAI
        let eligible = provider == .chatGPT ? presets.filter { chatGPTModelIDs?.contains($0.id) == true } : presets
        let models = eligible.isEmpty ? presets : presets.filter { preset in
            preset.id == options.model || eligible.contains { $0.id == preset.id }
        }
        return VStack(alignment: .leading, spacing: 9) {
            Picker("Model", selection: hostedBinding(\.model, for: provider)) {
                ForEach(models) { Text($0.title).tag($0.id) }
            }
            if provider == .chatGPT || provider == .openAIHosted {
                Picker("Reasoning", selection: hostedBinding(\.reasoning, for: provider)) {
                    ForEach(OpenAIReasoning.allCases) { Text($0.title).tag($0) }
                }
                Picker("Speed", selection: hostedBinding(\.speed, for: provider)) {
                    ForEach(options.speeds) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented)
                if options.speed != .standard {
                    Text(provider == .chatGPT
                         ? "Faster modes can use your ChatGPT plan or credits faster."
                         : "Fast and Ultrafast have higher API rates.")
                        .font(.ui(11.5)).foregroundStyle(Palette.muted)
                }
            }
            if model.modelStatus?.ready == true || activeChatGPTAccount?.credentials != nil {
                HStack(spacing: 10) {
                    if let status = hostedNote ?? model.modelStatus?.description {
                        Text(status).font(.ui(11.5)).foregroundStyle(Palette.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer()
                    Button("Check model") { checkHostedModel(provider) }
                }
            }
        }
    }

    private func hostedBinding<T>(_ path: WritableKeyPath<HostedModelOptions, T>, for provider: ProviderChoice) -> Binding<T> {
        Binding {
            settings.hostedOptions(for: provider)[keyPath: path]
        } set: { value in
            var options = settings.hostedOptions(for: provider)
            options[keyPath: path] = value
            if !options.speeds.contains(options.speed) { options.speed = .standard }
            settings.setHostedOptions(options, for: provider)
            hostedNote = nil
            model.applyModel(retryStudy: false)
        }
    }

    private func loadChatGPTModels() async {
        chatGPTModelIDs = nil
        guard showAdvanced, let account = activeChatGPTAccount, account.credentials != nil else { return }
        do {
            let token = try await settings.chatGPT.accessToken(for: account.id)
            let ids = try await ChatGPTAuth.availableModelIDs(accessToken: token)
            guard !Task.isCancelled, activeChatGPTAccount?.id == account.id else { return }
            chatGPTModelIDs = ids
        } catch {
            // Keep the supported presets available if catalog lookup is unavailable.
        }
    }

    private func checkHostedModel(_ provider: ProviderChoice) {
        guard !connectionBusy else { return }
        hostedNote = nil
        activity = .testing
        connectionTask = Task {
            defer { finishConnection() }
            do {
                var config = settings.modelConfig()
                if provider == .chatGPT, let id = settings.chatGPTAccountID {
                    let token = try await settings.chatGPT.accessToken(for: id)
                    config = settings.modelConfig(for: .chatGPT, credential: token, accountID: id)
                }
                hostedNote = try await verify(config)
            } catch {
                hostedNote = describe(error)
            }
        }
    }

    private var advancedConnection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Picker("Provider", selection: $advancedProvider) {
                ForEach(ProviderChoice.advancedAPI) { Text($0.label).tag($0) }
            }
            .onChange(of: advancedProvider) { advancedKey = "" }
            Row("Model") {
                TextField(defaultModel(provider: advancedProvider.engineProvider) ?? "Model ID", text: $advancedModel)
                    .textFieldStyle(.roundedBorder)
            }
            Row("Base URL") {
                TextField(advancedProvider == .anthropic ? "https://api.anthropic.com" : "https://api.openai.com/v1", text: $advancedBase)
                    .textFieldStyle(.roundedBorder)
            }
            Row("API key") {
                HStack(spacing: 8) {
                    SecureField(settings.hasStoredKey[advancedProvider] == true ? "Key saved" : "Optional for local servers", text: $advancedKey)
                        .textFieldStyle(.roundedBorder)
                    if settings.hasStoredKey[advancedProvider] == true {
                        Button("Remove") {
                            if settings.storeKey("", for: advancedProvider) {
                                advancedKey = ""
                                advancedNote = nil
                                if advancedProvider == settings.provider { model.applyModel(retryStudy: false) }
                            } else {
                                advancedNote = "Meno could not remove the key from Keychain."
                            }
                        }
                    }
                }
            }
            if advancedProvider == .anthropic {
                Toggle("Use Anthropic’s fallback model when a request is refused", isOn: $advancedFallback)
            }
            Button("Use configuration") {
                advancedNote = nil
                let entered = advancedKey.trimmingCharacters(in: .whitespacesAndNewlines)
                guard entered.isEmpty || settings.storeKey(entered, for: advancedProvider) else {
                    advancedNote = "Meno could not save the key to Keychain."
                    return
                }
                advancedKey = ""
                settings.baseURL = advancedBase
                settings.modelOverride = advancedModel
                settings.refusalFallback = advancedFallback
                select(advancedProvider)
            }
            if let advancedNote {
                Text(advancedNote).font(.ui(11.5)).foregroundStyle(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func connectKey() {
        guard !connectionBusy, !enteredKey.isEmpty, let provider = detectedProvider ?? keyProvider else { return }
        let value = enteredKey
        keyNote = nil
        activity = .testing
        connectionTask = Task {
            defer { finishConnection() }
            do {
                _ = try await verify(settings.modelConfig(for: provider, credential: value))
                guard settings.storeKey(value, for: provider) else {
                    throw ChatGPTError("Meno could not save the key to Keychain.")
                }
                key = ""
                keyProvider = nil
                select(provider)
            } catch is CancellationError {
                return
            } catch {
                keyNote = describe(error)
            }
        }
    }

    private func signIn(_ previous: ChatGPTAccount?) {
        guard !connectionBusy else { return }
        accountNote = nil
        activity = .authorizing
        connectionTask = Task {
            defer { finishConnection() }
            do {
                let account = try await settings.chatGPT.authorize(previous: previous) { url in
                    await withCheckedContinuation { done in
                        openURL(url) { done.resume(returning: $0) }
                    }
                }
                guard let credentials = account.credentials else {
                    try await settings.chatGPT.save(account)
                    if activeChatGPTAccount?.id == account.id { model.applyModel(retryStudy: false) }
                    accountNote = "ChatGPT plan usage is disabled for this account. Enable it in ChatGPT or connect an API key."
                    return
                }
                activity = .testing
                _ = try await verify(settings.modelConfig(for: .chatGPT, credential: credentials.accessToken, accountID: account.id))
                try await settings.chatGPT.save(account)
                activate(account)
            } catch is CancellationError {
                return
            } catch {
                accountNote = describe(error)
            }
        }
    }

    private func signOut(_ account: ChatGPTAccount) {
        guard !connectionBusy else { return }
        accountNote = nil
        activity = .signingOut
        if settings.chatGPTAccountID == account.id {
            settings.chatGPTAccountID = nil
            if settings.provider == .chatGPT { model.applyModel(retryStudy: false) }
        }
        connectionTask = Task {
            defer { finishConnection() }
            do {
                if try await settings.chatGPT.signOut(account.id) == false {
                    accountNote = "Signed out on this Mac. Open ChatGPT settings to disconnect Meno if you want to revoke access there."
                }
            } catch {
                accountNote = describe(error)
            }
        }
    }

    private func verify(_ config: ModelConfig) async throws -> String {
        let description = try await Task.detached(priority: .userInitiated) { try testModel(config: config) }.value
        try Task.checkCancellation()
        return description
    }

    private func activate(_ account: ChatGPTAccount) {
        settings.chatGPTAccountID = account.id
        select(.chatGPT)
    }

    private func select(_ provider: ProviderChoice) {
        hostedNote = nil
        settings.provider = provider
        model.applyModel()
    }

    private func finishConnection() {
        activity = nil
        connectionTask = nil
    }

    // MARK: Engine & Data

    private var historySection: some View {
        Section(title: "iCloud & recovery") {
            Button("Local safety copies…") { showingSafety = true }
                .disabled(model.syncing || activity != nil)
                .sheet(isPresented:$showingSafety) {
                    VStack {
                        HStack { Spacer(); Button("Done") { showingSafety=false } }
                        ScrollView {
                            LocalSafetyView(vault:LocalSafety(path:model.databasePath.isEmpty ? settings.databasePath : model.databasePath),
                                            canSave:!model.databasePath.isEmpty,prepare:{ include in
                                guard !model.syncing, !model.working, !model.building else { throw CopyFault.busy }
                                if include && (model.drafts.warning != nil || ((!model.draft.isEmpty || model.picked != nil) && !model.drafts.saved)) { throw CopyFault.draft }
                            })
                        }
                    }.padding()
                    #if os(macOS)
                    .frame(width:500,height:580)
                    #endif
                }
            LibraryEnrollment(model: model, blocked: activity != nil, reviewing: $reviewingHistory)
        }
    }

    private var dataSection: some View {
        Section(title: "Engine & Data") {
            #if os(macOS)
            Row("Database") {
                Button {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: model.databasePath)])
                } label: {
                    Text("Reveal in Finder")
                        .underline()
                }
                .buttonStyle(.link)
                .foregroundStyle(Palette.primary)
                .disabled(model.databasePath.isEmpty)
                .opacity(model.databasePath.isEmpty ? 0.45 : 1)
            }
            #endif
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

    #if os(macOS)
    private var narrationSection: some View {
        @Bindable var settings = settings
        return Section(title: "Video narration") {
            NarrationControls(options: $settings.narration)
        }
    }
    #endif

    // MARK: Preferences

    private var preferences: some View {
        @Bindable var settings = settings
        return Section(title: "Preferences") {
            Row("Answering") {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle("Ask how sure I am (1–5) with each answer", isOn: $settings.showConfidence)
                    Toggle("Multiple choice: pick from four answers", isOn: $settings.multipleChoice)
                        .onChange(of: settings.multipleChoice) { model.applyAnswering() }
                    Text("Applies to Deeper understanding from the next question. Exam readiness always uses four choices. Change the study goal in Courses.")
                        .font(.ui(11.5))
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Row("Keyboard") {
                Toggle("Press Return to check written answers", isOn: $settings.returnChecksAnswer)
                    .help("When off, Shift–Return checks your answer. Use the other shortcut to insert a line break.")
            }
            #if os(macOS) && !MENO_PAD_CHECK
            Row("Reminders") {
                Toggle("Show reviews due on the Dock icon", isOn: $settings.dockBadge)
                    .onChange(of: settings.dockBadge) { _, _ in model.updateDockBadge() }
            }
            #endif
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
            SectionLabel(text: title)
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
        #if os(iOS) || MENO_PAD_CHECK
        let layout = AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
        #else
        let layout = AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 12))
        #endif
        return layout {
            Text(label).foregroundStyle(Palette.muted).frame(width: 84, alignment: .leading)
            content.frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
