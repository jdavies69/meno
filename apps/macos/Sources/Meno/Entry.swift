import AppKit
import MenoUI
import SwiftUI

/// `Meno`                     the app, on your database and your model
/// `Meno --demo`              the app on the offline sample: no key, no network, nothing saved
/// `Meno --snapshot <dir>`    render every screen of the demo to PNG files and exit
/// `Meno --selftest <db>`     drive the engine on a database file with the offline model, and report
/// `Meno --video-sample <mp4> --with-chatgpt`  render a Raft lesson using GPT‑6.3 Astra on the selected plan
@main
enum Entry {
    static func main() {
        let arguments = CommandLine.arguments
        if let flag = arguments.firstIndex(of: "--video-sample") {
            guard flag + 1 < arguments.count, !arguments[flag + 1].hasPrefix("--"),
                  arguments.contains("--with-chatgpt"), !arguments.contains("--demo") else {
                print("Video lessons require GPT‑6.3 Astra on your ChatGPT plan. Use Meno --video-sample <mp4> --with-chatgpt.")
                exit(1)
            }
            let url = URL(fileURLWithPath: arguments[flag + 1])
            let app = NSApplication.shared
            app.setActivationPolicy(.accessory)
            Task { @MainActor in
                do {
                    guard !FileManager.default.fileExists(atPath: url.path) else { throw CocoaError(.fileWriteFileExists) }
                    print(try await Snapshots.videoSample(to: url))
                    exit(0)
                } catch {
                    print("Sample video failed: \(error.localizedDescription)")
                    exit(1)
                }
            }
            app.run()
            return
        }
        if let flag = arguments.firstIndex(of: "--snapshot"), flag + 1 < arguments.count {
            let directory = arguments[flag + 1]
            let app = NSApplication.shared
            app.setActivationPolicy(.accessory)
            Task { @MainActor in
                let failures = await Snapshots.run(directory: directory)
                exit(failures == 0 ? 0 : 1)
            }
            app.run()
            return
        }
        if let flag = arguments.firstIndex(of: "--selftest"), flag + 1 < arguments.count {
            let path = arguments[flag + 1]
            Task { @MainActor in
                do {
                    print(try await Snapshots.selfTest(databasePath: path))
                    exit(0)
                } catch {
                    print("self-test failed: \(error)")
                    exit(1)
                }
            }
            RunLoop.main.run()
            return
        }
        MenoApp.main()
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        // Run straight from `swift run` there is no bundle to say this is a
        // regular app, so say it here. A bundled app needs neither.
        guard Bundle.main.bundleIdentifier == nil else { return }
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func applicationWillTerminate(_ notification: Notification) {
        model?.shutdown()
    }

    /// Set by the app once its model exists.
    var model: AppModel?
}

struct MenoApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var model = AppModel(demo: CommandLine.arguments.contains("--demo"))

    var body: some Scene {
        Window("Meno", id: "main") {
            RootView(model: model)
                .frame(minWidth: 700, minHeight: 560)
                .task {
                    delegate.model = model
                    await model.start()
                }
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 880, height: 800)
        .commands {
            CommandGroup(replacing: .appSettings) {
                Button("Settings…") { model.showSettings = true }
                    .keyboardShortcut(",", modifiers: .command)
            }
            CommandGroup(after: .toolbar) {
                Button("Study") { model.tab = .study }.keyboardShortcut("1", modifiers: .command)
                Button("Skill Map") { model.tab = .map }.keyboardShortcut("2", modifiers: .command)
                Button("Courses") { model.tab = .courses }.keyboardShortcut("3", modifiers: .command)
            }
        }
    }
}
