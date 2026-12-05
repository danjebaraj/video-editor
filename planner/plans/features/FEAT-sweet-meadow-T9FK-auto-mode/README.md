---
id: FEAT-sweet-meadow-T9FK
type: feature
title: Auto-mode
status: partial
implementation: partial
approved: yes
approved-on: 2026-12-04
priority: medium
created: 2026-12-04
updated: 2026-12-04
attachments:
  - file: images/image-20261204-151221.png
    kind: image
    size: 275714
    added: 2026-12-04
    description: "The current Assistant panel: the response window on top, the instruction box below. Auto mode makes this layout the centre of the window."
---

# Auto-mode

## Summary

Video Studio gets a second way of working. The current window (spec editor, sidebar, inspector) becomes **Expert Mode** and stays as it is. **Auto mode** is a conversation: the user writes a **prompt** (what the video should be, not the script) and attaches media. The Assistant asks questions until it understands the intent, then writes and validates the spec itself, fixing whatever it can without the user. When the project is ready, the user picks the outputs and the brand and presses Start. From then on everything is automatic: the run produces the outputs, a small status window shows where it is, and the finished videos appear in the conversation, ready to play or reveal in Finder.

The user should do as little as possible. The system asks only what it can't work out itself, and handles the rest.

Original notes:

* Consider the current mode as "Expert Mode"
* Expert Mode can be retained as is for now.
* Add auto mode with the following goal.

User should be able to work on the prompt iteratively with the assistant. Please note that this is the prompt and not the script. Once the agent has enough to go ahead, the process is completely automatic.

Notes on this feature

* In auto-mode, the central view is the instruction Window at the bottom with the response window at the top.

![The current Assistant panel: responses on top, instructions below](images/image-20261204-151221.png)

* The instruction window should be upgraded to offer clean markdown editing complete with / support.
* There should be a side window on the left or right where media can be added.
    * The user should be able to add a brief description to each media if needed.
* When an instruction is submitted ask questions in interactive manner to clarify user's intent.
* Run validation.
* Ask questions that require input from the user.
* Otherwise the assistant makes changes to fix validation issues.
* When ready to run, the assistant offers a simple UI to start work. The UI should offer Output Options (which outputs are needed) and Brand selection.
* From that point everything is completely automatic.
* A small status window can be inserted when the run starts to keep the user updated of where things are.
* Once done the user can see the input right in the message response window. They can open in finder and view it.

Decisions (2026-12-04):

| Topic | Decision |
|---|---|
| Prompt and spec | The prompt is a new project field. The Assistant writes and updates the spec from the prompt, the answers and the media notes. Runs still use the spec. Expert Mode shows the generated spec. |
| Switching | Per project, from a toolbar toggle, stored in the `.cutproj`. New projects start in Auto mode. Switching never loses data. |
| Platforms | Core, macOS and Windows. macOS is built and tested first; the Windows code is written in this item and tested later. |
| Fixes | The Assistant applies its own fixes without per-hunk review. Each round is summarised in the conversation with an Undo for that round. |
| What the user is asked | Only two kinds of question: questions that clarify the intent (as many as needed), and **Critical** issues the system can't fix itself and can't proceed without (for example ElevenLabs not set up, recording permissions not granted). Critical issues are marked as blockers. Everything else is decided and fixed automatically. |

## Requirements

### Mode and project data

