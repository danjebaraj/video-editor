---
id: BUG-candid-wren-J4VX
type: bug
title: Add option to add read access to folders
status: fixed
fix: fixed
verified: no
approved: yes
approved-on: 2026-12-05
priority: medium
created: 2026-12-05
updated: 2026-12-05
attachments: []
---

# Add option to add read access to folders

## Summary

* In auto mode offer an option to add folders, files for access during the session.
* This can be a tab at the media level.
* Currently, the app refers to a folder button below the message window. This does not exist.


Message seen:
**Understanding:** You want a 2–3 minute marketing tutorial for the Just Notes Mac app, covering only the newer recurring-task model. I'd record the app on screen with voice-over. The outputs would be YouTube 1080p, LinkedIn and YouTube Shorts.

I can't read `/Users/danjebaraj/git/just-note` from this session, because it's outside my working folder. Please add it with the **Folders** button under the message box, then send your message again. I'll then write the spec from the readme, so the recorded steps match how the app really works.

### Cause

- The project already stores the folders the Assistant may read (`assistant_folders` in the `.cutproj`). Every Assistant turn, Auto mode included, passes them as `reference_paths` (`apps/macos/Sources/VideoStudio/Model/AssistantModel.swift`, `apps/windows/ui/src/project/assistant.ts`). The core adds them to the session's read policy (`crates/video-studio-core/src/assistant.rs`).
- The only UI for that list is the **Folders** menu under the Expert Assistant panel's message box (`apps/macos/Sources/VideoStudio/Views/ClaudePanel.swift` `foldersMenu`; Windows `apps/windows/ui/src/project/inspector/claude.ts`). Auto mode's layout (`Views/AutoView.swift`, `apps/windows/ui/src/project/auto-view.ts`) has no such control.
- The Assistant's system prompt always says "add it with the Folders button under the message box" (`crates/video-studio-core/src/run/prompt.rs`, `assistant_system_prompt`), whatever the mode.
- Only folders can be shared. A single file (for example one README) can't be added without sharing its whole folder.

## Steps to reproduce

1. On macOS, create a new project. It opens in Auto mode.
2. Send an instruction that names a folder outside the project and its media folders, for example "Make a tutorial for my app; the docs are in ~/git/just-note".
3. Read the Assistant's reply.
4. Look under the message box and in the Media panel for a way to share that folder.

## Expected result

The Assistant tells the user how to share the folder using a control that exists in Auto mode, and offers to share it in one click. Once it's shared, the Assistant reads it on the next turn without the user leaving Auto mode.

## Actual result

The Assistant asks the user to use a **Folders** button under the message box. Auto mode has no such button and no other way to share a folder or file. The user has to switch to Expert Mode to find the menu, or can't continue.

## Fix

### Reference tab in the Media panel

- [x] The Auto mode Media panel gets two tabs at the top, **Media** and **Reference**, as a segmented control replacing the "Media" title. The selected tab is remembered per window, not saved in the project. Media is the default.
- [x] The Reference tab lists every entry in `assistant_folders`. Each row shows a folder or file icon, the name, the path abbreviated with `~`, and a missing badge when the path no longer exists.
- [x] Each row has a context menu: **Show in Finder** (Windows: **Show in Explorer**) and **Remove**. Remove takes effect on the next message, with no confirmation.
- [x] A **+** button in the tab header opens a picker that accepts folders and files, with multiple selection. Prompt: "Share with Assistant". Message: "The Assistant can read (never change) what you choose while it helps write the spec. Nothing is copied."
- [x] Dragging folders or files onto the Reference tab adds them. Dropping onto the Media tab or the conversation still adds media, as today.
- [x] Paths are stored standardized and absolute. Duplicates are ignored. An entry that is inside an already-shared folder is not added again.
- [x] When the list is empty, the tab shows an empty state: "Nothing shared yet. Add briefs, docs or source folders the Assistant should read. Media folders are already readable."
- [x] A tab badge on **Reference** shows the count when it isn't zero.
- [x] Windows: the same tabs, list, menu, picker (`openFiles`/`openFolders` with multiple selection) and drop target in `apps/windows/ui/src/project/auto-view.ts`, writing `assistant_folders` through `doc.update`. The code is written now; per FEAT-sweet-meadow-T9FK it is built in CI and tested later.

### Files as well as folders

- [x] `assistant_folders` may hold file paths as well as folder paths. The field name and format stay the same, so older projects load unchanged.
- [x] In `crates/video-studio-core/src/assistant.rs`, an entry that is a file allows reading exactly that file. An entry that is a folder allows reading the folder and everything under it, as today. Entries that don't exist are skipped, as today.
- [x] The system prompt lists shared files separately from shared folders ("The user shared these files as reference material: …").
- [x] The Expert **Folders** menu (`ClaudePanel.swift`, `inspector/claude.ts`) also accepts files. Its label becomes **Reference** with the same count, and it uses the same picker as the Reference tab.

### The Assistant's instructions

- [x] `assistant_system_prompt` takes the mode. The sentence about outside folders says, in Auto mode: "tell them to add it under Reference in the Media panel (⌥⌘R), or say the path and the app will offer to share it". In Expert Mode: "tell them to add it with the Reference button under the message box". The words "Folders button" no longer appear.
- [x] New shortcut **⌥⌘R** (Windows: Ctrl+Alt+R) shows the Media panel with the Reference tab selected, in Auto mode.

