import SwiftUI
import AppKit
import UniformTypeIdentifiers

/// Auto mode's window (FEAT-sweet-meadow-T9FK): media on the left, the conversation in the
/// centre and the instruction editor below it.
struct AutoView: View {
    @ObservedObject var document: ProjectDocument
    @ObservedObject private var auto: AutoModel
    @ObservedObject private var chat: AssistantModel
    @ObservedObject private var runs: RunController
    @ObservedObject private var app = AppState.shared
    @AppStorage("autoMediaWidth") private var mediaWidth = 280.0
    @State private var dragStart: Double?
    @State private var showPrompt = false

    init(document: ProjectDocument) {
        self.document = document
        auto = document.auto
        chat = document.assistant
        runs = document.runs
    }

    var body: some View {
        GeometryReader { geo in
            HStack(spacing: 0) {
                if document.showMediaPanel {
                    AutoMediaPanel(document: document).frame(width: mediaWidth)
                    divider
                }
                VStack(spacing: 0) {
                    if let banner = document.banner { BannerView(document: document, banner: banner) }
                    conversation.clipped().modifier(MediaDrop(document: document))
                    if runs.isRunning {
                        Divider()
                        // the instructions stay in view however much the run has to show
                        ViewThatFits(in: .vertical) {
                            AutoRunStatus(runs: runs).padding(.horizontal, 20).padding(.vertical, 10)
                            ScrollView { AutoRunStatus(runs: runs).padding(.horizontal, 20).padding(.vertical, 10) }
                        }
                        .frame(maxHeight: geo.size.height * 0.5)
                    }
                    Divider()
                    composer(maxHeight: geo.size.height * 0.4)
                }
                .frame(maxWidth: .infinity)
                .background(Color(nsColor: .textBackgroundColor))
            }
        }
        .sheet(isPresented: $showPrompt) { AutoPromptSheet(document: document) }
        .onAppear {
            auto.opened()
            auto.editor.focus()
        }
    }

    private var divider: some View {
        Divider()
            .overlay { Color.clear.frame(width: 8).contentShape(Rectangle())
                .onHover { if $0 { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() } }
                .gesture(DragGesture(minimumDistance: 1, coordinateSpace: .global)
                    .onChanged { v in
                        let start = dragStart ?? mediaWidth
                        dragStart = start
                        mediaWidth = min(max(start + v.translation.width, 240), 380)
                    }
                    .onEnded { _ in dragStart = nil }) }
            .zIndex(1)
    }

    // MARK: Conversation