- [x] Add `mode: "auto" | "expert"` to the `.cutproj` (`crates/video-studio-core/src/project.rs`). A file without the field loads as `expert`, so existing projects open as they do today. File › New creates projects with `mode: "auto"`.
- [x] Add `prompt: String` (Markdown, default empty) to the project. It is written only by the user, never by the Assistant.
- [x] Add `auto: AutoState` to the project, omitted when default:
  - `answers`: a list of `{question, answer, asked}` (ISO time), every question the Assistant asked in Auto mode and the answer given.
  - `spec_source`: a hash of the prompt, the answers and the media notes at the time the spec was last written from them. When the current hash differs, the spec is stale and is updated before the next Start.
  - `media_only`: `true` when the user has said to use only the provided media (no app or screen recording), default `false`. Set by the Assistant from the prompt or an answer (see Clarifying the intent); the user can clear it with a later instruction.
  - `fix_rounds`: a list of `{round, at, summary, spec_before}` for the automatic fix rounds (see Validation), so each round can be undone.
  - `session`: the Assistant session ID used for the Auto conversation (an entry in `assistant_sessions`).
- [x] Update `schema/cutproj.schema.json` and the generated Windows types (`apps/windows/ui/src/generated/project.ts`). A project saved by either platform keeps all three new fields.
- [x] A toolbar toggle **Auto / Expert** (macOS: segmented control; Windows: the same in the web toolbar) switches the window. The choice is saved in `mode`. Switching keeps the prompt, the conversation, the spec, the media and the runs. Menu: View › Auto Mode (⌥⌘1) and View › Expert Mode (⌥⌘2) on macOS; Ctrl+Alt+1 and Ctrl+Alt+2 on Windows.

### Auto mode window layout

- [ ] In Auto mode the window shows two areas, and hides the spec editor, the Outline/Runs sidebar and the inspector:
  - **Conversation** (centre): the response window on top, the instruction editor docked at the bottom, as in the attached screenshot but filling the window.
  - **Media panel**: a side panel on the left, 240–380 pt wide, collapsible with ⌥⌘M (Ctrl+Alt+M on Windows). Its width and collapsed state are remembered per window.
- [x] The toolbar in Auto mode shows only: the Auto/Expert toggle, the run status chip (as today) and, while a run is active, Stop. Brand, run config, Validate and Run are hidden; Auto mode reaches them through the Start card.
- [x] Empty state (new project, no prompt): the response window shows a short explanation ("Describe the video you want. Attach footage, screenshots or audio on the left. I'll ask what I need to know.") and three example prompts the user can click to insert.

### Instruction editor

- [ ] The instruction box is a Markdown editor, reusing the spec editor: on macOS the TextKit 2 `MarkdownTextView`/`EditorController` with syntax highlighting; on Windows the CodeMirror 6 editor. It grows from 3 lines to at most 40% of the window height, then scrolls.
- [x] Typing `/` at the start of a line or after a space opens the slash command menu. It offers the existing formatting commands (headings, lists, table, code block, quote, link) plus:
  - `/media`: pick a media item from the Media panel and insert `![label](media:<id>)`.
  - `/length`, `/audience`, `/tone`, `/cta`: insert a one-line labelled field (for example `**Length:** `) for the user to fill in.
- [ ] Pasting an image stores it in the `.cutproj.assets/` sidecar and adds it to the Media panel, as the spec editor does (`ui/spec.md` §5). Dropping a file on the editor adds it to the Media panel and inserts a `media:` link.
- [ ] ⌘↩ (Ctrl+Enter) sends. ↩ inserts a new line. The Send button is disabled while the box is empty or the Assistant is replying.
- [ ] The first message sent becomes the project's `prompt`. Later messages are added to the conversation as refinements. Above the editor a **Prompt** button opens the full prompt for editing in the same editor; saving it replaces `prompt` and is announced in the conversation as "Prompt updated".

### Media panel

- [x] Lists the project's media (`project.media`) with a thumbnail, file name, kind, duration and status badge (ok, missing, changed), as the Expert sidebar does.
- [ ] Add media by drag and drop onto the panel or the conversation, or with a **+** button (file picker, multiple selection, folders added recursively). Nothing is copied, as in `ui/spec.md` §6.
- [x] Each item has an optional **Description** text field (one to five lines, stored in the existing `MediaItem.notes`). Edits save one second after typing stops. The descriptions are given to the Assistant with the media list.
- [ ] Each item has a context menu: Reveal in Finder (Show in Explorer), Quick Look (Windows: open in the default app), Copy media link, Remove from project. Remove asks for confirmation when the prompt or spec mentions the item's ID.
- [ ] Missing items show a **Relink…** button that opens the existing relink sheet.