### One-click sharing from the conversation

- [x] When the permission broker denies the Assistant a Read, Glob or Grep on an absolute path outside the session, the conversation shows a row under the reply: "The Assistant wants to read `<path>`" with **Share Folder** (shares the nearest existing folder of the path), **Share File** (only when the path is an existing file) and **Not Now**.
- [x] **Share Folder** or **Share File** adds the entry to `assistant_folders` and resends the user's last message automatically, so the Assistant continues with access. **Not Now** dismisses the row; the Assistant's reply stands.
- [x] One row per distinct path per turn. Paths under system folders (`/System`, `/Library`, `/private`, `C:\Windows`, `C:\Program Files`) and the user's whole home folder are never offered for sharing; the row is not shown for them.
- [x] The same row appears in the Expert Assistant panel.

### Tests

- [x] Core unit test: a session with a shared file allows reading that file and denies a sibling file in the same folder. A shared folder allows a file two levels down. A missing entry is skipped.
- [x] Core unit test: `assistant_system_prompt` in Auto mode mentions "Reference in the Media panel" and not "Folders button". In Expert Mode it mentions "Reference button".
- [x] e2e test (`crates/video-studio-cli/tests/e2e_tools.rs`, fake Claude): a Read outside the session is denied and reported as a share request with the path. After the path is added to `reference_paths`, the same Read is allowed.
- [x] macOS self test (`App/SelfTest.swift`): in Auto mode, add a folder and a file through the Reference tab, send a message, and check that the trace allows reading both and that the project file contains them in `assistant_folders`.

## Verification

- [ ] Repeat the steps to reproduce. The reply points to Reference in the Media panel, and a share row for `~/git/just-note` appears. **Share Folder** adds it to the Reference tab, the message is resent, and the Assistant reads the folder's README without the user leaving Auto mode.
- [ ] Share a single README file through the Reference tab. The Assistant can read it, but a request for another file in the same folder is denied and offered as a share row.
- [ ] Reopen the project. The Reference tab still lists the shared entries. An entry whose folder was deleted shows the missing badge and is skipped without an error.
- [ ] An existing project with `assistant_folders` set before this change opens with those folders on the Reference tab and in the Expert **Reference** menu.

## Design notes

- No project schema change: `assistant_folders` keeps its name and type and now also holds file paths. `ui/spec.md` §4.3 (the assistant's reach), §5 (the Folders control under the message box) and the Auto mode layout from FEAT-sweet-meadow-T9FK should mention the Reference tab, file entries and the share row when this is fixed; they are not edited here.
- The share row relies on the broker's existing deny decision for paths outside the session (`crates/video-studio-core/src/claude/broker.rs`). The row is what the app shows for that decision, not a new permission prompt. Nothing becomes readable without the user's click.
- Related: FEAT-sweet-meadow-T9FK (Auto mode layout and Media panel).

## Implementation log

### 2026-12-05
- Implemented: every box under Fix (Reference tab, files as well as folders, the Assistant's instructions, one-click sharing) and every box under Tests.
- Not done: the Verification section. Its steps use the real Assistant and were not run. The Windows code type-checks (`tsc --noEmit`); per FEAT-sweet-meadow-T9FK it is built in CI and tested later.
- Notes:
  - The core sends a new `share_request` event (`path`, `folder`, `file`) when a Read, Glob or Grep is denied outside the session. It is sent for both the hook path (a failed tool call) and the stdio path, once per path per turn.
  - Paths never offered for sharing: the system folders in the plan plus `/usr`, `/bin`, `/sbin`, `/etc`, `/dev`, `/cores` and `C:\ProgramData`; the whole home folder and anything above it; and the home folder's `Library`, `AppData` and hidden entries (`.ssh` and the like). Temporary folders are allowed even though on macOS they resolve under `/private`.
  - When the nearest folder is the home folder, only **Share File** is offered (and no row appears for a home-folder path that isn't a file).
  - macOS ⌥⌘R is also Dry Run in Expert Mode. The new View › Show Reference item comes first and is disabled in Expert Mode, so the key falls through to Dry Run there.
  - The Windows picker first asks Folders… or Files…, because one Windows dialog can't select both kinds.
  - New core operations `assistant.merge_references` and `assistant.reference_entries`, used by Windows.
- Files: crates/video-studio-core/src/assistant.rs, crates/video-studio-core/src/run/prompt.rs, crates/video-studio-core/src/claude/broker.rs, crates/video-studio-ffi/src/lib.rs, crates/video-studio-cli/tests/e2e_tools.rs, apps/macos/Sources/VideoStudio/{Views/AutoView.swift, Views/ClaudePanel.swift, Model/AssistantModel.swift, Model/AutoModel.swift, Model/ProjectDocument.swift, App/MainMenu.swift, App/ProjectWindowController.swift, App/SelfTest.swift, Core/Models.swift}, apps/windows/ui/src/project/{auto-view.ts, assistant.ts, auto.ts, inspector/claude.ts, window.ts}, apps/windows/ui/src/styles/app.css, apps/windows/src/menu.rs
- Commit/PR: branch bug/candid-wren-J4VX-reference-tab
