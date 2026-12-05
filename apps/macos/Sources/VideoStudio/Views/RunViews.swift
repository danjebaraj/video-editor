import SwiftUI
import AppKit
import AVKit

// MARK: Validation report (spec §11)

struct ValidationView: View {
    @ObservedObject var document: ProjectDocument
    @ObservedObject private var app = AppState.shared

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                if let r = document.report {
                    summaryChip("\(r.blockers)", "Blockers", r.blockers > 0 ? .red : .secondary)
                    summaryChip("\(r.warnings)", "Warnings", r.warnings > 0 ? .orange : .secondary)
                    summaryChip("\(r.infos)", "Notes", .secondary)
                } else {
                    Text("Not validated yet").foregroundStyle(.secondary)
                }
                Spacer()
                if document.isValidating { ProgressView().controlSize(.small) }
                Button("Validate") { Task { await document.validate() } }.disabled(document.isValidating).help("Run the static checks (⇧⌘V)")
                Menu {
                    Button("Dry Run…") { document.runs.requestDryRun() }.disabled(!app.assistantAvailable || document.runs.isRunning)
                } label: { Image(systemName: "ellipsis.circle") }
                .menuStyle(.borderlessButton).fixedSize()
                .help("A dry run has a cheaper model write the edit and run cutline's checks, without rendering finals or generating audio")
                .accessibilityLabel("More validation actions")
            }
            .controlSize(.small)
            .padding(.horizontal, 12).padding(.vertical, 8)
            Divider()
            if let r = document.report {
                if r.issues.isEmpty {
                    EmptyState(symbol: "checkmark.seal", title: "Ready to run", message: "No problems were found.")
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 8) {
                            estimates(r)
                            Button { document.assistant.askToFix() } label: {
                                Label("Ask Assistant to Fix", systemImage: "sparkles").frame(maxWidth: .infinity)
                            }
                            .help("Opens the Assistant with a request to fix these findings. The findings are sent along; you can edit the request before sending.")
                            .disabled(!app.assistantAvailable || document.assistant.isRunning)
                            ForEach(r.issues) { issue in IssueRow(document: document, issue: issue) }
                        }
                        .padding(12)
                    }
                }
            } else {
                EmptyState(symbol: "checkmark.shield", title: "Validate before you run", message: "Validation checks the tools, media, spec, brand, outputs and budget, so problems are caught before an expensive run.",
                           action: ("Validate", { Task { await document.validate() } }))
            }
        }
        // Back from System Settings: check again, so a permission that was just allowed clears.
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            guard document.report?.issues.contains(where: { $0.rule == "capture_permission" }) == true, !document.runs.isRunning else { return }
            Task { await document.validate() }
        }
    }

    /// The report as plain text, one issue per paragraph.
    static func text(of report: ValidationReport) -> String {
        report.issues.map(IssueRow.text).joined(separator: "\n\n")
    }

    private func summaryChip(_ n: String, _ label: String, _ color: Color) -> some View {
        HStack(spacing: 4) {
            Text(n).font(.callout.weight(.semibold).monospacedDigit()).foregroundStyle(color)
            Text(label).font(.caption).foregroundStyle(.secondary)
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private func estimates(_ r: ValidationReport) -> some View {
        let e = r.estimates
        VStack(alignment: .leading, spacing: 3) {
            if e.claude_usd_high > 0 {
                Text("Assistant: about \(Fmt.money(e.claude_usd_low))–\(Fmt.money(e.claude_usd_high)) (approximate)")
            }
            if e.eleven_credits > 0 {
                Text("ElevenLabs: about \(e.eleven_credits) credits of a \(e.eleven_cap) cap" + (e.eleven_remaining.map { " · \($0) left on the account" } ?? ""))
            }
            if e.disk_bytes > 0 {
                Text("Disk: about \(Fmt.bytes(e.disk_bytes)) needed" + (e.free_bytes.map { " · \(Fmt.bytes($0)) free" } ?? ""))
            }
            if let d = e.duration_s { Text("Planned length: \(Fmt.duration(d))" + (e.voice_over_words > 0 ? " · \(e.voice_over_words) words of voice-over" : "")) }
        }
        .font(.caption).foregroundStyle(.secondary)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(8)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 6))
        .overlay(alignment: .topTrailing) { CopyButton("Copy all validation results") { Self.text(of: r) }.padding(6) }
    }
}

struct IssueRow: View {
    @ObservedObject var document: ProjectDocument
    var issue: ValidationIssue

    private var symbol: String {
        switch issue.severity {
        case "blocker": return "xmark.octagon.fill"
        case "warning": return "exclamationmark.triangle.fill"
        default: return "info.circle"
        }
    }

    /// "Warning: title", its detail, and the spec line when it has one.
    static func text(of issue: ValidationIssue) -> String {
        var s = "\(issue.severity.capitalized): \(issue.title)"
        if let d = issue.detail, !d.isEmpty { s += "\n\(d)" }
        if let line = issue.fix?.line { s += "\n(spec line \(line))" }
        return s
    }