### Clarifying the intent

- [x] When the user sends an instruction, the Assistant (the spec assistant model, `ModelUse::Assistant`) reads the prompt, the conversation, the answers, the media list with descriptions and probe data, the brand presets available and the output config presets. It replies in the response window.
- [x] When it needs information it asks with AskUserQuestion cards, as today, each with suggested options and a free-text "Other". There is no limit on the number of questions or rounds; the Assistant asks as many as it needs to understand the intent. It asks only about the intent, meaning what changes the result and can't be inferred: for example audience, target length, call to action, which footage to use, voice-over or none, music mood. Every answer is stored in `auto.answers`.
- [x] Beyond clarifying the intent, the Assistant never asks the user to make a decision. Production choices (structure, pacing, captions style, transitions, music level, voice, which outputs fit) are decided by the Assistant from the intent, the brand and the defaults, and stated in the Understanding summary so the user can override them with an instruction if they want to.
- [x] The Assistant keeps a short **Understanding** summary at the top of each reply while clarifying (intent, audience, length, outputs it expects, media it will use) so the user can correct it in the next instruction.
- [x] When the Assistant has enough to write the spec it says so and moves to preparing the run without waiting for another instruction.
- [x] It sets the project's `intent` fields (kind, audience, tone, target length, CTA, locales) from the prompt and answers. The user never fills in the Intent inspector in Auto mode.
- [x] When the prompt or an answer says to use only the provided media (for example "just use my clips", "no screen recording", or the answer "Only my media" to a "Should I record the app?" question), the Assistant sets `auto.media_only = true`. While it is set, the Assistant writes no app recording (`AppCapture`, capture steps or recorded shots) into the spec, and the project's `capture.enabled` is left off. If the intent can't be met with the media provided, the Assistant asks an intent question about it (for example "Add more media, or allow recording the app?") instead of adding recording on its own.

### Writing the spec

- [x] The Assistant writes the spec into `spec`. If `spec` is empty it writes a full spec using the intent's template. If it isn't empty (an earlier Auto pass or Expert Mode edits) it **updates** the existing spec to match the prompt and answers, keeping parts that still apply, so manual Expert edits are not thrown away.
- [x] The spec is written through the session's Write/Edit tools on the materialized `spec.md`, applied directly without per-hunk review, and saved with the project. `auto.spec_source` is updated afterwards.
- [x] A collapsed "Spec updated" row in the conversation lists the sections changed. Clicking **Show spec** switches to Expert Mode with the spec in the editor.

### Validation and automatic fixes

