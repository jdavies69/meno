import MenoEngine
import SwiftUI

/// Shared study surface with native navigation for each device.
public struct RootView: View {
    @Bindable var model: AppModel

    public init(model: AppModel) {
        self.model = model
    }

    public var body: some View {
        Group {
            #if os(iOS) || MENO_PAD_CHECK
            NavigationSplitView {
                List(selection: Binding<AppModel.Tab?>(
                    get: { model.tab }, set: { if let tab = $0 { model.tab = tab } }
                )) {
                    Label("Study", systemImage: "book").tag(AppModel.Tab.study)
                    Label("Skill Map", systemImage: "point.3.connected.trianglepath.dotted").tag(AppModel.Tab.map)
                    Label("Courses", systemImage: "books.vertical").tag(AppModel.Tab.courses)
                }
                .navigationTitle("Meno")
                .toolbar {
                    Button { model.showSettings = true } label: {
                        Label("Settings", systemImage: "gearshape")
                    }
                }
            } detail: {
                page
                    .navigationTitle(model.active?.title ?? "Meno")
                    .toolbar {
                        ToolbarItemGroup {
                            CourseSwitcher(model: model)
                            if model.studying && model.tab == .study {
                                Button("End") { Task { await model.endSitting() } }
                                    .disabled(model.working)
                            }
                            Button { model.showSettings = true } label: {
                                Label("Settings", systemImage: "gearshape")
                            }
                        }
                    }
            }
            #else
            VStack(spacing: 0) {
                TopBar(model: model)
                page
            }
            .overlay(alignment: .bottomLeading) { gear }
            #endif
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Palette.page)
        .font(.ui(14))
        .foregroundStyle(Palette.foreground)
        .preferredColorScheme(model.settings.appearance.scheme)
        .sheet(isPresented: $model.showSettings) {
            SettingsView(model: model)
        }
        #if os(macOS)
        .sheet(item: Binding(get: { model.videos.page }, set: { model.videos.page = $0 })) { page in
            VideoSheet(model: model, page: page)
        }
        #endif
        .task(id: model.tab) {
            if model.tab == .map { await model.refreshMap() }
            if model.tab == .courses { await model.refreshCourses() }
        }
    }

    private var page: some View {
        ScrollView {
            content
                .frame(maxWidth: Metrics.appWidth)
                .padding(.horizontal, 24)
                .padding(.top, 28)
                .padding(.bottom, 56)
                .frame(maxWidth: .infinity)
        }
    }

    @ViewBuilder
    private var content: some View {
        if let error = model.startupError {
            StartupFailure(model: model, message: error)
        } else {
            switch model.tab {
            case .study: StudyView(model: model)
            case .map: SkillMapView(model: model)
            case .courses: CoursesView(model: model)
            }
        }
    }

    private var gear: some View {
        Button {
            model.showSettings = true
        } label: {
            Image(systemName: "gearshape")
                .font(.system(size: 14))
                .foregroundStyle(Palette.faint)
                .frame(width: 30, height: 30)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Settings (⌘,)")
        .accessibilityLabel("Settings")
        .padding(12)
    }
}

private struct StartupFailure: View {
    let model: AppModel
    let message: String

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 10) {
                Text("Meno could not open its database").font(.ui(16, weight: .semibold))
                Text(message).foregroundStyle(Palette.muted).textSelection(.enabled)
                HStack(spacing: 8) {
                    Button("Try again") { Task { await model.start() } }.buttonStyle(PrimaryButtonStyle())
                    Button("Open Settings") { model.showSettings = true }.buttonStyle(SecondaryButtonStyle())
                }
                .padding(.top, 4)
            }
        }
        .frame(maxWidth: Metrics.stageWidth)
    }
}

// MARK: - Top bar

struct TopBar: View {
    @Bindable var model: AppModel
    @State private var brandHovered = false