    private var fixLabel: String {
        guard let f = issue.fix else { return "" }
        switch f.kind {
        case "spec": return f.line.map { "Line \($0)" } ?? "Spec"
        case "media": return "Media"
        case "brand": return "Brand"
        case "outputs", "run_config": return "Outputs"
        case "project": return "Project"
        case "settings": return "Settings"
        default: return "Show"
        }
    }

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: symbol).foregroundStyle(StatusColor.severity(issue.severity)).frame(width: 16)
            VStack(alignment: .leading, spacing: 3) {
                Text(issue.title).font(.callout.weight(.medium)).fixedSize(horizontal: false, vertical: true)
                if let d = issue.detail { Text(d).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true).textSelection(.enabled) }
                HStack(spacing: 8) {
                    if let permission = issue.fix.flatMap({ $0.kind == "permission" ? CapturePermission(rawValue: $0.target ?? "") : nil }) {
                        // One click: the app is added to the list and System Settings opens on it.
                        Button("Allow \(permission.title)…") { permission.allow() }
                            .controlSize(.small)
                            .help("Opens System Settings with Syncfusion Video Studio in the \(permission.title) list. Turn its switch on there.")
                    } else if issue.fix?.kind == "brand", issue.fix?.target == "update", document.brandUpdateAvailable {
                        // One click: the project takes the library's current copy of the preset.
                        Button("Update to Latest") { document.updateBrandToLatest() }
                            .controlSize(.small)
                            .help("Replaces this project's copy of the brand preset with the one in the library")
                    } else if issue.fix != nil {
                        Button(fixLabel + " →") { document.reveal(issue.fix) }.buttonStyle(.link).font(.caption)
                            .accessibilityLabel("Go to \(fixLabel)")
                    }
                    if issue.severity == "warning" {
                        Toggle("Acknowledge", isOn: Binding(get: { document.acknowledged.contains(issue.id) }, set: { on in
                            if on { document.acknowledged.insert(issue.id) } else { document.acknowledged.remove(issue.id) }
                        }))
                        .toggleStyle(.checkbox).font(.caption).controlSize(.small)
                        .help("Accept this warning for the next run")
                    }
                }
            }
            Spacer(minLength: 0)
            Button { document.assistant.askToFix(issue: issue) } label: { Image(systemName: "sparkles") }
                .buttonStyle(.borderless)
                .help("Ask the Assistant to fix this")
                .accessibilityLabel("Ask the Assistant to fix this")
                .disabled(document.assistant.isRunning)
            CopyButton("Copy this result") { Self.text(of: issue) }
        }
        .padding(8)
        .background(StatusColor.severity(issue.severity).opacity(issue.severity == "info" ? 0.05 : 0.08), in: RoundedRectangle(cornerRadius: 6))
        .opacity(document.acknowledged.contains(issue.id) ? 0.6 : 1)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(issue.severity): \(issue.title)")
    }
}

// MARK: Run confirmation (spec §12.1)

struct RunConfirmSheet: View {
    @ObservedObject var document: ProjectDocument
    @State var plan: RunPlan
    @ObservedObject private var app = AppState.shared
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let warnings = plan.report.issues.filter { $0.severity == "warning" }
        VStack(alignment: .leading, spacing: 14) {
            Text(title).font(.title3.weight(.semibold))
            if plan.isAudioReview {
                Text("Builds the soundtrack of one output from the spec (voice-over, music, effects and the clips' own sound) so you can listen before any video is rendered.")
                    .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 12, verticalSpacing: 8) {
                if plan.isAudioReview {
                    GridRow {
                        Text("Output").foregroundStyle(.secondary)
                        if plan.outputs.count > 1 && plan.revise == nil {
                            Picker("Output", selection: Binding(get: { plan.audioOutput ?? plan.outputs.first?.id ?? "" }, set: { plan.audioOutput = $0 })) {
                                ForEach(plan.outputs) { o in Text("\(o.name ?? o.id)  \(o.width ?? 0)×\(o.height ?? 0)").tag(o.id) }
                            }
                            .labelsHidden().fixedSize()
                            .help("The output whose timing and audio settings to audition")
                            .accessibilityLabel("Output to audition")
                        } else {
                            Text(auditioned.map { $0.name ?? $0.id } ?? "—").font(.callout)
                        }
                    }
                } else {
                    GridRow {
                        Text("Outputs").foregroundStyle(.secondary)
                        VStack(alignment: .leading, spacing: 2) {
                            ForEach(plan.outputs) { o in
                                Text("\(o.name ?? o.id)  ").font(.callout) + Text("\(o.width ?? 0)×\(o.height ?? 0)").font(.caption).foregroundColor(.secondary)
                            }
                        }
                    }
                }
                GridRow {
                    Text("Model").foregroundStyle(.secondary)
                    if app.usesCodex {
                        // This run's Codex model, sent as `codex_model` (BUG-fond-crane-62ZP).
                        CodexModelPicker(title: "", model: $plan.codexModel).labelsHidden()
                            .help("Starts as the run config's Codex model; Codex default follows Settings › Codex")
                    } else {
                        ModelPicker(title: "", model: $plan.model).labelsHidden()
                    }
                }
                if !plan.isAudioReview {
                    GridRow {
                        Text("Quality").foregroundStyle(.secondary)
                        Text(plan.runConfig.quality == "draft" ? "Draft" : "Final")
                    }
                }
                GridRow {
                    Text("Estimated cost").foregroundStyle(.secondary)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Assistant: about \(Fmt.money(plan.report.estimates.claude_usd_low))–\(Fmt.money(plan.report.estimates.claude_usd_high)) (approximate)")
                        if plan.report.estimates.eleven_credits > 0 { Text("ElevenLabs: about \(plan.report.estimates.eleven_credits) credits (cap \(plan.runConfig.eleven_credit_cap))") }
                    }
                    .font(.callout)
                }
                if !plan.isAudioReview {
                    GridRow {
                        Text("Output folder").foregroundStyle(.secondary)
                        Text(plan.outputFolder).font(.callout).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
                    }
                }
                if plan.revise == nil && !plan.isAudioReview {
                    GridRow {
                        Text("Dry run").foregroundStyle(.secondary)
                        Toggle("Do a dry run first with \(document.effectiveModelLabel(.dry_run))", isOn: $plan.dryRunFirst)
                            .help(app.usesCodex ? "The Codex dry run model is set in Project › Models, or in Settings › Codex for projects that follow the default" : "The dry run model is set in Project › Models, or in Settings › Claude for projects that follow the default")
                    }
                }
            }
            if let r = plan.revise {
                Text("Feedback").font(.caption).foregroundStyle(.secondary)
                Text(r.feedback).font(.callout).padding(8).frame(maxWidth: .infinity, alignment: .leading).background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 6))
            }
            if !warnings.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Label("\(warnings.count) warning\(warnings.count == 1 ? "" : "s") will be accepted for this run", systemImage: "exclamationmark.triangle.fill").foregroundStyle(.orange).font(.callout.weight(.medium))
                    ForEach(warnings.prefix(5)) { w in Text("• " + w.title).font(.caption).foregroundStyle(.secondary).lineLimit(2) }
                    if warnings.count > 5 { Text("…and \(warnings.count - 5) more in the Validation tab").font(.caption).foregroundStyle(.secondary) }
                }
            }
            HStack {
                Button("Show Validation") {
                    document.runs.plan = nil
                    document.inspectorTab = .validation
                }
                Spacer()
                Button("Cancel") { document.runs.plan = nil }.keyboardShortcut(.cancelAction)
                Button(plan.isAudioReview ? "Build Soundtrack" : plan.dryRunFirst ? "Start Dry Run" : "Run") { document.runs.confirm(plan) }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(22)
        .frame(width: 520)
    }

    private var auditioned: ResolvedOutput? { plan.outputs.first { $0.id == plan.audioOutput } ?? plan.outputs.first }

    private var title: String {
        switch (plan.isAudioReview, plan.revise != nil) {
        case (true, false): return "Audio Review with “\(plan.runConfig.name)”"
        case (true, true): return "Revise the Audio Review"
        case (false, false): return "Run “\(plan.runConfig.name)”"
        case (false, true): return "Revise with “\(plan.runConfig.name)”"
        }
    }
}