- [x] After writing the spec the app runs the existing static validation (`crates/video-studio-core/src/validation.rs`) against the selected outputs (see Start card; before the user chooses, the project's first run config is used).
- [ ] Each finding is classed by the core (not by the model) into one of two classes:
  - **Critical**: a problem in the environment or setup that the system cannot fix itself and cannot proceed without. The list is fixed in the core:
    - Claude Code (or the selected provider) missing or not signed in.
    - `cutline` missing, or `cutline doctor` failing on a required tool.
    - ElevenLabs API key missing or rejected, when the spec needs generated voice, music or effects.
    - ElevenLabs credits remaining, or the run's credit cap, below the estimate for the spec.
    - A recording permission not granted, when the spec needs app recording. On macOS all three are required and each missing one is its own Critical card: **Screen Recording** (screenshots and recordings), **Accessibility** (clicking, typing, menus and window sizing) and **Automation › System Events** (finding, selecting and raising the target app's windows). On Windows: graphics capture unsupported, or the target app running elevated. The check uses the capture backend's `Permissions` (`crates/video-studio-core/src/capture/`), extended with the Automation check on macOS.
    - Recording permissions are **waived** when `auto.media_only` is true, or when the spec has no app recording: they are not checked, not shown as Critical cards, and never block the Start card. A recording-permission card that is open when `media_only` becomes true is removed (not shown as Resolved).
    - A referenced media file missing or unreadable that the prompt requires and the Assistant can't do without.
    - The output folder not writable, or free disk space below the estimate.
  - **Fixable**: everything else (spec gaps, voice-over too long for the target length, placeholder text, missing sections, platform limits, aspect warnings, unused or optional media missing). The Assistant edits the spec, intent or output choice itself and never asks about these.
- [x] Each Critical issue is shown as a **Critical** card in the conversation: red, with a blocker icon and the label "Critical · Blocks the run", a plain-words explanation of what is wrong and why the video can't be made without it, and the one action that fixes it (for example **Open Settings › ElevenLabs**, **Open System Settings › Screen Recording**, **Open System Settings › Accessibility** (which also shows the system's Accessibility prompt the first time), **Open System Settings › Automation**, **Relink…**, **Choose Output Folder…**, **Raise Credit Cap…**). Critical cards are asked together with any open intent questions, so the user sees everything they need to do at once.
- [x] Critical issues are re-checked automatically when the app becomes active again, when Settings close, and after the card's action finishes. A resolved card turns green ("Resolved") and the flow continues by itself; the user does not need to send anything.
- [x] Fix rounds for Fixable findings repeat until there are none left, at most 3 rounds. Each round saves `spec_before` in `auto.fix_rounds` and adds a row "Fixed N issues" with the list and an **Undo** button that restores that round's `spec_before` and reruns validation.
- [x] If a Fixable blocker still remains after 3 rounds, the Assistant applies a conservative fallback without asking (for example drops the section or media that causes it, or falls back to the nearest supported output) and lists the fallback as a note on the Start card. Only if no fallback exists is it raised as a Critical card, with the explanation of why it couldn't be fixed.
- [x] The Start card is not offered while any Critical issue is open.
- [x] Warnings the Assistant chose to leave (for example "source is 16:9, Shorts will be reframed") are listed in the Start card as notes, not as questions.

### Start card

- [x] When validation has no blockers, the Assistant shows a **Start card** in the response window with:
  - **Outputs**: checkboxes for the project's output configs and the output presets (`ui/spec.md` §9.1). The Assistant pre-selects the outputs that fit the intent and answers. At least one must be checked.
  - **Brand**: a pop-up with None and the library's brand presets, pre-selected to the project's brand or the library default.
  - A one-line summary: estimated duration, estimated Claude cost range and ElevenLabs credits (labelled approximate), output folder (from the run config, with **Change…**).
  - The notes for warnings left in place.
  - **Start** (default button) and **Not yet** (closes the card; the user can keep refining).
- [x] Changing outputs or brand reruns static validation for the new choice before Start is enabled again (a spinner on the card while it runs). New blockers go back to the fix loop.
- [x] Start writes the choices into an Auto run config (`id: "rc_auto"`, name "Auto"), created on first use and updated afterwards, with the selected outputs, the project's production model (default from Settings), final quality, the default credit cap and dry run off. It sets the project's brand. Then it starts a production run through the existing run orchestrator, without the run confirmation sheet.
- [x] If the prompt, answers or media notes changed since the spec was written (`spec_source` differs), Start first updates the spec and validates again, then starts.

### Run status and results

