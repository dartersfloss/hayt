import AppKit
import SwiftUI

/// The community benchmark form (`benchmark_report.yml`). Its address lives here only.
enum BenchmarkForm {
    static let formURL = URL(string: "https://github.com/metalwatch-vi/metalwatch-vi.github.io/issues/new")!
    static let template = "benchmark_report.yml"

    /// The form's Benchmark Scene options, lightest to heaviest. The player picks the scene here.
    static let sceneOptions = [
        "Menus / Intro / Cutscene (non-gameplay)",
        "Prologue - Cell / Corridor (light interior)",
        "Prologue - Interior / Rooftop / Street Chase (mixed)",
        "Chapter 1 - Boat & Water Sequence (GPU-heavy exterior)",
        "Open World - Free Roam / Driving / City / Highway (heaviest)",
        "Automated Replay / Headless (e.g., fixed-camera / frame replay)"
    ]

    /// Field labels as the form shows them, for the dropdowns the link cannot fill.
    static let labels: [String: String] = [
        "build_type": "Build Type (Stock vs Custom)",
        "track": "Execution Stack",
        "profile": "Console Build Profile",
        "scene": "Benchmark Scene / Workload",
        "ray_tracing": "Ray Tracing / BVH Setting"
    ]

    /// Address of the form with the fields GitHub accepts in a link (inputs, textareas and title).
    /// Dropdowns are left for the player to pick in the form.
    static func url(fields: [String: String], scene: String, title: String) -> URL {
        var items = [URLQueryItem(name: "template", value: template)]
        if !title.isEmpty {
            items.append(URLQueryItem(name: "title", value: title))
        }
        for key in ["project", "source_url", "hardware", "metrics", "stability", "visuals", "notes"] {
            if let value = fields[key], !value.isEmpty {
                items.append(URLQueryItem(name: key, value: value))
            }
        }
        var components = URLComponents(url: formURL, resolvingAgainstBaseURL: false)!
        components.queryItems = items
        return components.url ?? formURL
    }
}

struct BenchmarkCard: View {
    @ObservedObject var s: Session
    @Binding var selectedScene: String
    @Binding var shareOpen: Bool

    var body: some View {
        Panel {
            HStack(alignment: .center, spacing: 12) {
                Button("Start benchmark") {
                    s.startBenchmark()
                }
                .buttonStyle(Primary())
                .disabled(s.running || s.needsSetup || s.settings.exe.isEmpty)
                Text("Play 10 minutes, driving through the city is best.")
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer()
            }
            Text("Starts the game with your own settings, but Frame Generation off and Metal frame statistics on for this one start. Nothing is saved to your settings. The benchmark log is kept until the next benchmark starts.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 12) {
                Button("Share result") { shareOpen = true }
                    .buttonStyle(SecondaryCapsule())
                    .disabled(s.benchLog == nil)
                Text(s.benchLog == nil ? "Share result opens once a benchmark log exists." : "Benchmark log ready to share.")
                    .font(.callout).foregroundStyle(.secondary)
                Spacer()
            }
        }
    }
}

struct BenchmarkShareSheet: View {
    @ObservedObject var s: Session
    @Binding var scene: String
    @Binding var open: Bool
    @ViewState private var report: BenchmarkReport?
    @ViewState private var problem: String?
    @ViewState private var copied = false

    /// Report text with the chosen scene in its scene line (the line after "profile: Console Build Profile").
    private func text(_ report: BenchmarkReport) -> String {
        let lines = report.text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        guard let sceneIndex = lines.firstIndex(where: { $0.hasPrefix("scene: ") }) else { return report.text }
        var out = lines
        out[sceneIndex] = "scene: \(scene)"
        return out.joined(separator: "\n")
    }

    /// Issue title with the chosen scene and median fps, from the report's own metrics line.
    private func title(_ report: BenchmarkReport) -> String {
        let chip = report.fields["hardware"].flatMap { line -> String? in
            guard let r = line.range(of: "Chip: ") else { return nil }
            return String(line[r.upperBound...].prefix { $0 != "|" }).trimmingCharacters(in: .whitespaces)
        } ?? "not recorded"
        let ram = report.fields["hardware"].flatMap { line -> String? in
            guard let r = line.range(of: "RAM: ") else { return nil }
            return String(line[r.upperBound...].prefix { $0 != "|" }).trimmingCharacters(in: .whitespaces)
        } ?? "not recorded"
        let ramText = ram.hasSuffix("GB") ? String(ram.dropLast(2)).trimmingCharacters(in: .whitespaces) + " GB" : ram
        var median = "not recorded"
        if let r = report.fields["metrics"]?.range(of: "median native FPS") {
            let before = report.fields["metrics"]?.prefix(upTo: r.lowerBound) ?? ""
            if let word = before.split(whereSeparator: { $0.isWhitespace })
                .last(where: { Double($0) != nil }) {
                median = String(word)
            }
        }
        return "[Mac Test] Hayt on \(chip) / \(ramText): \(scene) / \(median) FPS"
    }

    /// Value to pick in each dropdown the link cannot fill.
    private func manualValue(_ key: String, _ report: BenchmarkReport) -> String {
        key == "scene" ? scene : (report.fields[key] ?? "not recorded")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Share benchmark result").font(.title3.bold())
            if let report {
                Picker("Benchmark scene", selection: $scene) {
                    ForEach(BenchmarkForm.sceneOptions, id: \.self) { option in
                        Text(option).tag(option)
                    }
                }
                .frame(maxWidth: 520)
                Text("Report text (one line per form field)")
                    .font(.caption.bold()).foregroundStyle(.secondary)
                ScrollView {
                    Text(text(report))
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(10)
                }
                .frame(minHeight: 220)
                .background(basaltRaised, in: RoundedRectangle(cornerRadius: 10))
                if !report.manual.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Pick these dropdowns yourself in the form:").font(.callout.bold())
                        ForEach(report.manual, id: \.self) { key in
                            Text("\(BenchmarkForm.labels[key] ?? key): \(manualValue(key, report))")
                                .font(.callout)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .foregroundStyle(.secondary)
                }
                Text("Also paste the report text into the form and tick the two policy boxes. Hayt uploads nothing. Your browser opens the form with the text fields filled in; you read it and press submit.")
                    .font(.callout).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 10) {
                    Button(copied ? "Copied" : "Copy text") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(text(report), forType: .string)
                        copied = true
                        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { copied = false }
                    }
                    .buttonStyle(SecondaryCapsule())
                    Button("Open form") {
                        NSWorkspace.shared.open(BenchmarkForm.url(fields: report.fields, scene: scene, title: title(report)))
                    }
                    .buttonStyle(Primary())
                    Spacer()
                    Button("Close") { open = false }
                }
            } else if let problem {
                Text(problem).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                HStack {
                    Spacer()
                    Button("Close") { open = false }
                }
            } else {
                ProgressView().controlSize(.small)
                Text("Reading benchmark log…").foregroundStyle(.secondary)
            }
        }
        .padding(24)
        .frame(minWidth: 560, idealWidth: 680, minHeight: 380)
        .background(basalt)
        .onAppear(perform: load)
    }

    private func load() {
        guard let log = s.benchLog else {
            problem = "No benchmark log yet. Start a benchmark first."
            return
        }
        switch s.benchmarkReport(for: log, scene: scene) {
        case .success(let value): report = value
        case .failure(let failure): problem = failure.message
        }
    }
}
