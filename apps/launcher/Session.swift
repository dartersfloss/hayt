import SwiftUI
import UniformTypeIdentifiers

let root = Bundle.main.bundleURL.deletingLastPathComponent()
let fm = FileManager.default
let logs = root.appendingPathComponent("bench-logs")
let shaderAdvice = """
Hayt translates shaders from the game’s shader pack before play, pre-warming Metal IR and standalone compute pipelines. The first scan can take a few minutes; later starts skip it when the pack and settings match.

To avoid in-game pipeline stutters altogether, use Graphics → Prepare all pipelines (or select All pipelines before launch) to prebuild the full Metal pipeline archive outside the game.
"""

@MainActor
final class Session: ObservableObject {
    private let defaults: UserDefaults
    let profile: LaunchProfile
    private var importing = false
    /// Last benchmark session log, kept until the next benchmark starts.
    private let benchmarkKey = "benchmarkLog"
    @Published var benchLog: URL?
    @Published var effectiveConfig: EffectiveConfig?
    @Published var settings: Settings {
        didSet {
            if !importing { defaults.set(try? JSONEncoder().encode(settings), forKey: profile.key) }
            refreshEffectiveConfig()
        }
    }

    var activeTranslator: String { settings.effectiveTranslator(root: root) }

    func refreshEffectiveConfig() {
        effectiveConfig = RunConfigBridge.resolve(
            root: root,
            profile: settings.selectedProfile,
            overrides: settings.launchEnvironment(fsrInstalled: fsrInstalled),
            hostOverride: "runtime=\(activeTranslator)"
        )
    }