/// After a dry run that found something: continue to production, or stop and fix the spec.
struct DryRunFindingsSheet: View {
    @ObservedObject var document: ProjectDocument

    var body: some View {
        let findings = document.runs.dryRunFindings
        let r = findings?.readiness
        VStack(alignment: .leading, spacing: 12) {
            Label("The dry run found points to look at", systemImage: "exclamationmark.triangle.fill").font(.title3.weight(.semibold)).foregroundStyle(.orange)
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    section("Unclear in the spec", r?.ambiguities ?? [])
                    section("Missing media", r?.missing_media ?? [])
                    section("Risks", r?.risks ?? [])
                    section("Assumptions the dry run made", r?.assumptions ?? [])
                    section("Made during the production run (nothing to do)", r?.planned ?? [])
                    if let n = r?.notes, !n.isEmpty {
                        Text(n).font(.callout).foregroundStyle(.secondary).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                            .copyable("Copy the notes") { n }
                    }
                }
            }
            .frame(maxHeight: 300)
            HStack {
                Button("Ask Assistant to Fix the Spec") {
                    if let r { document.assistant.askToFix(r) }
                    document.runs.dryRunFindings = nil
                }
                if let r { CopyButton("Copy every finding as Markdown", title: "Copy All") { Self.markdown(of: r) }.buttonStyle(.bordered) }
                Spacer()
                Button("Stop Here") { document.runs.dryRunFindings = nil }.keyboardShortcut(.cancelAction)
                Button("Run Anyway") { document.runs.continueAfterDryRun() }
            }
        }
        .padding(22)
        .frame(width: 540)
    }

    /// The findings as Markdown, section by section, ready to paste into a note or an issue.
    static func markdown(of r: ReadinessReport) -> String {
        var out: [String] = []
        let sections: [(String, [ReadinessFinding])] = [
            ("Unclear in the spec", r.ambiguities), ("Missing media", r.missing_media), ("Risks", r.risks),
            ("Assumptions the dry run made", r.assumptions), ("Made during the production run", r.planned ?? []),
        ]
        for (title, items) in sections where !items.isEmpty {
            let lines = items.map { "- " + text(of: $0).replacingOccurrences(of: "\n", with: "\n  ") }
            out.append("## \(title)\n\n" + lines.joined(separator: "\n"))
        }
        if let notes = r.notes, !notes.isEmpty { out.append("## Notes\n\n\(notes)") }
        return out.joined(separator: "\n\n") + "\n"
    }

    static func text(of f: ReadinessFinding) -> String {
        var s = f.text
        if let line = f.spec_line { s += " (spec line \(line))" }
        if let d = f.detail, !d.isEmpty { s += "\n\(d)" }
        return s
    }

    @ViewBuilder private func section(_ title: String, _ items: [ReadinessFinding]) -> some View {
        if !items.isEmpty {
            Text(title).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            ForEach(Array(items.enumerated()), id: \.offset) { _, f in
                HStack(alignment: .top, spacing: 6) {
                    Text("•")
                    VStack(alignment: .leading, spacing: 1) {
                        Text(f.text).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                        if let d = f.detail { Text(d).font(.caption).foregroundStyle(.secondary).textSelection(.enabled) }
                    }
                    Spacer(minLength: 0)
                    CopyButton("Copy this finding") { Self.text(of: f) }
                    if let line = f.spec_line {
                        Button("Line \(line)") {
                            document.runs.dryRunFindings = nil
                            document.jump(toLine: line)
                        }
                        .buttonStyle(.link).font(.caption)
                    }
                }
                .font(.callout)
            }
        }
    }
}

// MARK: Run inspector: live progress, then results and logs (spec §12.3, §12.5, §15)

struct RunInspector: View {
    @ObservedObject var document: ProjectDocument
    @ObservedObject private var runs: RunController

    init(document: ProjectDocument) {
        self.document = document
        self.runs = document.runs
    }