- [x] When the run starts, a **status window** is inserted in the conversation at that point and stays pinned above the instruction editor while the run is active. It shows the stage list (Prepare, Audio, Authoring, Validate, Review, Render <output>…, QA, Done) with the current stage highlighted, the current stage's progress bar when cutline reports it, elapsed time, and live cost. A **Details** disclosure shows the live transcript as the Run inspector does. A **Stop** button stops the run as ⌘. does.
- [x] In Auto mode the production run's system prompt tells Claude to decide everything itself and to use AskUserQuestion only for a Critical issue (as listed under Validation) that appears during the run. Such a question appears as a Critical card in the conversation and the run waits, as it does today. Any other question the run asks is answered automatically with "Decide yourself and note your assumption in summary.md", and the auto-answer is logged.
- [x] During the run the instruction editor stays usable but sends are queued: the Send button reads "Send after run" and the message is sent when the run ends.
- [x] When the run finishes, the status window collapses to one line with the final status, and a **result message** follows with one card per output: a player (AVFoundation on macOS, the `<video>` element on Windows), duration, size, QA verdict, **Show in Finder** (Show in Explorer), **Open**, and **Copy path**. Claude's `summary.md` is shown below the cards, collapsed to its first paragraph.
- [x] A failed or cancelled run shows the reason in plain words and two actions: **Try again** (same choices) and **Ask the Assistant** (pre-fills the instruction editor with "The run failed: <reason>. Fix it and try again."). Partial outputs are not offered for playback.
- [x] After a successful run, an instruction such as "make the hook faster" starts a revision: the Assistant updates the spec, validates, and shows the Start card again with the previous choices; Start uses the existing Revise flow (`--resume` of the run's session) and writes a new run folder.
- [x] Reopening the project shows the conversation, status lines and result cards of earlier runs (rebuilt from the session transcript and `project.runs`), and the result cards play the saved files without a new run.

### Core and CLI

- [x] The Auto flow (clarify, write spec, validate, fix rounds, Start) lives in `crates/video-studio-core` (new module `auto/`) and is exposed through `video-studio-ffi` and the Windows bridge, so both shells use the same logic and only draw the UI.
- [x] The Assistant's system context in Auto mode adds: the Auto workflow rules above, the prompt, `auto.answers`, the media list with descriptions, the brand presets and the output presets. The session's tools stay as in `ui/spec.md` §4.3 (Read, Edit/Write limited to `spec.md`, Glob, Grep, AskUserQuestion, web when enabled); no Bash.
- [x] The run orchestrator, permission broker, ElevenLabs helper, logs and run folders are used unchanged.
- [x] `video-studio list` shows the project's mode and, in Auto mode, whether the spec is stale.

### Edge cases

- [ ] Claude Code (or the selected provider) missing: the existing setup overlay appears; in Auto mode, after "Edit the Spec Anyway", the prompt and media can still be edited, and Send is disabled with the reason shown.
- [ ] Switching to Expert Mode while the Assistant is replying or a run is active is allowed; the reply or run continues and is visible in the Expert inspector. Switching back shows it in the conversation.
- [ ] Editing the spec in Expert Mode and switching back marks the spec as user-edited; the next Auto update keeps those edits unless the prompt or answers contradict them, in which case the Assistant says which edits it changed.
- [x] Sending an empty prompt, or only media with no text: the Assistant asks what the video should be, using the media descriptions as context.
- [x] A media item removed or gone missing after the spec was written: the next validation reports it, and the Assistant drops it from the spec without asking if the prompt doesn't require it; otherwise it is a Critical card with **Relink…**.
- [x] A Critical issue resolved outside the app (for example the user grants Screen Recording in System Settings) is picked up by the re-check on app activation without any action in the conversation.
- [ ] macOS asks the user to relaunch the app after Screen Recording is granted: if the permission still reads as denied after granting, the card says "Quit and reopen Video Studio to finish" with a **Quit and Reopen** button; the conversation and card state are restored after relaunch.
- [x] While recording-permission cards are open, the user can answer with an instruction such as "just use my media": the Assistant sets `auto.media_only`, removes recording from the spec, the permission cards disappear and the flow continues.
- [x] Two windows on the same project: only one may run the Auto flow at a time; the other shows "This project is busy in another window".

## Acceptance criteria

- [x] An existing `.cutproj` without the new fields opens in Expert Mode, looks and behaves as before, and saves without adding `mode`, `prompt` or `auto` until the user switches to Auto.
- [x] A new project opens in Auto mode with the conversation in the centre, the instruction editor at the bottom and the Media panel on the left; the spec editor, sidebar and inspector are hidden.
- [x] In the instruction editor, `/` opens the slash menu with the formatting commands and `/media`, `/length`, `/audience`, `/tone`, `/cta`; a pasted screenshot is saved to the sidecar and appears in the Media panel.
- [ ] Adding a video by drag and drop shows it in the Media panel with thumbnail and duration; typing a description saves it to `MediaItem.notes` and it reaches the Assistant's context (checked in the fake-Claude transcript).
- [x] With the fake Claude replaying a recorded Auto session: sending a one-line prompt produces question cards; answering them stores `auto.answers`; the Assistant writes a non-empty spec and sets `intent.kind`.
- [x] A recorded Auto session that needs more than four clarifying questions asks them all (over one or more rounds) without being cut off.
- [x] With a spec that has a fixable warning (voice-over too long for the length) and a required media file missing: the Assistant fixes the warning without asking, adds a "Fixed 1 issue" row with Undo, and shows exactly one Critical card (the missing file, with **Relink…**). No other question is asked. Undo restores the previous spec.
- [x] With no ElevenLabs key and a spec that needs a voice-over, a Critical card "Critical · Blocks the run" with **Open Settings › ElevenLabs** appears and no Start card is offered. After a key is entered and Settings close, the card turns Resolved and the Start card appears without the user sending anything.
- [ ] On macOS with a spec that needs app recording and Screen Recording, Accessibility and Automation › System Events all denied, three Critical cards appear, each with its own **Open System Settings › …** button, and no Start card is offered. Granting each permission and returning to the app resolves its card; the Start card appears when all three are resolved.
- [x] On macOS with all three recording permissions denied and the prompt "Use only the clips I added": `auto.media_only` is true, the spec has no app recording, no recording-permission card appears, and the Start card is offered.
- [x] With recording-permission cards open, sending "just use my media" removes recording from the spec and the cards, and the Start card is offered without any other question.
- [x] When a fake Claude never fixes a Fixable blocker, the loop stops after 3 rounds, a fallback is applied and listed as a note on the Start card, and no question is asked.
- [x] During a fake-Claude production run in Auto mode, a non-critical AskUserQuestion is auto-answered and logged without a card; a Critical one shows a Critical card and the run waits.
- [x] The Start card pre-selects outputs, lists the brand presets, and Start creates or updates the `rc_auto` run config and starts a production run without the confirmation sheet.
- [x] During a fake-Claude run, the status window shows the stages advancing and Stop cancels the run; the result reads Cancelled and no output is offered for playback.
- [ ] After a successful fake-Claude run with a real `cutline selftest --quick` asset set, the conversation shows one result card per output; the player plays the file, Show in Finder selects it, and reopening the project shows the same cards without a new run.
- [x] Sending "make it shorter" after a successful run updates the spec, shows the Start card with the previous choices, and Start writes a new run folder linked to the previous run.
- [ ] Switching Auto → Expert → Auto keeps the prompt, the conversation, the spec, the media descriptions and the runs; an edit made to the spec in Expert Mode survives the next Auto update when it doesn't conflict with the prompt.
- [x] Core unit tests cover: the new project fields' round trip and defaults, `spec_source` staleness, finding classification (each Critical case in the list, and Fixable for the rest), recording permissions waived when `media_only` is true or the spec has no app recording, `media_only` round trip, the 3-round limit and fallback, fix-round undo, and `rc_auto` creation and update.
- [x] The macOS in-app self test gains an Auto mode pass (new project, prompt, questions, spec, Start, status, result) against the fake Claude, and it passes.
- [ ] The Windows shell implements the same views and bridge messages, builds in CI, and the Windows type generation is current. Running the Windows UI tests for Auto mode is deferred and not required to close this item.

## Design notes

- Changes to `ui/spec.md`: §1 Goals (a conversation-first mode), §5 (the instruction editor reuses the spec editor), §11 (validation findings classed and fixed by the Assistant in Auto mode), §12.1 (Auto mode starts a run without the confirmation sheet), §16 (`mode`, `prompt`, `auto` in the `.cutproj`) and §17 (a second window layout). `ui/spec.md` should be updated when this item is implemented; it is not edited here.
- Reuse rather than rebuild: the Assistant panel (`apps/macos/Sources/VideoStudio/Views/ClaudePanel.swift`, `Model/AssistantModel.swift`) already has the response view, question cards, "Gather missing info", folders and web toggles; Auto mode's conversation is that panel made the centre view with the instruction editor swapped for the Markdown editor. The run views (`Views/RunViews.swift`, `Model/RunController.swift`) provide the stage list, progress and output cards for the status window and result message.
- The Media panel reuses the media list and badges from `Views/SidebarViews.swift`; the description field writes the existing `MediaItem.notes` (`crates/video-studio-core/src/media.rs`), so no media schema change is needed.
- "Gather missing info" in Expert Mode and the clarify step in Auto mode should share one prompt and one question-handling path in the core.
- The Auto run config is an ordinary run config so Expert Mode can see, edit and rerun it.
- Windows: per the decision, the Windows code is written in this item (bridge messages, views in `apps/windows/ui/`) but tested later; any Windows-only gap found then becomes a bug item.

## Implementation log

### 2026-12-04

- Implemented: Expanded the original notes into requirements, acceptance criteria and design notes, using the decisions on prompt vs spec, mode switching, platforms and automatic fixes.
- Not done: All requirements. Implementation needs approval.
- Files: This feature README.md.
- Refined: no limit on clarifying questions; beyond intent questions everything is automatic, and only Critical setup issues (ElevenLabs, recording permissions, missing required media and similar) are raised to the user, as blockers.
- Refined: on macOS app recording needs Screen Recording, Accessibility and Automation › System Events (window selection), each its own Critical card; all recording permissions are waived when the user says to use only the provided media (`auto.media_only`) or the spec has no app recording.
- Implemented: All requirements, in the core (`auto` module), on macOS and on Windows. The checked boxes are covered by core tests or by the Auto mode pass of the macOS self test (28 checks, with the fake Claude and the real cutline).
- Not done (code written unless noted; not exercised): keyboard sending, growth of the instruction box, drag and drop, the Prompt sheet, media context menus and Relink, the setup overlay in Auto mode, switching mode during a run, Quit and Reopen, playing a result. Media panel width and state are remembered for the app, not per window. Keeping Expert edits is an instruction to the Assistant and needs a real model to check. Windows: never run; an elevated target app isn't detected before a run, a rejected ElevenLabs key isn't reported, and queued messages are lost when the window closes.
- Choices made: what the Assistant decides besides the spec (intent, outputs, `media_only`) travels in a comment at the end of `spec.md` that is taken off before saving, because its tools stay limited to that file. `media_only` overrides App recording without changing that setting. `auto` also keeps `spec_written`, to notice Expert edits. The requested ⌥⌘1 and ⌥⌘2 were the Assistant and Project tabs: the inspector tabs are now ⌃⌥⌘1 to ⌃⌥⌘5 (Windows: Assistant and Project are Ctrl+Alt+6 and 7).
- `ui/spec.md` still needs the changes listed in Design notes; it is only edited when asked.
- Files: `crates/video-studio-core/src/auto/`, `crates/video-studio-ffi/src/lib.rs`, `apps/macos/Sources/VideoStudio/Model/AutoModel.swift`, `Views/AutoView.swift`, `apps/windows/ui/src/project/auto.ts`, `auto-view.ts`.
