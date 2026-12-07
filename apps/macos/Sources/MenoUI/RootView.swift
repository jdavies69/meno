import MenoEngine
import SwiftUI

/// The whole app: a top bar, one centred column, and a quiet gear in the
/// corner. There is no sidebar.
public struct RootView: View {
    @Bindable var model: AppModel

    public init(model: AppModel) {
        self.model = model
    }

    public var body: some View {
        VStack(spacing: 0) {
            TopBar(model: model)
                .frame(maxWidth: Metrics.appWidth)
                .padding(.horizontal, 24)
                .padding(.top, 14)

            ScrollView {
                content
                    .frame(maxWidth: Metrics.appWidth)
                    .padding(.horizontal, 24)
                    .padding(.top, 20)
                    .padding(.bottom, 56)
                    .frame(maxWidth: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Palette.page)
        .overlay(alignment: .bottomLeading) { gear }
        .font(.ui(14))
        .foregroundStyle(Palette.foreground)
        .preferredColorScheme(model.settings.appearance.scheme)
        .sheet(isPresented: $model.showSettings) {
            SettingsView(model: model)
        }
        .task(id: model.tab) {
            if model.tab == .map { await model.refreshMap() }
            if model.tab == .courses { await model.refreshCourses() }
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

    var body: some View {
        ZStack {
            HStack(spacing: 10) {
                HStack(spacing: 7) {
                    MenoMark(size: 18)
                    Text("Meno").font(.ui(14, weight: .semibold)).tracking(-0.2)
                }
                Text("/").foregroundStyle(Palette.faint)
                CourseSwitcher(model: model)
                Spacer(minLength: 0)
                if model.studying && model.tab == .study {
                    Button("End") { Task { await model.endSitting() } }
                        .buttonStyle(SubtleButtonStyle())
                        .help("End this sitting")
                }
            }
            Tabs(model: model)
        }
        .padding(.bottom, 12)
        .overlay(alignment: .bottom) { Rectangle().fill(Palette.hairline).frame(height: 1) }
    }
}

private struct CourseSwitcher: View {
    let model: AppModel

    var body: some View {
        Menu {
            ForEach(model.courses, id: \.id) { course in
                Button {
                    Task { await model.select(course) }
                } label: {
                    if course.active {
                        Label(course.title, systemImage: "checkmark")
                    } else {
                        Text(course.title)
                    }
                }
            }
            if !model.courses.isEmpty { Divider() }
            Button("Add a course…") { model.tab = .courses }
        } label: {
            HStack(spacing: 5) {
                Text(model.active?.title ?? "No course")
                    .font(.ui(13, weight: .medium))
                    .lineLimit(1)
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Palette.muted)
            }
            .padding(.horizontal, 9)
            .frame(height: 26)
            .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .contentShape(Rectangle())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .fixedSize()
        .help("Switch course")
    }
}

private struct Tabs: View {
    @Bindable var model: AppModel

    var body: some View {
        HStack(spacing: 2) {
            tab(.study, "Study", count: model.active.map { $0.due } ?? 0)
            tab(.map, "Skill map")
            tab(.courses, "Courses")
        }
        .padding(3)
        .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
    }

    private func tab(_ tab: AppModel.Tab, _ title: String, count: UInt32 = 0) -> some View {
        let selected = model.tab == tab
        return Button {
            model.tab = tab
        } label: {
            HStack(spacing: 6) {
                Text(title).font(.ui(12.5, weight: selected ? .medium : .regular))
                if count > 0 {
                    Text("\(count)")
                        .font(.mono(10.5, weight: .medium))
                        .foregroundStyle(selected ? Palette.primary : Palette.muted)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(selected ? Palette.primary.tint : Palette.secondary, in: Capsule())
                        .accessibilityLabel("\(count) due")
                }
            }
            .foregroundStyle(selected ? Palette.foreground : Palette.muted)
            .padding(.horizontal, 11)
            .frame(height: 26)
            .background {
                if selected {
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .fill(Palette.card)
                        .shadow(color: .black.opacity(0.08), radius: 1.5, y: 0.5)
                        .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