    var body: some View {
        HStack(spacing: 16) {
            HStack(spacing: 8) {
                Button {
                    if model.tab == .courses, model.active != nil {
                        model.tab = .study
                    } else {
                        model.tab = .courses
                    }
                } label: {
                    HStack(spacing: 7) {
                        MenoMark(size: 18)
                        Text("Meno").font(.ui(14, weight: .semibold)).tracking(-0.2)
                    }
                    .padding(.horizontal, 7)
                    .frame(height: 26)
                    .background(
                        (model.tab == .courses || brandHovered) ? Palette.secondary : .clear,
                        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { brandHovered = $0 }
                .padding(.leading, -7)
                .fixedSize()
                .help(model.tab == .courses && model.active != nil ? "Back to study (⌘1)" : "Add study material & courses (⌘3)")
                .accessibilityLabel("Meno courses")

                if !model.courses.isEmpty {
                    Text("/")
                        .foregroundStyle(Palette.faint)
                        .fixedSize()

                    CourseSwitcher(model: model)
                }
                Spacer(minLength: 0)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            HStack(spacing: 4) {
                BuildStatus(model: model)
                #if os(macOS)
                if let active = model.active, model.tab != .courses {
                    let job = model.videos.job
                    TopBarAction(title: job == nil ? "Videos" : "Making video",
                                 symbol: job == nil ? "play.rectangle" : "hourglass", active: job != nil) {
                        model.videos.page = job?.page ?? VideoPage(course: active)
                    }
                    .help(job.map { "Show video progress for \($0.page.course.title)" } ?? "Course videos")
                }
                #endif
                if model.active != nil && model.tab != .courses {
                    TopBarAction(
                        title: model.tab == .map ? "Back to study" : "Skill map",
                        symbol: model.tab == .map ? "arrow.left" : "point.3.connected.trianglepath.dotted",
                        active: model.tab == .map
                    ) {
                        model.tab = model.tab == .map ? .study : .map
                    }
                    .help(model.tab == .map ? "Back to study (⌘1)" : "Skill map (⌘2)")
                }
                if model.studying && model.tab == .study {
                    Button("End") { Task { await model.endSitting() } }
                        .buttonStyle(SubtleButtonStyle())
                        .help("End this sitting")
                        .fixedSize()
                }
            }
            .fixedSize()
        }
        .padding(.horizontal, 24)
        .padding(.top, 12)
        .padding(.bottom, 12)
        .overlay(alignment: .bottom) { Rectangle().fill(Palette.hairline).frame(height: 1) }
    }
}

/// A course being built, or one that finished while another was being
/// studied. Shown only away from the Courses page, which says it in full.
private struct BuildStatus: View {
    let model: AppModel
    @State private var hovered = false

    var body: some View {
        if model.tab != .courses, model.building {
            chip(help: model.addingTo == nil ? "A course is being built. Show progress." : "A course is being added to. Show progress.") {
                ProgressView().controlSize(.mini)
                Text(model.addingTo == nil ? "Building course" : "Adding to course")
            } action: {
                model.tab = .courses
            }
        } else if model.tab != .courses, let ready = model.built {
            chip(help: "Open \(ready.title)") {
                Image(systemName: "checkmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Palette.success)
                Text(model.builtAdded.map { "Added \($0) to \(ready.title)" } ?? "\(ready.title) is ready").lineLimit(1).truncationMode(.tail)
            } action: {
                Task { await model.select(ready) }
            }
            .frame(maxWidth: 260)
        }
    }

    private func chip(help: String, @ViewBuilder label: () -> some View, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 6) { label() }
                .font(.ui(12.5, weight: .medium))
                .foregroundStyle(hovered ? Palette.foreground : Palette.muted)
                .padding(.horizontal, 10)
                .frame(height: 26)
                .background(hovered ? Palette.secondary : .clear, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .help(help)
    }
}

private struct TopBarAction: View {
    let title: String
    let symbol: String
    let active: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: symbol)
                    .font(.system(size: 11.5, weight: .medium))
                Text(title)
                    .font(.ui(12.5, weight: .medium))
            }
            .foregroundStyle(active || hovered ? Palette.foreground : Palette.muted)
            .padding(.horizontal, 10)
            .frame(height: 26)
            .background(
                (active || hovered) ? Palette.secondary : .clear,
                in: RoundedRectangle(cornerRadius: 7, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(active ? Palette.border : .clear, lineWidth: 1)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}

private struct CourseSwitcher: View {
    let model: AppModel

    /// Reviews waiting in the courses that are not open.
    private var dueElsewhere: Int {
        model.courses.filter { !$0.active }.reduce(0) { $0 + Int($1.due) }
    }

    private func row(_ course: CourseSummary) -> String {
        course.due > 0 ? "\(course.title)  ·  \(course.due) due" : course.title
    }

    var body: some View {
        Menu {
            ForEach(model.courses, id: \.id) { course in
                Button {
                    Task { await model.select(course) }
                } label: {
                    if course.active {
                        Label(row(course), systemImage: "checkmark")
                    } else {
                        Text(row(course))
                    }
                }
            }
            if !model.courses.isEmpty { Divider() }
            if let active = model.active {
                Button("Add to this course…") { model.add(to: active) }
                    .disabled(model.building)
            }
            Button("New course…") {
                if !model.building { model.addingTo = nil }
                model.tab = .courses
            }
        } label: {
            HStack(spacing: 5) {
                Text(model.active?.title ?? "No course")
                    .font(.ui(13, weight: .medium))
                    .lineLimit(1)
                    .truncationMode(.tail)
                if dueElsewhere > 0 {
                    Circle().fill(Palette.primary).frame(width: 5, height: 5)
                        .accessibilityLabel("\(dueElsewhere) due in other courses")
                }
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(Palette.muted)
                    .fixedSize()
            }
            .padding(.horizontal, 9)
            .frame(height: 26)
            .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .contentShape(Rectangle())
        }
        #if os(macOS)
        .menuStyle(.button)
        #endif
        .buttonStyle(.plain)
        .layoutPriority(-1)
        .help(dueElsewhere > 0 ? "\(dueElsewhere) due in other courses" : model.active?.title ?? "Switch course")
    }
}