    func apply(_ preview: ConfigFile.Preview) throws {
        guard !running else { return }
        let confirmed = try preview.confirmed(settings, fsrInstalled: fsrInstalled, reducedGrid: fsrReducedGrid)
        try confirmed.save(to: defaults, key: profile.key)
        importing = true
        defer { importing = false }
        settings = confirmed.settings
    }
    @Published var running = false
    @Published var settingUp = false
    @Published var dmg: URL?
    @Published var arm64Dmg: URL?
    @Published var arm64Loader: URL?
    @Published var arm64Profile: URL?
    @Published var status = "Idle"
    @Published var output = ""
    @Published var error: String?
    @Published var log: URL?
    private var task: Process?
    private var temporary = false
    private var timer: Timer?

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        do {
            profile = try LaunchProfile(path: ProcessInfo.processInfo.environment["HAYT_LAUNCHER_PRESET"])
        } catch {
            FileHandle.standardError.write(Data("Cannot open launcher preset. Check its path and settings.\n".utf8))
            exit(EXIT_FAILURE)
        }
        settings = profile.restore(defaults.data(forKey: profile.key))
        if let saved = defaults.string(forKey: benchmarkKey), fm.fileExists(atPath: saved) {
            benchLog = URL(fileURLWithPath: saved)
        }
        // Bring the Wine prefixes' saves and controls into the saves folder before the Controls page reads them.
        if savesShared { SavesFolder.run(root: root, ["prepare"], environment: launchEnvironment) }
        savesFolder = SavesFolder.current(environment: launchEnvironment)
        refreshEffectiveConfig()
    }

    @Published var savesFolder = SavesFolder.current()
    private var launchEnvironment: [String: String] { settings.process(root: root).environment ?? [:] }
    /// False when HAYT_SAVES_FOLDER=0, HAYT_DATA_DIR or data_dir in hayt.toml keep saves elsewhere.
    var savesShared: Bool { SavesFolder.used(by: launchEnvironment, root: root) }
    var savesDefault: Bool {
        savesFolder.resolvingSymlinksInPath() == SavesFolder.defaultFolder(environment: launchEnvironment).resolvingSymlinksInPath()
    }

    /// Copies the saves folder into one the player picks (tools/macos/saves-folder.sh set) and uses it from then on.
    func chooseSavesFolder() {
        guard !running else { return }
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.prompt = "Use This Folder"
        panel.message = "Your saves, in-game settings and controls are copied here. The current folder is left as it is."
        guard panel.runModal() == .OK, let url = panel.url?.resolvingSymlinksInPath() else { return }
        moveSaves(["set", url.path])
    }

    func resetSavesFolder() {
        guard !running else { return }
        moveSaves(["reset"])
    }

    private func moveSaves(_ arguments: [String]) {
        if let problem = SavesFolder.run(root: root, arguments, environment: launchEnvironment) {
            error = "Your saves stay where they were.\n\n" + problem
        }
        savesFolder = SavesFolder.current(environment: launchEnvironment)
    }

    var checks: [(String, Bool)] {
        let hasCli = RunConfigBridge.cliBinary(root: root) != nil
        if activeTranslator == "mast" {
            return [
                ("Hayt source folder", fm.fileExists(atPath: root.appendingPathComponent("setup.sh").path)),
                ("Hayt host CLI", hasCli),
                ("Mast Framework", mastInstalled),
                ("Mast external bridge support", mastExternalBridgesOK),
                ("Mast Metal & native bridges", mastBridgesInstalled),
            ]
        }
        return [
            ("Hayt source folder", fm.fileExists(atPath: root.appendingPathComponent("setup.sh").path)),
            ("Hayt host CLI", hasCli),
            ("Native ARM64 Wine", arm64Installed),
            ("ARM64 Metal bridge", fm.fileExists(atPath: root.appendingPathComponent("target/metal-arm64/aarch64-unix/hayt_metal.so").path)),
        ]
    }

    var mastInstalled: Bool { Settings.mastInstalled(root: root) }
    var mastExternalBridgesOK: Bool { Settings.mastSupportsExternalBridges(root: root) }
    var mastBridgesInstalled: Bool { Settings.mastBridgesInstalled(root: root) }
    var mastReady: Bool { Settings.mastReady(root: root) }
    var arm64Installed: Bool { Settings.arm64Installed(root: root) }
    var arm64CrossArch: Bool { Settings.arm64CrossArchInstalled(root: root) }

    var needsSetup: Bool { checks.contains { !$0.1 } }

    func choose(_ kind: String) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = kind == "folder"
        panel.canChooseFiles = !panel.canChooseDirectories
        if kind == "loader" {
            panel.allowedContentTypes = [.applicationBundle, .zip]
            panel.treatsFilePackagesAsDirectories = false
        } else if panel.canChooseFiles {
            let ext = kind == "arm64dmg" ? "dmg" : kind
            panel.allowedContentTypes = [UTType(filenameExtension: ext) ?? .data]
        }
        guard panel.runModal() == .OK, let url = panel.url?.resolvingSymlinksInPath() else { return }
        switch kind {
        case "dmg": dmg = url
        case "arm64dmg": arm64Dmg = url
        case "loader": arm64Loader = url
        case "provisionprofile": arm64Profile = url
        case "folder": settings.folder = url.path
        case "toml": settings.profile = url.path
        default:
            settings.exe = url.path
            settings.folder = url.deletingLastPathComponent().path
        }
    }

    func refresh() {
        guard let log, let file = try? FileHandle(forReadingFrom: log) else { return }
        defer { try? file.close() }
        guard let end = try? file.seekToEnd() else { return }
        try? file.seek(toOffset: end > 12000 ? end - 12000 : 0)
        if let data = try? file.read(upToCount: 12000) {
            let tail = String(decoding: data, as: UTF8.self)
            if output != tail { output = tail }
        }
    }

    func cleanUp() {
        if temporary, !running, let log { try? fm.removeItem(at: log) }
    }

    func start(prepareRecent: Bool = false, prewarmMode: String? = nil) {
        guard !running else { return }
        if let issue = settings.problem(root: root) { error = issue; return }
        if needsSetup { error = "Missing components. See System for setup instructions."; return }
        run(settings.process(root: root, prepareRecent: prepareRecent, prewarmMode: prewarmMode), setup: false)
    }

    /// Starts the game with the player's own settings, except that frame generation is off and
    /// HAYT_METAL_STATS=1 for this one start. Nothing is saved to their settings.
    func startBenchmark() {
        guard !running else { return }
        if settings.exe.isEmpty { error = "Choose your game’s .exe file on System."; return }
        if let issue = settings.problem(root: root) { error = issue; return }
        if needsSetup { error = "Missing components. See System for setup instructions."; return }
        // The previous benchmark log is kept until this new benchmark starts.
        if let old = benchLog { try? fm.removeItem(at: old) }
        benchLog = nil
        defaults.removeObject(forKey: benchmarkKey)
        let p = settings.process(root: root, benchmark: true)
        run(p, setup: false, keepLog: true, benchmark: true)
    }

    /// Text report produced by `hayt bench export` for a benchmark log, with the chosen scene.
    func benchmarkReport(for log: URL, scene: String) -> Result<BenchmarkReport, BenchmarkFailure> {
        guard let cli = RunConfigBridge.cliBinary(root: root) else {
            return .failure(.init(message: "The Hayt command line tool is missing. Build it from the Hayt folder first."))
        }
        let p = Process()
        p.currentDirectoryURL = root
        p.executableURL = cli
        p.arguments = ["bench", "export", log.path, "--json", "--scene", scene]
        var env = ProcessInfo.processInfo.environment
        env["HAYT_REPO_ROOT"] = root.path
        p.environment = env
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        p.standardInput = FileHandle.nullDevice
        do { try p.run() } catch {
            return .failure(.init(message: "Could not read the benchmark log."))
        }
        let data = out.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return .failure(.init(message: "Could not read the benchmark log."))
        }
        if let ok = object["ok"] as? Bool, ok,
           let fields = object["fields"] as? [String: String],
           let text = object["text"] as? String {
            let manual = object["manual"] as? [String] ?? []
            let title = object["title"] as? String ?? ""
            return .success(BenchmarkReport(fields: fields, text: text, manual: manual, title: title))
        }
        let message = object["error"] as? String ?? "This log cannot be shared yet."
        return .failure(.init(message: message))
    }

    func setup() {
        guard !running else { return }
        run(Settings.setupProcess(root: root, dmg: dmg), setup: true)
    }

    /// Automatic Mast Framework + bridge + runtime installer (System page).
    func installMast() {
        guard !running else { return }
        run(Settings.mastSetupProcess(root: root), setup: true)
    }

    var fsrInstalled: Bool { Settings.fsrInstalled(root: root) }
    var fsrReducedGrid: Bool { Settings.fsrReducedGrid(root: root) }

    /// The optional FSR 4 upscaler, from the System page. Its log is kept in bench-logs like setup's.
    func installFSR() {
        guard !running else { return }
        run(Settings.fsrProcess(root: root), setup: true)
    }

    /// The optional Native ARM64 Wine runtime, from the System page. Its log is kept in bench-logs like setup's.
    func installARM64() {
        guard !running else { return }
        run(Settings.arm64SetupProcess(root: root, dmg: arm64Dmg ?? dmg, signedLoader: arm64Loader, profile: arm64Profile), setup: true)
    }

    private func run(_ p: Process, setup: Bool, keepLog: Bool = false, benchmark: Bool = false) {
        cleanUp()
        do {
            temporary = !setup && !settings.keepLog && !keepLog
            let dir = setup ? logs : (benchmark ? logs.appendingPathComponent("Hayt") : (temporary ? fm.temporaryDirectory : logs))
            try fm.createDirectory(at: dir, withIntermediateDirectories: true)
            let name = benchmark ? "bench-\(UUID().uuidString).log" : "hayt-\(UUID().uuidString).log"
            let file = dir.appendingPathComponent(name)
            try Data().write(to: file, options: .withoutOverwriting)
            log = file
            if benchmark {
                benchLog = file
                defaults.set(file.path, forKey: benchmarkKey)
            }
            let writer = try FileHandle(forWritingTo: file)
            defer { try? writer.close() }
            p.standardOutput = writer
            p.standardError = writer
            p.standardInput = FileHandle.nullDevice
            p.terminationHandler = { [weak self] proc in
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return }
                    self.timer?.invalidate()
                    self.refresh()
                    self.running = false
                    self.task = nil
                    self.settingUp = false
                    let benchmarkDone = !setup && self.benchLog?.path == self.log?.path
                    self.status = proc.terminationStatus == 0 ? (setup ? "Setup complete" : (benchmarkDone ? "Benchmark finished" : "Session ended")) : "Exit code \(proc.terminationStatus)"
                    if proc.terminationStatus != 0 { self.error = "Hayt stopped. See Session for details.\n\n" + String(self.output.suffix(450)) }
                }
            }
            try p.run()
            task = p
            output = ""
            running = true
            settingUp = setup
            status = setup ? "Setting up" : (benchmark ? "Benchmark playing" : "Running")
            timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
                Task { @MainActor in self?.refresh() }
            }
        } catch { self.error = error.localizedDescription }
    }
}

struct BenchmarkFailure: Error {
    let message: String
}

struct BenchmarkReport {
    let fields: [String: String]
    let text: String
    let manual: [String]
    let title: String
}