    private var conversation: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    if let messages = auto.session?.messages, !messages.isEmpty {
                        ForEach(messages) { MessageView(message: $0, chat: chat).id($0.id) }
                    } else if document.project.prompt.isEmpty {
                        empty
                    }
                    ForEach(auto.resolved) { AutoCardView(card: $0, resolved: true, auto: auto) }
                    ForEach(auto.cards) { AutoCardView(card: $0, resolved: false, auto: auto) }
                    if let start = auto.start { AutoStartView(card: start, auto: auto) }
                    if chat.isRunning || (auto.isChecking && auto.start == nil) {
                        HStack(spacing: 6) {
                            ProgressView().controlSize(.small)
                            Text(chat.isRunning ? "The Assistant is working…" : "Checking…").font(.caption).foregroundStyle(.secondary)
                        }
                    }
                    Color.clear.frame(height: 1).id("end")
                }
                .padding(20)
                .frame(maxWidth: 820)
                .frame(maxWidth: .infinity)
            }
            .onChange(of: chat.scrollTrigger) { proxy.scrollTo("end", anchor: .bottom) }
            .onChange(of: auto.start) { proxy.scrollTo("end", anchor: .bottom) }
            .onChange(of: auto.cards) { proxy.scrollTo("end", anchor: .bottom) }
            .onAppear { proxy.scrollTo("end", anchor: .bottom) }
        }
    }

    private static let examples = [
        "A 30-second teaser for our new app: what it does, three features and a link to try it.",
        "A one-minute tutorial that shows how to create a first project, with voice-over and captions.",
        "A fast recap of our event from the clips I attached, with upbeat music and no voice-over.",
    ]

    private var empty: some View {
        VStack(spacing: 12) {
            Image(systemName: "sparkles").font(.system(size: 30)).foregroundStyle(.tertiary)
            Text("Describe the video you want. Attach footage, screenshots or audio on the left. I'll ask what I need to know.")
                .multilineTextAlignment(.center).foregroundStyle(.secondary)
            ForEach(Self.examples, id: \.self) { text in
                Button { auto.setText(text) } label: { Text(text).multilineTextAlignment(.leading).lineLimit(nil).fixedSize(horizontal: false, vertical: true).frame(maxWidth: .infinity, alignment: .leading).padding(8) }
                    .buttonStyle(.plain)
                    .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
            }
        }
        .frame(maxWidth: 460)
        .frame(maxWidth: .infinity)
        .padding(.top, 60)
    }

    // MARK: Instructions

    private var unavailable: String? {
        if auto.busyElsewhere { return "This project is busy in another window" }
        return app.assistantChecked && !app.assistantAvailable ? app.assistantSetupProblem.title : nil
    }

    private func composer(maxHeight: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                if !document.project.prompt.isEmpty {
                    Button("Prompt") { showPrompt = true }.help("Read or edit the prompt this video is made from")
                }
                if !auto.queued.isEmpty { Text("\(auto.queued.count) waiting for the run to end").font(.caption).foregroundStyle(.secondary) }
                if let unavailable { Label(unavailable, systemImage: "exclamationmark.triangle").font(.caption).foregroundStyle(.orange) }
                Spacer()
            }
            .controlSize(.small)
            HStack(alignment: .bottom, spacing: 8) {
                EditorHost(editor: auto.editor)
                    .frame(height: min(max(auto.editorHeight, 76), max(76, maxHeight)))
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color(nsColor: .separatorColor)))
                    .overlay(alignment: .topLeading) {
                        if !auto.hasText {
                            Text("Describe the video, or type / for media and fields. ⌘Return to send").foregroundStyle(.tertiary)
                                .padding(.horizontal, 15).padding(.vertical, 11).allowsHitTesting(false)
                        }
                    }
                    .accessibilityLabel("Instructions for the Assistant")
                if chat.isRunning {
                    Button { chat.stop() } label: { Image(systemName: "stop.circle.fill").font(.title) }
                        .buttonStyle(.borderless).help("Stop (⌘.)").accessibilityLabel("Stop")
                } else {
                    Button { auto.send() } label: {
                        if runs.isRunning { Text("Send after run") } else { Image(systemName: "arrow.up.circle.fill").font(.title) }
                    }
                    .buttonStyle(.borderless)
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(runs.isRunning ? !auto.hasText : !auto.canSend)
                    .help(unavailable ?? "Send (⌘Return)").accessibilityLabel(runs.isRunning ? "Send after run" : "Send")
                }
            }
        }
        .padding(.horizontal, 20).padding(.vertical, 12)
        .frame(maxWidth: 860)
    }
}

/// The whole prompt in the Markdown editor.
struct AutoPromptSheet: View {
    let document: ProjectDocument
    @Environment(\.dismiss) private var dismiss
    @State private var editor: EditorController?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Prompt").font(.title3.weight(.semibold))
            if let editor { EditorHost(editor: editor).clipShape(RoundedRectangle(cornerRadius: 8)) }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save") { save() }.buttonStyle(.borderedProminent)
            }
        }
        .padding(20)
        .frame(width: 640, height: 440)
        .onAppear { editor = EditorController(document: document, text: document.project.prompt, onChange: {}) }
    }

    private func save() {
        if let text = editor?.text.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty, text != document.project.prompt {
            document.update { $0.prompt = text }
            document.assistant.post(ChatMessage(role: .note, text: "Prompt updated"), to: document.project.auto.session)
        }
        dismiss()
    }
}

// MARK: Media

