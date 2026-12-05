import AppKit
import Combine

// Auto mode (FEAT-sweet-meadow-T9FK). The flow itself is the core's `auto` module; these are its
// JSON types, and the model that runs the turns and runs it asks for.

struct AutoState: Codable, Equatable {
    struct Answer: Codable, Equatable { var question: String; var answer: String; var asked: String }
    struct FixRound: Codable, Equatable { var round: Int; var at: String; var summary: String; var spec_before: String }
    var answers: [Answer]?
    var spec_source: String?
    var spec_written: String?
    var media_only: Bool?
    var fix_rounds: [FixRound]?
    var session: String?
}

/// An assistant turn the core asks for.
struct AutoTurn: Codable, Equatable { var prompt: String; var spec: String; var auto_context: String }

struct AutoCard: Codable, Equatable, Identifiable {
    var id: String
    var title: String
    var detail: String
    var action: String
    var target: String?
    var button: String
}

struct AutoChoice: Codable, Equatable {
    var outputs: [String]?
    var brand: String?
    var output_folder: String?
    var credit_cap: UInt64?
}

struct AutoFlow: Codable, Equatable {
    var choice = AutoChoice()
    var suggested: [String] = []
    var rounds = 0
    var fixing: [String] = []
    var left = false
    var notes: [String] = []
    var cards: [AutoCard] = []
    var launch = false
    var feedback: [String] = []
}

struct AutoStartCard: Codable, Equatable {
    struct Output: Codable, Equatable, Identifiable { var id: String; var name: String; var selected: Bool }
    struct Brand: Codable, Equatable, Identifiable { var id: String; var name: String }
    var outputs: [Output]
    var brand: String
    var brands: [Brand]
    var estimates: Estimates
    var output_folder: String
    var notes: [String]
}

private struct AutoReply<T: Decodable & Sendable>: Decodable, @unchecked Sendable { var project: Project; var flow: AutoFlow; var result: T }
private struct AutoWritten: Decodable, Sendable { var sections: [String]; var round: AutoState.FixRound?; var fixed: [String]? }
private struct AutoCheck: Decodable, @unchecked Sendable {
    var next: String
    var cards: [AutoCard]
    var resolved: [AutoCard]
    var fix: AutoTurn?
    var start: AutoStartCard?
    var report: ValidationReport
}
private struct AutoStart: Decodable, Sendable {
    struct Launch: Decodable, Sendable {
        struct Revise: Decodable, Sendable { var previous_run: String; var feedback: String }
        var revise: Revise?
    }
    var update: AutoTurn?
    var launch: Launch?
}

@MainActor
final class AutoModel: ObservableObject {
    static let runConfig = "rc_auto"
    unowned let document: ProjectDocument
    @Published private(set) var cards: [AutoCard] = []
    @Published private(set) var resolved: [AutoCard] = []
    @Published private(set) var start: AutoStartCard?
    @Published private(set) var isChecking = false
    /// Instructions written during a run, sent when it ends.
    @Published private(set) var queued: [String] = []
    /// Another window has this project's Auto flow.
    @Published private(set) var busyElsewhere = false
    /// Screen Recording was granted but macOS still reports it denied until the app restarts.
    @Published private(set) var needsRelaunch = false
    @Published private(set) var hasText = false
    @Published private(set) var editorHeight: CGFloat = 70
    private(set) var flow = AutoFlow()
    private var report: ValidationReport?
    private var checkAgain = false
    private var keyTested = false
    private var askedScreenRecording = false
    private var watchers = Set<AnyCancellable>()

    /// The instruction box: the spec's Markdown editor on its own text.
    private(set) lazy var editor: EditorController = {
        let e = EditorController(document: document, text: "", onChange: { [weak self] in self?.textChanged() })
        e.textView.textContainerInset = NSSize(width: 10, height: 10)
        return e
    }()

    init(document: ProjectDocument) {
        self.document = document
        let app = AppState.shared, center = NotificationCenter.default
        // A Critical issue may have been resolved in Settings, in System Settings or by a new tool.
        Publishers.MergeMany(
            center.publisher(for: NSApplication.didBecomeActiveNotification).map { _ in () }.eraseToAnyPublisher(),
            center.publisher(for: NSWindow.willCloseNotification).map { _ in () }.eraseToAnyPublisher(),
            app.$keyStatus.dropFirst().map { _ in () }.eraseToAnyPublisher(),
            app.$cartesiaKeyStatus.dropFirst().map { _ in () }.eraseToAnyPublisher(),
            app.$environment.dropFirst().map { _ in () }.eraseToAnyPublisher(),
            app.$codexStatus.dropFirst().map { _ in () }.eraseToAnyPublisher()
        )
        .debounce(for: .milliseconds(400), scheduler: RunLoop.main)
        .sink { [weak self] in
            guard let self, !self.cards.isEmpty, self.document.project.isAuto else { return }
            self.needsRelaunch = self.askedScreenRecording && self.cards.contains { $0.target == "screen_recording" }
            self.check()
        }
        .store(in: &watchers)
    }