    var body: some View {
        if runs.isRunning {
            LiveRunView(document: document, runs: runs)
        } else if let id = document.selectedRunID ?? document.project.runs.last?.id, let record = document.project.runs.first(where: { $0.id == id }) {
            RunResultView(document: document, record: record).id(record.id + record.status)
        } else {
            VStack(spacing: 8) {
                EmptyState(symbol: "play.circle", title: "No run yet", message: "Run validates the project, then the Assistant drives cutline to produce the outputs. Audio Review builds only the soundtrack, to listen to before any video is rendered. Progress, results and logs appear here.",
                           action: ("Run", { runs.requestRun() }))
                Button("Audio Review…") { runs.requestRun(audioReview: true) }
                    .disabled(!AppState.shared.assistantAvailable || runs.isPreparing)
                    .help("Build and play the soundtrack from the spec, without rendering video")
                    .padding(.bottom, 16)
            }
        }
    }
}

/// The stages of the live run, with the current one's progress.
struct RunStages: View {
    @ObservedObject var runs: RunController

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            ForEach(runs.stages.filter { RunController.shows(stage: $0.id, kind: runs.kind) }) { s in
                HStack(spacing: 8) {
                    Group {
                        switch s.state {
                        case .pending: Image(systemName: "circle").foregroundStyle(.tertiary)
                        case .active: ProgressView().controlSize(.small)
                        case .done: Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                        case .failed: Image(systemName: "exclamationmark.circle.fill").foregroundStyle(.orange)
                        }
                    }
                    .frame(width: 18)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(s.label).foregroundStyle(s.state == .pending ? Color.secondary : Color.primary)
                        if s.state == .active {
                            if let f = runs.fraction { ProgressView(value: f).progressViewStyle(.linear) }
                            if !runs.progressDetail.isEmpty { Text(runs.progressDetail).font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle) }
                        }
                    }
                    Spacer(minLength: 0)
                    if s.seconds > 0 { Text(Fmt.elapsed(s.seconds)).font(.caption.monospacedDigit()).foregroundStyle(.secondary) }
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel("\(s.label): \(s.state == .active ? "in progress" : s.state == .done ? "done" : s.state == .failed ? "had a failure" : "waiting")")
            }
        }
    }
}

struct LiveRunView: View {
    @ObservedObject var document: ProjectDocument
    @ObservedObject var runs: RunController
    @State private var showTranscript = true

    var body: some View {
        VStack(spacing: 0) {
            // The run details and the Transcript header stay put; only the transcript body scrolls
            // (FEAT-humble-parrot-M68S). The details scroll on their own only when the inspector is
            // too short to show them whole.
            GeometryReader { geo in
                VStack(alignment: .leading, spacing: 0) {
                    ViewThatFits(in: .vertical) {
                        details
                        ScrollView { details }.scrollBounceBehavior(.basedOnSize)
                    }
                    .frame(maxHeight: showTranscript ? geo.size.height * 0.55 : .infinity, alignment: .top)
                    transcriptHeader
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                    if showTranscript {
                        TranscriptScrollView(items: runs.transcript, streaming: runs.streamingText)
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    } else {
                        Spacer(minLength: 0)
                    }
                }
                .frame(width: geo.size.width, height: geo.size.height, alignment: .top)
            }
            Divider()
            HStack {
                if let f = runs.liveFolder {
                    Button("Reveal Folder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: f)]) }
                }
                Spacer()
                Button(role: .destructive) { runs.stop() } label: { Label(runs.isStopping ? "Stopping…" : "Stop", systemImage: "stop.fill") }
                    .disabled(runs.isStopping)
                    .help("Interrupts the Assistant, then after 5 seconds stops everything it started. Partial outputs and logs are kept.")
            }
            .controlSize(.small)
            .padding(10)
        }
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .firstTextBaseline) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(runs.kind == "dry_run" ? "Dry run" : runs.kind == "audio_review" ? "Audio Review" : "Production run").font(.headline)
                    Text(runs.liveModel).font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                Text(Fmt.elapsed(runs.elapsed)).font(.title3.monospacedDigit())
                    .accessibilityLabel("Elapsed \(Fmt.elapsed(runs.elapsed))")
            }
            if let q = runs.question {
                QuestionCard(questions: q.questions, state: .pending, answers: [:], onAnswer: { runs.answer($0) }, onDismiss: nil)
                if let t = q.timeout { Text("With no answer in \(t) s, the Assistant proceeds on its stated assumption.").font(.caption).foregroundStyle(.secondary) }
            }
            RunStages(runs: runs)
            costBox
            if !runs.warnings.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(Array(runs.warnings.enumerated()), id: \.offset) { _, w in
                        Label(w, systemImage: "exclamationmark.triangle.fill").font(.caption).foregroundStyle(.orange)
                    }
                }
            }
        }
        .padding([.horizontal, .top], 14)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// The Transcript disclosure control, outside the transcript's scroll area.
    private var transcriptHeader: some View {
        Button {
            withAnimation(.easeInOut(duration: 0.15)) { showTranscript.toggle() }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .rotationEffect(.degrees(showTranscript ? 90 : 0))
                    .foregroundStyle(.secondary)
                Text("Transcript").font(.callout)
                Spacer()
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Transcript")
        .accessibilityValue(showTranscript ? "expanded" : "collapsed")
        .accessibilityAddTraits(.isButton)
    }

    private var costBox: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                // Attributed to the provider this run started with.
                Text(runs.runProviderName).foregroundStyle(.secondary)
                Spacer()
                Text(runs.claudeUSD.map { (runs.costIsEstimate ? "about " : "") + Fmt.money($0) } ?? "—").monospacedDigit()
            }
            .help(runs.costIsEstimate ? "Estimated from token counts while the run is in progress; the final figure comes from \(runs.runProviderName)." : "Reported by \(runs.runProviderName)")
            if runs.kind != "dry_run" {
                HStack {
                    Text("ElevenLabs credits").foregroundStyle(.secondary)
                    Spacer()
                    Text("\(runs.elevenCredits) of \(runs.elevenCap)").monospacedDigit()
                }
                ProgressView(value: min(1, Double(runs.elevenCredits) / Double(max(1, runs.elevenCap)))).progressViewStyle(.linear).tint(.orange)
            }
        }
        .font(.callout)
        .padding(10)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// The live transcript in its own vertical scroll area. Scrolling stops at either end without moving