struct AutoMediaPanel: View {
    @ObservedObject var document: ProjectDocument

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Picker("", selection: $document.mediaPanelTab) {
                    Text("Media").tag(ProjectDocument.MediaPanelTab.media)
                    let n = document.project.assistant_folders.count
                    Text(n == 0 ? "Reference" : "Reference (\(n))").tag(ProjectDocument.MediaPanelTab.reference)
                }
                .pickerStyle(.segmented).labelsHidden().fixedSize()
                .accessibilityLabel("Media panel tab")
                Spacer()
                if document.mediaPanelTab == .media {
                    Button { document.windowController?.addMedia(nil) } label: { Image(systemName: "plus") }
                        .buttonStyle(.borderless).help("Add media files or folders (⇧⌘I)").accessibilityLabel("Add media")
                } else {
                    Button { document.assistant.pickReferences() } label: { Image(systemName: "plus") }
                        .buttonStyle(.borderless).help("Share folders or files with the Assistant").accessibilityLabel("Add reference")
                }
            }
            .padding(.horizontal, 12).frame(height: 36)
            Divider()
            switch document.mediaPanelTab {
            case .media: media.modifier(MediaDrop(document: document))
            case .reference: AutoReferenceList(document: document)
            }
        }
    }

    @ViewBuilder private var media: some View {
        if document.project.media.isEmpty {
            EmptyState(symbol: "photo.on.rectangle", title: "No media yet", message: "Drop footage, screenshots or audio here. Nothing is copied.")
        } else {
            ScrollView {
                LazyVStack(spacing: 10) {
                    ForEach(document.project.media) { AutoMediaItem(document: document, item: $0) }
                }
                .padding(12)
            }
        }
    }
}

/// The Reference tab: folders and files the Assistant may read (`assistant_folders`).
struct AutoReferenceList: View {
    @ObservedObject var document: ProjectDocument
    @State private var dropTargeted = false

    var body: some View {
        Group {
            let entries = document.project.assistant_folders
            if entries.isEmpty {
                EmptyState(symbol: "doc.text.magnifyingglass", title: "Nothing shared yet", message: "Add briefs, docs or source folders the Assistant should read. Media folders are already readable.")
            } else {
                ScrollView {
                    LazyVStack(spacing: 6) {
                        ForEach(entries, id: \.self) { AutoReferenceRow(document: document, path: $0) }
                    }
                    .padding(12)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .contentShape(Rectangle())
        .overlay { if dropTargeted { RoundedRectangle(cornerRadius: 6).strokeBorder(Color.accentColor, lineWidth: 2).padding(3) } }
        .onDrop(of: [.fileURL], isTargeted: $dropTargeted) { providers in
            Task {
                var paths: [String] = []
                for p in providers {
                    if let url = try? await p.loadItem(forTypeIdentifier: UTType.fileURL.identifier) as? URL { paths.append(url.path) }
                    else if let data = try? await p.loadItem(forTypeIdentifier: UTType.fileURL.identifier) as? Data, let url = URL(dataRepresentation: data, relativeTo: nil) { paths.append(url.path) }
                }
                await MainActor.run { document.assistant.addReferences(paths) }
            }
            return true
        }
    }
}

struct AutoReferenceRow: View {
    @ObservedObject var document: ProjectDocument
    var path: String

    var body: some View {
        var dir: ObjCBool = false
        let exists = FileManager.default.fileExists(atPath: path, isDirectory: &dir)
        return HStack(spacing: 8) {
            Image(systemName: exists && !dir.boolValue ? "doc.text" : "folder").foregroundStyle(.secondary).frame(width: 18)
            VStack(alignment: .leading, spacing: 1) {
                Text((path as NSString).lastPathComponent).lineLimit(1).truncationMode(.middle)
                Text((path as NSString).abbreviatingWithTildeInPath).font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
            }
            Spacer(minLength: 0)
            if !exists {
                Text("Missing").font(.caption2.weight(.semibold)).foregroundStyle(.red)
                    .padding(.horizontal, 5).padding(.vertical, 1)
                    .background(Color.red.opacity(0.12), in: Capsule())
                    .help("Not found. The Assistant skips it.")
            }
        }
        .padding(8)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\((path as NSString).lastPathComponent)\(exists ? "" : ", missing")")
        .contextMenu {
            Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)]) }
            Divider()
            Button("Remove") { document.assistant.removeReference(path) }
        }
    }
}

struct AutoMediaItem: View {
    @ObservedObject var document: ProjectDocument
    var item: MediaItem