    private var chat: AssistantModel { document.assistant }
    var session: ChatSession? { chat.sessions.first { $0.id == document.project.auto.session } }
    var canSend: Bool { hasText && !chat.isRunning && !busyElsewhere && AppState.shared.assistantAvailable }

    // MARK: Opening and closing

    private var owner: String { document.id.uuidString }

    /// The window shows Auto mode: continue where the conversation was left.
    func opened() {
        busyElsewhere = !((try? Core.run("auto.claim", ["project_id": document.project.id, "owner": owner], as: Bool.self)) ?? true)
        guard !busyElsewhere, !document.runs.isRunning, !chat.isRunning, let last = session?.messages.last, last.role != .run else { return }
        check()
    }

    func closed() {
        _ = try? Core.raw("auto.release", ["project_id": document.project.id, "owner": owner])
    }

    // MARK: The core's flow

    private func call<T: Decodable & Sendable>(_ op: String, _ args: Core.Args = [:], as type: T.Type = T.self) -> T? {
        var all = args
        all["project"] = Core.arg(document.project)
        all["flow"] = Core.arg(flow)
        do {
            let r: AutoReply<T> = try Core.run("auto." + op, all)
            flow = r.flow
            document.adopt(r.project)
            return r.result
        } catch {
            document.banner = .error(error.localizedDescription)
            return nil
        }
    }

    private func textChanged() {
        hasText = !editor.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        editorHeight = editor.contentHeight
    }

    func setText(_ text: String) {
        editor.replaceAllText(text, undoable: false)
        textChanged()
        editor.focus()
    }

    /// Send (⌘Return). During a run the instruction waits for its end.
    func send() {
        let text = editor.text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, !busyElsewhere else { return }
        if document.runs.isRunning {
            queued.append(text)
            setText("")
        } else if canSend, submit(text) {
            setText("")
        }
    }

    /// Sends an instruction again, after a share row gave the Assistant access (BUG-candid-wren-J4VX).
    func resend(_ text: String) {
        guard !text.isEmpty, !busyElsewhere, !document.runs.isRunning, !chat.isRunning, AppState.shared.assistantAvailable else { return }
        submit(text)
    }

    @discardableResult
    private func submit(_ text: String) -> Bool {
        guard let turn: AutoTurn = call("send", ["text": text]), begin(turn, text: text) else { return false }
        // Problems with the setup are shown together with the Assistant's questions.
        if !keyTested, AppState.shared.keyStatus.present, ProcessInfo.processInfo.environment["VIDEO_STUDIO_TEST_SECRETS"] == nil {
            keyTested = true
            AppState.shared.refreshKeyStatus(test: true)
        }
        check()
        return true
    }

    private func begin(_ turn: AutoTurn, text: String = "") -> Bool {
        start = nil
        let id = chat.select(document.project.auto.session)
        if document.project.auto.session != id { document.update { $0.auto.session = id } }
        return chat.send(text, auto: turn)
    }

    func answered(_ answers: [String: String]) {
        _ = call("answered", ["answers": answers], as: Bool.self)
    }

    func turnFinished(file: String?, ok: Bool) {
        guard let w: AutoWritten = call("turn_finished", ["file": file, "ok": ok]) else { return }
        let id = document.project.auto.session
        if let round = w.round {
            var m = ChatMessage(role: .fixRound, text: round.summary)
            m.detail = (w.fixed ?? []).map { "• " + $0 }.joined(separator: "\n")
            m.refID = round.at
            chat.post(m, to: id)
        } else if !w.sections.isEmpty {
            var m = ChatMessage(role: .specUpdated, text: "Spec updated")
            m.detail = w.sections.map { "• " + $0 }.joined(separator: "\n")
            chat.post(m, to: id)
        }
        // A failed or stopped turn waits for the user instead of going on by itself.
        if ok { check() }
    }

    func undo(_ message: ChatMessage) {
        guard let at = message.refID, !chat.isRunning, call("undo", ["at": at], as: Bool.self) == true else { return }
        check()
    }

    func canUndo(_ message: ChatMessage) -> Bool {
        !chat.isRunning && document.project.auto.fix_rounds?.contains { $0.at == message.refID } == true
    }