/// the run section around it; a reading position on an earlier entry is kept while new entries arrive
/// (the top visible entry is the scroll anchor, so entries trimmed from the start don't shift it).
struct TranscriptScrollView: View {
    var items: [TranscriptItem]
    var streaming: String
    @State private var topID: UUID?

    var body: some View {
        ScrollView(.vertical) {
            TranscriptView(items: items, streaming: streaming, lazy: true)
                .padding(.horizontal, 14)
                .padding(.bottom, 10)
        }
        .scrollPosition(id: $topID, anchor: .top)
        .scrollBounceBehavior(.basedOnSize)
        .font(.callout)
        .accessibilityLabel("Transcript entries")
    }
}

struct TranscriptView: View {
    var items: [TranscriptItem]
    var streaming: String
    /// In its own scroll area: every kept entry, laid out lazily, each a scroll target so the
    /// reading position can be held on it.
    var lazy = false

    var body: some View {
        if lazy {
            LazyVStack(alignment: .leading, spacing: 5) { entries(Array(items)) }
                .scrollTargetLayout()
                .padding(.top, 2)
        } else {
            VStack(alignment: .leading, spacing: 5) { entries(Array(items.suffix(200))) }
                .padding(.top, 6)
        }
    }

    @ViewBuilder
    private func entries(_ shown: [TranscriptItem]) -> some View {
            ForEach(shown) { item in
                switch item.role {
                case "assistant":
                    MarkdownText(text: item.text).font(.callout)
                case "tool":
                    if item.failed {
                        // Not the run failing: a step that didn't work, which the Assistant reads and retries.
                        Label { Text(Self.inline(item.text)) } icon: { Image(systemName: "exclamationmark.circle") }.font(.caption)
                            .foregroundStyle(.orange).lineLimit(3).textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .help("This step didn't work. The Assistant sees the same message and usually tries again; the run continues.\n\n" + (item.detail ?? ""))
                            .copyable("Copy the details") { item.text + "\n\n" + (item.detail ?? "") }
                    } else {
                        Label { Text(Self.inline(item.text)) } icon: { Image(systemName: "wrench.and.screwdriver") }.font(.caption)
                            .foregroundStyle(.secondary).lineLimit(2).help(item.detail ?? "")
                    }
                case "error":
                    Label(item.text, systemImage: "exclamationmark.triangle.fill").font(.caption).foregroundStyle(.red).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .copyable("Copy the error") { item.text }
                default:
                    Text(item.text).font(.caption).foregroundStyle(.secondary)
                }
            }
            if !streaming.isEmpty { Text(streaming).font(.callout).foregroundStyle(.secondary).frame(maxWidth: .infinity, alignment: .leading) }
    }

    /// Inline Markdown (code spans in tool summaries).
    static func inline(_ s: String) -> AttributedString {
        (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
    }
}

enum RunResultTab: String, CaseIterable { case results = "Results", summary = "Summary", logs = "Logs" }

struct RunResultView: View {
    @ObservedObject var document: ProjectDocument
    var record: RunRecord
    @State private var results: RunResults?
    @State private var tab: RunResultTab = .results
    @State private var showRevise = false
    @State private var feedback = ""