    var body: some View {
        let status = document.mediaStatus(item.id)
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                MediaThumbnail(url: status == "missing" ? nil : document.mediaURL(item.id), kind: item.kind, hash: item.fingerprint?.quick_hash ?? "")
                VStack(alignment: .leading, spacing: 1) {
                    Text(item.fileName).lineLimit(1).truncationMode(.middle)
                    Text([item.kind.capitalized, item.probe?.duration_s.flatMap { $0 > 0 ? Fmt.duration($0) : nil }].compactMap { $0 }.joined(separator: " · "))
                        .font(.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                switch status {
                case "missing": Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.red).help("Missing").accessibilityLabel("Missing")
                case "changed": Image(systemName: "arrow.triangle.2.circlepath").foregroundStyle(.orange).help("Changed since it was added").accessibilityLabel("Changed")
                default: Image(systemName: "checkmark.circle").foregroundStyle(.secondary).help("Found").accessibilityLabel("OK")
                }
            }
            if status == "missing" { Button("Relink…") { document.showRelinkSheet = true }.controlSize(.small) }
            TextField("Description", text: Binding(get: { item.notes ?? "" }, set: { v in
                document.update { p in if let i = p.media.firstIndex(where: { $0.id == item.id }) { p.media[i].notes = v.isEmpty ? nil : v } }
            }), axis: .vertical)
                .lineLimit(1...5).textFieldStyle(.roundedBorder).controlSize(.small)
                .help("What this is and how to use it. The Assistant reads it.")
                .accessibilityLabel("Description of \(item.fileName)")
        }
        .padding(8)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
        .contextMenu {
            if let url = document.mediaURL(item.id) {
                Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting([url]) }
                Button("Quick Look") { document.preview.quickLook(url) }
            }
            Button("Copy Media Link") { Clipboard.copy(MediaLink.markdown(id: item.id, alt: item.fileName)) }
            Divider()
            Button("Remove from Project", role: .destructive) { MediaActions.remove(item, from: document) }
        }
    }
}

// MARK: Cards and rows

struct AutoCardView: View {
    var card: AutoCard
    var resolved: Bool
    @ObservedObject var auto: AutoModel

    var body: some View {
        let color: Color = resolved ? .green : .red
        VStack(alignment: .leading, spacing: 6) {
            Label(resolved ? "Resolved" : "Critical · Blocks the run", systemImage: resolved ? "checkmark.circle.fill" : "exclamationmark.octagon.fill")
                .font(.caption.weight(.semibold)).foregroundStyle(color)
            Text(card.title).font(.callout.weight(.medium))
            if !resolved {
                if !card.detail.isEmpty { Text(card.detail).font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true) }
                if card.target == "screen_recording", auto.needsRelaunch {
                    Text("Quit and reopen Video Studio to finish.").font(.callout)
                    Button("Quit and Reopen") { auto.relaunch() }
                } else if !card.button.isEmpty {
                    Button(card.button) { auto.resolve(card) }
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(color.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(color.opacity(0.4)))
    }
}

struct AutoStartView: View {
    var card: AutoStartCard
    @ObservedObject var auto: AutoModel

    private var summary: String {
        let e = card.estimates
        var parts: [String] = []
        if let d = e.duration_s { parts.append(Fmt.duration(d)) }
        if e.claude_usd_high > 0 { parts.append("about \(Fmt.money(e.claude_usd_low))–\(Fmt.money(e.claude_usd_high))") }
        if e.eleven_credits > 0 { parts.append("about \(e.eleven_credits) ElevenLabs credits") }
        return parts.joined(separator: " · ")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Ready to start", systemImage: "play.circle.fill").font(.headline)
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 190), alignment: .leading)], alignment: .leading, spacing: 4) {
                ForEach(card.outputs) { o in
                    Toggle(o.name, isOn: Binding(get: { o.selected }, set: { auto.setOutput(o.id, on: $0) })).lineLimit(1)
                }
            }
            Picker("Brand", selection: Binding(get: { card.brand }, set: { v in auto.choose { $0.brand = v } })) {
                Text("None").tag("")
                ForEach(card.brands) { Text($0.name).tag($0.id) }
            }
            .fixedSize()
            if !summary.isEmpty { Text(summary).font(.callout).foregroundStyle(.secondary) }
            HStack(spacing: 6) {
                Text((card.output_folder as NSString).abbreviatingWithTildeInPath).lineLimit(1).truncationMode(.middle)
                Button("Change…") { auto.chooseFolder() }.controlSize(.small)
            }
            .font(.callout).foregroundStyle(.secondary)
            ForEach(card.notes, id: \.self) { Text("• " + $0).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true) }
            HStack {
                Spacer()
                if auto.isChecking { ProgressView().controlSize(.small) }
                Button("Not yet") { auto.dismissStart() }
                Button("Start") { auto.launch() }.buttonStyle(.borderedProminent).keyboardShortcut(.defaultAction)
                    .disabled(auto.isChecking || !card.outputs.contains(where: \.selected))
            }
        }
        .padding(14)
        .background(Color.accentColor.opacity(0.07), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.accentColor.opacity(0.35)))
    }
}