    /// Validates with the current choices and does what comes next.
    func check() {
        guard !document.runs.isRunning, !busyElsewhere else { return }
        guard !isChecking else { checkAgain = true; return }
        isChecking = true
        let asked = document.project, running = chat.isRunning
        var args = document.validationArgs
        args["flow"] = Core.arg(flow)
        args["turn_running"] = running
        if let p = testPermissions { args["capture_permissions"] = p }
        let sent = flow
        Task {
            let r: AutoReply<AutoCheck>? = try? await Core.async("auto.check", args)
            isChecking = false
            // The project, the choices or the turn changed meanwhile: the answer is about before.
            guard !checkAgain, asked == document.project, sent == flow, running == chat.isRunning else {
                checkAgain = false
                check()
                return
            }
            guard let r else { document.banner = .error("Validation couldn't run."); return }
            flow = r.flow
            document.adopt(r.project)
            report = r.result.report
            cards = r.result.cards
            resolved = (resolved + r.result.resolved).filter { c in !cards.contains { $0.id == c.id } }
            if !cards.contains(where: { $0.target == "screen_recording" }) { needsRelaunch = false }
            guard !running else { return }
            start = r.result.start
            switch r.result.next {
            case "fix": if let t = r.result.fix { _ = begin(t) }
            case "launch": launch()
            default: break
            }
        }
    }

    /// Recording permissions for the self test, in place of this Mac's.
    var testPermissions: [String: Bool]?

    // MARK: Start card

    func choose(_ change: (inout AutoChoice) -> Void) {
        change(&flow.choice)
        check()
    }

    func setOutput(_ id: String, on: Bool) {
        guard var card = start, let i = card.outputs.firstIndex(where: { $0.id == id }) else { return }
        card.outputs[i].selected = on
        start = card
        let ids = card.outputs.filter(\.selected).map(\.id)
        if !ids.isEmpty { choose { $0.outputs = ids } }
    }

    func dismissStart() { start = nil }

    func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.prompt = "Choose"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        choose { $0.output_folder = url.path }
    }

    /// Start, Try again, or the core saying the updated spec is ready.
    func launch() {
        guard AppState.shared.canStartRun(projectID: document.project.id) else {
            Prompt.error("Another run is in progress.", detail: "Wait for it to finish, or raise the parallel run limit in Settings › General.")
            return
        }
        guard let report, let s: AutoStart = call("start") else { check(); return }
        if let turn = s.update {
            _ = begin(turn)
        } else if let l = s.launch {
            start = nil
            resolved = []
            document.runs.startAuto(report: report, revise: l.revise.map { ($0.previous_run, $0.feedback) })
        }
    }

    // MARK: Runs

    /// Try again with the same choices: they are checked first, then the run starts.
    func retry() {
        flow.launch = true
        check()
    }

    func runStarted(_ id: String) {
        var m = ChatMessage(role: .run, text: "")
        m.refID = id
        chat.post(m, to: document.project.auto.session)
    }

    func runFinished(_ outcome: RunOutcome?) {
        if let outcome { chat.setRunMessage(outcome.run_id, outcome.message ?? "") }
        guard !queued.isEmpty else { return }
        let text = queued.joined(separator: "\n\n")
        queued = []
        if !submit(text) { setText(text) }
    }

    func askAboutFailure(_ reason: String) {
        setText("The run failed: \(reason.trimmingCharacters(in: CharacterSet(charactersIn: ". \n"))). Fix it and try again.")
    }

    // MARK: Critical cards

    func resolve(_ card: AutoCard) {
        switch card.action {
        case "settings": AppDelegate.shared.showSettings(pane: card.target)
        case "permission":
            if card.target == "screen_recording" { askedScreenRecording = true }
            CapturePermission(rawValue: card.target ?? "")?.allow()
        case "relink":
            if let id = card.target { MediaActions.locate(id, in: document) }
            check()
        case "output_folder": chooseFolder()
        case "credit_cap":
            let now = report?.estimates.eleven_cap ?? 0
            guard let s = Prompt.text(title: "Raise the credit cap", message: "About \(report?.estimates.eleven_credits ?? 0) ElevenLabs credits are needed.", initial: "\(max(now, (report?.estimates.eleven_credits ?? 0) * 2))"), let cap = UInt64(s) else { return }
            choose { $0.credit_cap = cap }
        default: break
        }
    }

    /// macOS applies Screen Recording only to a new launch.
    func relaunch() {
        document.save()
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", "while kill -0 \"$0\" 2>/dev/null; do sleep 0.2; done; open \"$1\"", "\(getpid())", Bundle.main.bundlePath]
        try? p.run()
        NSApp.terminate(nil)
    }
}