    var body: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    Image(systemName: RunStatus.symbol(record.status)).foregroundStyle(StatusColor.run(record.status))
                    Text(RunStatus.label(record.status)).font(.headline)
                    Spacer()
                    if record.kind == "dry_run" { Text("Dry run").font(.caption).padding(.horizontal, 6).background(Color(nsColor: .quaternaryLabelColor), in: Capsule()) }
                    if record.kind == "audio_review" { Text("Audio Review").font(.caption).padding(.horizontal, 6).background(Color(nsColor: .quaternaryLabelColor), in: Capsule()) }
                }
                Text([record.run_config_name ?? "", Fmt.when(record.started), record.providerName, record.model.map { AppState.shared.models.displayName($0) } ?? "", record.cost_usd.map { Fmt.money($0) } ?? "",
                      (record.eleven_credits ?? 0) > 0 ? "\(record.eleven_credits!) credits" : ""].filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.caption).foregroundStyle(.secondary)
                if let m = results?.run?["message"]?.stringValue { Text(m).font(.callout).foregroundStyle(record.status == "failed" ? Color.red : Color.secondary).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading).copyable("Copy the message") { m } }
                if let blocking = results?.blocking, !blocking.isEmpty { BlockingInputsView(items: blocking) }
                // An Audio Review's warnings (a silent timeline among them) come before the player.
                if record.kind == "audio_review", let warnings = results?.run?["warnings"]?.arrayValue?.compactMap(\.stringValue), !warnings.isEmpty {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(warnings, id: \.self) { w in Label(w, systemImage: "exclamationmark.triangle.fill").font(.caption).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true) }
                    }
                }
                Picker("", selection: $tab) { ForEach(RunResultTab.allCases, id: \.self) { Text($0.rawValue).tag($0) } }
                    .pickerStyle(.segmented).labelsHidden().accessibilityLabel("Run detail")
            }
            .padding(12)
            Divider()
            if results?.exists == false {
                EmptyState(symbol: "questionmark.folder", title: "The run folder has moved", message: record.folder, action: ("Locate…", locate))
            } else {
                switch tab {
                case .results: resultsTab
                case .summary: summaryTab
                case .logs: LogsView(folder: URL(fileURLWithPath: record.folder), logs: results?.logs ?? [])
                }
            }
            Divider()
            HStack {
                Button("Reveal") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: record.folder)]) }
                Spacer()
                if record.kind == "production" || record.kind == "audio_review" {
                    Button("Revise…") { showRevise = true }.disabled(document.runs.isRunning || record.claude_session == nil || !AppState.shared.assistantAvailable)
                        .help(record.kind == "audio_review" ? "Give feedback and build a new take of the soundtrack; this take stays playable" : "Give feedback and continue this run with the Assistant in a new run folder")
                    Button("Re-run") {
                        if document.project.runConfig(record.run_config) != nil { document.selectedRunConfigID = record.run_config }
                        document.runs.requestRun(audioReview: record.kind == "audio_review", audioOutput: auditionedOutput)
                    }
                    .disabled(document.runs.isRunning || !AppState.shared.assistantAvailable)
                    .help("Run this run config again")
                }
            }
            .controlSize(.small)
            .padding(10)
        }
        .task(id: record.id + record.status) { load() }
        .sheet(isPresented: $showRevise) {
            VStack(alignment: .leading, spacing: 12) {
                Text(record.kind == "audio_review" ? "Revise this Audio Review" : "Revise this run").font(.title3.weight(.semibold))
                Text(record.kind == "audio_review" ? "Say what to change in the soundtrack. The Assistant mixes it again, reusing audio that hasn't changed, into a new review; this take stays playable to compare." : "Say what to change. The Assistant continues from this run's edit and audio, and writes a new run folder linked to this one.").font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                TextEditor(text: $feedback).font(.body).frame(height: 120).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color(nsColor: .separatorColor)))
                    .accessibilityLabel("Feedback")
                HStack {
                    Spacer()
                    Button("Cancel") { showRevise = false }.keyboardShortcut(.cancelAction)
                    Button("Continue…") {
                        showRevise = false
                        if document.project.runConfig(record.run_config) != nil { document.selectedRunConfigID = record.run_config }
                        document.runs.requestRun(revise: (record.id, feedback), audioReview: record.kind == "audio_review", audioOutput: auditionedOutput)
                    }
                    .keyboardShortcut(.defaultAction)
                    .disabled(feedback.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .padding(20).frame(width: 460)
        }
    }

    /// The output an Audio Review auditioned, so a revision or a re-run auditions the same one.
    private var auditionedOutput: String? { results?.outputs.first?.output_id }

    private func load() {
        let folder = record.folder
        Task {
            let r: RunResults? = try? await Core.async("run.results", ["folder": folder])
            results = r
            if record.kind == "dry_run" { tab = .summary }
        }
    }

    private func locate() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.message = "Choose the run folder (it contains a logs folder)."
        if panel.runModal() == .OK, let url = panel.url { document.relocateRun(record.id, to: url) }
    }

    private var resultsTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                if record.kind == "audio_review", let outputs = results?.outputs, !outputs.isEmpty {
                    ForEach(outputs) { o in AudioReviewCard(file: o, failed: record.status == "failed" || record.status == "cancelled") }
                } else if let outputs = results?.outputs, !outputs.isEmpty {
                    ForEach(outputs) { o in OutputCard(file: o) }
                } else if record.kind == "dry_run" {
                    Text("A dry run renders no outputs. Its findings are in Summary and in the Validation tab.").font(.callout).foregroundStyle(.secondary)
                    if let r = results?.readiness {
                        Button("Show Findings in Validation") { document.addDryRunFindings(r) }
                    }
                } else if results != nil {
                    Text("This run produced no outputs.").font(.callout).foregroundStyle(.secondary)
                } else {
                    ProgressView().frame(maxWidth: .infinity)
                }
                if let p = results?.project_json5 {
                    Button { NSWorkspace.shared.open(URL(fileURLWithPath: p)) } label: { Label("View project.json5", systemImage: "doc.text") }
                        .buttonStyle(.link).help("The cutline project the Assistant wrote for this run (read-only artifact)")
                }
            }
            .padding(12)
        }
    }

    private var summaryTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                if let r = results?.readiness {
                    Label(r.ready ? "The Assistant judged the spec ready for production." : "The Assistant judged the spec not ready yet.", systemImage: r.ready ? "checkmark.seal" : "exclamationmark.triangle")
                        .foregroundStyle(r.ready ? Color.green : Color.orange).font(.callout)
                    if !r.estimated_durations.isEmpty {
                        Text("Estimated length: " + r.estimated_durations.sorted { $0.key < $1.key }.map { "\($0.key) \(Fmt.duration($0.value))" }.joined(separator: ", ")).font(.caption).foregroundStyle(.secondary)
                    }
                    Button("Show Findings in Validation") { document.addDryRunFindings(r) }
                }
                if let summary = results?.summary, !summary.isEmpty {
                    MarkdownText(text: summary).font(.system(size: 12))
                } else {
                    Text("No summary was written.").font(.system(size: 12)).foregroundStyle(.secondary)
                }
            }
            .padding(12)
        }
    }
}

/// What stopped a failed run: the missing audio source or the credit cap, named from its logs.
struct BlockingInputsView: View {
    var items: [BlockingInput]

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Blocked by").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            ForEach(items, id: \.self) { b in
                Label {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(b.title).font(.callout.weight(.medium))
                        Text(b.detail).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    }
                } icon: {
                    Image(systemName: b.kind == "credit_cap" ? "gauge.with.dots.needle.100percent" : "waveform.slash").foregroundStyle(.red)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .copyable("Copy this") { "\(b.title): \(b.detail)" }
                .accessibilityElement(children: .combine)
            }
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.red.opacity(0.07), in: RoundedRectangle(cornerRadius: 6))
    }
}

/// An Audio Review's result (FEAT-neat-osprey-DKK7): the auditioned output, play/pause, a seek
/// bar with the position and the duration. It plays the saved WAV; nothing is built again.
struct AudioReviewCard: View {
    var file: OutputFile
    /// A failed or stopped review offers nothing to play, even if a file is there.
    var failed: Bool
    @StateObject private var audio = AudioReviewPlayer()