/// "Spec updated" and "Fixed N issues".
struct AutoChangeRow: View {
    var message: ChatMessage
    @ObservedObject var auto: AutoModel
    @ObservedObject var chat: AssistantModel

    var body: some View {
        DisclosureGroup {
            Text(message.detail ?? "").font(.caption).foregroundStyle(.secondary).frame(maxWidth: .infinity, alignment: .leading)
        } label: {
            HStack {
                Label(message.text, systemImage: message.role == .fixRound ? "wrench.and.screwdriver" : "doc.text").font(.callout)
                Spacer()
                if message.role == .specUpdated {
                    Button("Show spec") { auto.document.setMode("expert") }.controlSize(.small)
                } else if auto.canUndo(message) {
                    Button("Undo") { auto.undo(message) }.controlSize(.small)
                }
            }
        }
    }
}

// MARK: Runs

/// Pinned above the instructions while a run is active.
struct AutoRunStatus: View {
    @ObservedObject var runs: RunController
    @State private var showDetails = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(runs.statusLine).font(.headline)
                Spacer()
                Text(Fmt.elapsed(runs.elapsed)).monospacedDigit()
                if let c = runs.claudeUSD { Text(Fmt.money(c)).monospacedDigit().foregroundStyle(.secondary) }
                Button(runs.isStopping ? "Stopping…" : "Stop") { runs.stop() }.disabled(runs.isStopping)
            }
            if let q = runs.question {
                VStack(alignment: .leading, spacing: 6) {
                    Label("Critical · The run is waiting", systemImage: "exclamationmark.octagon.fill").font(.caption.weight(.semibold)).foregroundStyle(.red)
                    QuestionCard(questions: q.questions, state: .pending, answers: [:], onAnswer: { runs.answer($0) }, onDismiss: nil)
                }
            }
            RunStages(runs: runs).font(.callout)
            DisclosureGroup("Details", isExpanded: $showDetails) {
                TranscriptScrollView(items: runs.transcript, streaming: runs.streamingText).frame(height: 180)
            }
        }
        .frame(maxWidth: 820)
        .frame(maxWidth: .infinity)
    }
}

/// A run in the conversation: its status, then its outputs.
struct AutoRunMessage: View {
    @ObservedObject var document: ProjectDocument
    @ObservedObject var runs: RunController
    var message: ChatMessage
    @State private var results: RunResults?
    @State private var showSummary = false

    private var record: RunRecord? { document.project.runs.first { $0.id == message.refID } }
    private var succeeded: Bool { record?.status.hasPrefix("succeeded") == true }

    var body: some View {
        if let r = record {
            VStack(alignment: .leading, spacing: 10) {
                Label("\(r.status == "running" ? "Run started" : RunStatus.label(r.status)) · \(Fmt.when(r.started))", systemImage: RunStatus.symbol(r.status))
                    .foregroundStyle(StatusColor.run(r.status)).font(.callout.weight(.medium))
                if succeeded {
                    ForEach((results?.outputs ?? []).filter { $0.exists && !$0.incomplete }) { OutputCard(file: $0) }
                    if let summary = results?.summary, !summary.isEmpty {
                        MarkdownText(text: showSummary ? summary : Self.firstParagraph(summary))
                        Button(showSummary ? "Show less" : "Show more") { showSummary.toggle() }.buttonStyle(.link)
                    }
                } else if r.status != "running" {
                    if !message.text.isEmpty { Text(message.text).textSelection(.enabled) }
                    if message.id == document.auto.session?.messages.last(where: { $0.role == .run })?.id, !runs.isRunning {
                        HStack {
                            Button("Try again") { document.auto.retry() }
                            Button("Ask the Assistant") { document.auto.askAboutFailure(message.text.isEmpty ? RunStatus.label(r.status) : message.text) }
                        }
                    }
                }
            }
            .task(id: r.status) {
                results = runs.results(for: r)
                if message.id == document.auto.session?.messages.last?.id { document.assistant.scrollTrigger += 1 }
            }
        }
    }

    /// The first paragraph that isn't a heading.
    static func firstParagraph(_ text: String) -> String {
        text.components(separatedBy: "\n\n").map { $0.split(separator: "\n").filter { !$0.hasPrefix("#") }.joined(separator: "\n") }.first { !$0.isEmpty } ?? text
    }
}
