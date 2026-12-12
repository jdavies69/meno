import MenoUI
import SwiftUI

@main @MainActor
struct MenoPad: App {
    @State private var model = AppModel(demo: false)

    var body: some Scene {
        WindowGroup {
            RootView(model: model)
                .task { await model.start() }
        }
        .commands {
            CommandMenu("Study") {
                Button("Study") { model.tab = .study }.keyboardShortcut("1")
                Button("Skill Map") { model.tab = .map }.keyboardShortcut("2")
                Button("Courses") { model.tab = .courses }.keyboardShortcut("3")
                Button("Settings…") { model.showSettings = true }.keyboardShortcut(",")
            }
        }
    }
}