    private var playable: Bool { file.exists && !file.incomplete && !failed }
    private var total: Double { audio.duration ?? file.duration_s ?? 0 }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                VStack(alignment: .leading, spacing: 1) {
                    Text(file.output_name).font(.callout.weight(.semibold))
                    Text("Soundtrack of this output" + (file.platform.isEmpty ? "" : " · \(file.platform)")).font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                if file.exists && !playable { Text("Incomplete").font(.caption2.weight(.semibold)).padding(.horizontal, 6).padding(.vertical, 1).background(Color.orange, in: Capsule()).foregroundStyle(.white) }
            }
            if playable {
                HStack(spacing: 10) {
                    Button { audio.toggle() } label: { Image(systemName: audio.isPlaying ? "pause.fill" : "play.fill").frame(width: 18) }
                        .help(audio.isPlaying ? "Pause" : "Play")
                        .accessibilityLabel(audio.isPlaying ? "Pause" : "Play")
                    Text(Fmt.elapsed(audio.position)).font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                        .accessibilityLabel("Position \(Fmt.elapsed(audio.position))")
                    Slider(value: Binding(get: { min(audio.position, max(0.01, total)) }, set: { audio.seek(to: $0) }), in: 0...max(0.01, total))
                        .controlSize(.small)
                        .accessibilityLabel("Seek")
                        .accessibilityValue("\(Fmt.elapsed(audio.position)) of \(Fmt.elapsed(total))")
                    Text(Fmt.elapsed(total)).font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                        .accessibilityLabel("Duration \(Fmt.elapsed(total))")
                }
                Text([Fmt.duration(total), Fmt.bytes(file.bytes), (file.path as NSString).lastPathComponent].joined(separator: " · "))
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                HStack {
                    Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: file.path)]) }
                    Button("Open") { NSWorkspace.shared.open(URL(fileURLWithPath: file.path)) }
                    Button("Copy Path") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(file.path, forType: .string)
                    }
                }
                .controlSize(.small)
            } else {
                Label(failed ? "The soundtrack wasn't completed, so there is nothing to play." : "The soundtrack wasn't produced.", systemImage: "xmark.circle").font(.callout).foregroundStyle(.red)
            }
        }
        .padding(10)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Audio Review of \(file.output_name)")
        .task(id: file.path) { if playable { await audio.load(URL(fileURLWithPath: file.path)) } }
        .onDisappear { audio.stop() }
    }
}

/// Plays one saved WAV and publishes its position for the seek bar.
@MainActor
final class AudioReviewPlayer: ObservableObject {
    @Published private(set) var isPlaying = false
    @Published private(set) var position: Double = 0
    @Published private(set) var duration: Double?
    private(set) var player: AVPlayer?
    private var observer: Any?
    private var endObserver: NSObjectProtocol?

    func load(_ url: URL) async {
        stop()
        let item = AVPlayerItem(url: url)
        let p = AVPlayer(playerItem: item)
        player = p
        observer = p.addPeriodicTimeObserver(forInterval: CMTime(seconds: 0.1, preferredTimescale: 600), queue: .main) { [weak self] t in
            MainActor.assumeIsolated { if self?.isPlaying == true { self?.position = t.seconds.isFinite ? t.seconds : 0 } }
        }
        endObserver = NotificationCenter.default.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: item, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.isPlaying = false
                self?.seek(to: 0)
            }
        }
        if let d = try? await AVURLAsset(url: url).load(.duration), d.seconds.isFinite, d.seconds > 0 { duration = d.seconds }
    }

    func toggle() {
        guard let player else { return }
        if isPlaying { player.pause() } else { player.play() }
        isPlaying.toggle()
    }

    func seek(to seconds: Double) {
        position = max(0, seconds)
        player?.seek(to: CMTime(seconds: position, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero)
    }

    func stop() {
        player?.pause()
        if let observer { player?.removeTimeObserver(observer) }
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        observer = nil
        endObserver = nil
        player = nil
        isPlaying = false
    }
}


/// One rendered output: player, duration, size, QA verdict, Reveal, Open With, Copy path.
struct OutputCard: View {
    var file: OutputFile
    @State private var player: AVPlayer?
    @State private var duration: Double?

    private var qaColor: Color {
        switch file.qa_verdict {
        case "pass": return .green
        case "warnings": return .orange
        case "fail": return .red
        default: return .secondary
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                VStack(alignment: .leading, spacing: 1) {
                    Text(file.output_name).font(.callout.weight(.semibold))
                    Text(file.platform + " · \(file.width)×\(file.height)").font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                if file.incomplete { Text("Incomplete").font(.caption2.weight(.semibold)).padding(.horizontal, 6).padding(.vertical, 1).background(Color.orange, in: Capsule()).foregroundStyle(.white) }
                Label("QA " + file.qa_verdict, systemImage: file.qa_verdict == "pass" ? "checkmark.seal.fill" : file.qa_verdict == "none" ? "questionmark.circle" : "exclamationmark.triangle.fill")
                    .font(.caption).foregroundStyle(qaColor)
            }
            if file.exists {
                if let player {
                    VideoPlayer(player: player).aspectRatio(CGFloat(file.width) / CGFloat(max(1, file.height)), contentMode: .fit).frame(maxWidth: .infinity, maxHeight: file.height > file.width ? 240 : 200).clipShape(RoundedRectangle(cornerRadius: 6))
                        .accessibilityLabel("Player for \(file.output_name)")
                }
                Text([duration.map(Fmt.duration) ?? "", Fmt.bytes(file.bytes), (file.path as NSString).lastPathComponent].filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                if let findings = file.qa_findings, !findings.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        ForEach(findings, id: \.self) { f in
                            Text("• \(f.check): \(f.message)").font(.caption).foregroundStyle(f.severity.hasPrefix("err") ? Color.red : (f.severity.hasPrefix("warn") ? Color.orange : Color.secondary)).fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
                HStack {
                    Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: file.path)]) }
                    Menu("Open With") {
                        Button("Default App") { NSWorkspace.shared.open(URL(fileURLWithPath: file.path)) }
                        ForEach(NSWorkspace.shared.urlsForApplications(toOpen: URL(fileURLWithPath: file.path)).prefix(8), id: \.self) { app in
                            Button(app.deletingPathExtension().lastPathComponent) {
                                NSWorkspace.shared.open([URL(fileURLWithPath: file.path)], withApplicationAt: app, configuration: NSWorkspace.OpenConfiguration())
                            }
                        }
                    }
                    .fixedSize()
                    Button("Copy Path") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(file.path, forType: .string)
                    }
                    if let srt = file.captions_srt { Button("Captions") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: srt)]) } }
                }
                .controlSize(.small)
            } else {
                Label("This file wasn't produced.", systemImage: "xmark.circle").font(.callout).foregroundStyle(.red)
            }
        }
        .padding(10)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
        .task(id: file.path) {
            guard file.exists else { return }
            let url = URL(fileURLWithPath: file.path)
            player = AVPlayer(url: url)
            if let d = try? await AVURLAsset(url: url).load(.duration), d.seconds.isFinite, d.seconds > 0 { duration = d.seconds } else { duration = file.duration_s }
        }
        .onDisappear { player?.pause() }
    }
}

// MARK: Logs (spec §15)

struct LogsView: View {
    var folder: URL
    var logs: [LogFile]
    @State private var selected: String?
    @State private var text = ""
    @State private var search = ""
    @State private var source = "all"
    @State private var severity = "all"
    @State private var preview = true

    /// A Markdown log (the summary, the prompts) can be read as a preview when no filter is on.
    private var isMarkdown: Bool { selected?.hasSuffix(".md") == true }
    private var showsPreview: Bool { isMarkdown && preview && search.isEmpty && severity == "all" }

    private var filtered: [LogFile] { logs.filter { source == "all" || $0.source == source } }

    private var visibleLines: [String] {
        var lines = text.components(separatedBy: "\n")
        if severity != "all" {
            let needles = severity == "error" ? ["error", "failed", "\"is_error\":true", "E_", "exit: 1", "deny"] : ["warn", "W_", "error", "failed", "E_", "deny"]
            lines = lines.filter { l in needles.contains { l.localizedCaseInsensitiveContains($0) } }
        }
        if !search.isEmpty { lines = lines.filter { $0.localizedCaseInsensitiveContains(search) } }
        return Array(lines.prefix(4000))
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                Picker("Source", selection: $source) {
                    Text("All sources").tag("all")
                    ForEach(["app", "claude", "cutline", "eleven", "helper", "prompt", "validation", "qa", "summary"], id: \.self) { Text($0.capitalized).tag($0) }
                }
                .labelsHidden().fixedSize()
                Picker("Severity", selection: $severity) {
                    Text("All lines").tag("all")
                    Text("Warnings and errors").tag("warning")
                    Text("Errors").tag("error")
                }
                .labelsHidden().fixedSize()
                Spacer(minLength: 0)
            }
            .controlSize(.small).padding(.horizontal, 10).padding(.top, 8)
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("Search this log", text: $search).textFieldStyle(.roundedBorder)
                if isMarkdown { PreviewToggle(preview: $preview).disabled(!search.isEmpty || severity != "all") }
                CopyButton("Copy what is shown of this log") { showsPreview ? text : visibleLines.joined(separator: "\n") }
            }
            .controlSize(.small).padding(.horizontal, 10).padding(.vertical, 6)
            List(filtered, selection: $selected) { f in
                HStack {
                    Text(f.name).font(.system(size: 11.5, design: .monospaced)).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    Text(Fmt.bytes(f.bytes)).font(.caption2).foregroundStyle(.secondary)
                }
                .tag(f.path as String?)
            }
            .frame(height: 130)
            Divider()
            Group {
                if showsPreview {
                    ScrollView { MarkdownBlocks(text: text).font(.system(size: 12)).padding(10) }
                } else {
                    ScrollView([.vertical, .horizontal]) {
                        Text(visibleLines.joined(separator: "\n")).font(.system(size: 11, design: .monospaced)).textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .topLeading).padding(8)
                    }
                }
            }
            .background(Color(nsColor: .textBackgroundColor))
            Divider()
            HStack {
                Button("Reveal") {
                    NSWorkspace.shared.activateFileViewerSelecting([selected.map { URL(fileURLWithPath: $0) } ?? folder.appendingPathComponent("logs")])
                }
                Button("Export Logs…") { RunActions.exportLogs(folder: folder) }
                    .help("A zip of everything needed to study this run: logs, the instructions the Assistant was given, the spec and the edit. Media paths can be redacted.")
                Button("Copy Issue Report") { RunActions.copyIssueReport(folder: folder) }
                    .help("A Markdown summary of cutline errors, warnings and failed QA checks with log excerpts")
                Spacer(minLength: 0)
            }
            .controlSize(.small).padding(8)
        }
        .onChange(of: selected) { load() }
        .onAppear {
            if selected == nil { selected = logs.first { $0.name == "summary.md" }?.path ?? logs.first?.path }
            load()
        }
    }

    private func load() {
        guard let selected else { text = ""; return }
        let path = selected
        Task {
            let t = await Task.detached { () -> String in
                guard let h = FileHandle(forReadingAtPath: path) else { return "" }
                defer { try? h.close() }
                // Large protocol logs are shown from their start; Reveal opens the whole file.
                let data = (try? h.read(upToCount: 1_500_000)) ?? Data()
                return String(decoding: data, as: UTF8.self)
            }.value
            text = t
        }
    }
}
