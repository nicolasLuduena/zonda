# Zonda Desktop Shell (U1) — English (en)

app-brand-name = Zonda
app-window-title = Zonda Studio

# Top chrome & daemon status chip
status-connected = Connected
status-connecting = Connecting…
status-disconnected = Disconnected
status-refresh-rate = 120Hz
shell-revision-badge = Rev { $rev }
shell-daemon-pid = PID { $pid }
shell-daemon-local = Local
locale-selector-label = Locale

# Projects Switcher
switcher-no-project = Select Project
switcher-projects-heading = PROJECTS
switcher-projects-count = { $count ->
    [one] 1 project
   *[other] { $count } projects
}
switcher-new-project = + New Project
switcher-new-project-placeholder = Project name…
switcher-default-project-name = Untitled Project
switcher-open-folder = Open Folder
switcher-open-folder-placeholder = Local project folder path…
switcher-recent-heading = RECENT PROJECTS
switcher-recent-empty = No recent projects yet.
switcher-active-badge = Active
switcher-open-failed = Could not open project: { $reason }
switcher-create-failed = Could not create project: { $reason }

# Workspace stage (U1 shell readiness)
stage-empty-title = Tactile Precision Studio
stage-empty-subtitle = Create a new Project in your workspace or open any local folder to begin editing with zondad.
stage-project-path-label = WORKSPACE PATH
stage-mirror-heading = READ-ONLY MIRROR
stage-deliverables-count = { $count ->
    [one] 1 deliverable
   *[other] { $count } deliverables
}
stage-compositions-count = { $count ->
    [one] 1 composition
   *[other] { $count } compositions
}
stage-ws-live = WS Live
stage-ws-syncing = Syncing…

# Workspace layout modes & splitters (U2a)
layout-mode-switcher-label = Workspace Layout Mode
layout-mode-chat-first = Chat-First
layout-mode-chat-first-tooltip = Switch to Chat-First layout (Chat center, Canvas & compact Timeline right)
layout-mode-editor-first = Editor-First
layout-mode-editor-first-tooltip = Switch to Editor-First layout (Large Canvas & Timeline center, Chat & Inspector right)

splitter-left-center-label = Resize Resources and Center pane
splitter-left-center-tooltip = Drag to resize Left Resources and Center pane (double-click to reset)
splitter-center-right-label = Resize Center and Right pane
splitter-center-right-tooltip = Drag to resize Center and Right pane (double-click to reset)

# Resizable workspace pane slots (U2a containers for U3–U5)
pane-resources-title = RESOURCES
pane-resources-subtitle = Project deliverables, layers, media, presets, and skills
pane-chat-copy-title = Chat & Copy
pane-chat-copy-subtitle = ACP assistant turns, copy docs, and creative workflow
pane-chat-inspector-title = Chat & Inspector
pane-chat-inspector-subtitle = Compact assistant thread and property inspector
pane-canvas-compact-title = Canvas & Preview
pane-canvas-compact-subtitle = Live composition viewport with compact timeline & slide strip
pane-canvas-studio-title = Canvas & Multi-Track Timeline
pane-canvas-studio-subtitle = Primary 120Hz viewport and multi-track timeline stage
pane-canvas-mode-compact = Compact
pane-canvas-mode-expanded = Studio
pane-viewport-ready-title = 120Hz GPU Viewport Slot
pane-viewport-ready-subtitle = Non-destructive wgpu composition surface ready for active deliverables.
pane-timeline-compact-heading = COMPACT TIMELINE / SLIDE STRIP
pane-timeline-multitrack-heading = MULTI-TRACK TIMELINE
timeline-track-video = Video
timeline-track-audio = Audio
timeline-track-captions = Captions

# Left Sidebar resource slot headings (U3a–U3e)
resource-section-deliverables = Deliverables
resource-section-layers = Layers
resource-section-media = Smart Media
resource-section-brand-presets = Brand & Presets
resource-section-skills = Skills
resource-slot-ready-hint = Workspace slot ready for project resources.

# Chat & Inspector sub-tabs (U5a–U5e)
chat-tab-chat = Chat
chat-tab-copy = Copy Doc
chat-tab-transcript = Transcript
chat-tab-inspector = Inspector
chat-slot-ready-hint = Select a project or send an ACP prompt to drive non-destructive transactions.
chat-composer-placeholder = Ask Zonda to edit, arrange, or caption…

# Locale metadata
locale-display-name = English

# Command Palette (U2b)
palette-dialog-label = Command Palette
palette-search-placeholder = Type a command or search projects…
palette-no-results = No matching commands
palette-footer-hints = ↑↓ Navigate · ↵ Run · Esc Close
palette-hint-esc = ESC
palette-disabled-badge = Unavailable
palette-active-project-badge = Active
palette-results-count = { $count ->
    [one] 1 command
   *[other] { $count } commands
}

# Registered commands (first-use scope)
cmd-category-project = Project
cmd-category-edit = Edit
cmd-category-locale = Locale
cmd-project-create-title = New Project
cmd-project-switch-title = Switch Project
cmd-project-switch-item = Switch Project: { $title }
cmd-edit-undo-title = Undo
cmd-edit-redo-title = Redo
cmd-locale-switch-title = Switch Locale: { $name } ({ $tag })
cmd-arg-project-name = Project name
cmd-arg-project-path = Project path
palette-undo-failed = Could not undo: { $reason }
palette-redo-failed = Could not redo: { $reason }
palette-commands-failed = Could not load commands: { $reason }

# Static GPU Canvas Viewport & Multi-Page Slide Strip (U4a)
pane-canvas-static-title = Canvas & Slide Strip
pane-canvas-static-subtitle = Static 120Hz GPU viewport and multi-page slide strip
viewport-static-badge = Static · t = 0
viewport-gpu-aria-label = Live GPU composition canvas viewport
viewport-page-position = Page { $index } / { $total }
viewport-dimensions-badge = { $width } × { $height }
slide-strip-heading = SLIDE STRIP
slide-strip-page-count = { $count ->
    [one] 1 page
   *[other] { $count } pages
}
slide-strip-add-page = + Add Page
slide-strip-add-page-tooltip = Append a new page to this static composition
slide-strip-move-left = Move Left
slide-strip-move-left-tooltip = Move selected page earlier in the slide strip
slide-strip-move-right = Move Right
slide-strip-move-right-tooltip = Move selected page later in the slide strip
slide-strip-default-page-name = Slide { $index }
slide-strip-card-tooltip = Select page { $index }: { $name } ({ $width } × { $height })
slide-strip-tx-add-page = Add page
slide-strip-tx-reorder-page = Reorder page
tx-dispatch-failed = Could not apply edit: { $reason }

# 120Hz In-Process Video Playback, Transport & HUD Telemetry (U4c)
pane-canvas-video-title = Video Viewport & Transport
pane-canvas-video-subtitle = 120Hz in-process YUV420P playback and zero-rebuild telemetry
viewport-video-aria-label = Live 120Hz YUV420P video playback viewport
viewport-video-fps-badge = { $fps } fps · YUV420P
transport-play = Play
transport-pause = Pause
transport-play-tooltip = Start 120Hz video playback (Space)
transport-pause-tooltip = Pause video playback (Space)
transport-reset = Start
transport-reset-tooltip = Seek playhead back to 00:00:00.000
transport-status-playing = PLAYING
transport-status-paused = PAUSED
video-hud-frame-badge = YUV420P · Frame { $frame }
video-hud-telemetry-badge = 120Hz · { $fps } fps
video-transport-heading = TRANSPORT & PLAYHEAD
video-playhead-track-label = Timeline playhead progress

# Multi-Track Timeline UI, 120Hz Scrubbing & Edit Actions (U4d)
timeline-track-overlay = Overlay
timeline-action-split = Split
timeline-action-split-tooltip = Split selected clip at exact playhead tick
timeline-action-trim-in = Trim In
timeline-action-trim-in-tooltip = Trim selected clip start in exact timeline ticks
timeline-action-trim-out = Trim Out
timeline-action-trim-out-tooltip = Trim selected clip end in exact timeline ticks
timeline-action-move-left = Move ←
timeline-action-move-left-tooltip = Nudge selected clip earlier on the track
timeline-action-move-right = Move →
timeline-action-move-right-tooltip = Nudge selected clip later on the track
timeline-action-ripple-delete = Ripple Del
timeline-action-ripple-delete-tooltip = Remove selected clip and shift downstream clips left
timeline-tx-split = Split clip
timeline-tx-trim-in = Trim clip in
timeline-tx-trim-out = Trim clip out
timeline-tx-move = Move clip
timeline-tx-ripple-delete = Ripple delete clip
timeline-lane-empty = Empty lane
timeline-clip-tooltip = Select clip { $name } ({ $start } · { $duration })
timeline-scrub-tooltip = Drag to scrub playhead at 120Hz
deliverable-kind-timed = Timed
deliverable-kind-static = Static
deliverable-switch-tooltip = Switch active deliverable to { $name }

# Brand Kits & Platform Presets (U3d)
cmd-category-brand-kit = Brand Kit
cmd-category-platform-preset = Preset
cmd-brand-kit-apply-title = Apply Brand Kit
cmd-brand-kit-apply-item = Apply Brand Kit: { $name }
cmd-platform-preset-apply-title = Apply Platform Preset
cmd-platform-preset-apply-item = Apply Platform Preset: { $name }
cmd-arg-brand-kit-id = Brand Kit ID
cmd-arg-brand-kit-name = Brand Kit name
cmd-arg-preset-id = Platform Preset ID
cmd-arg-preset-name = Platform Preset name
cmd-arg-preset-dimensions = Canvas dimensions
cmd-arg-composition-id = Composition ID

brand-presets-brand-kits-heading = BRAND KITS
brand-presets-platform-presets-heading = PLATFORM PRESETS
brand-presets-active-badge = Active
brand-presets-reload = Reload
brand-presets-reload-tooltip = Reload discovered plugin packs from zondad
brand-presets-no-project = Open a project to apply Brand Kits and Platform Presets.
brand-presets-no-composition = Add a composition to apply Platform Presets.
brand-presets-empty-kits = No Brand Kits discovered.
brand-presets-empty-presets = No Platform Presets discovered.
brand-presets-dimensions-label = { $width } × { $height }
brand-kit-apply-tooltip = Apply Brand Kit { $name } via undoable transaction
platform-preset-apply-tooltip = Resize active composition to { $name } ({ $width } × { $height })
brand-kit-apply-failed = Could not apply Brand Kit: { $reason }
platform-preset-apply-failed = Could not apply Platform Preset: { $reason }
plugins-fetch-failed = Could not load plugins: { $reason }

# Time Travel Snapshot Drawer & Command Palette integration (U5d)
cmd-category-history = History
cmd-snapshot-open-title = Time Travel: Open Snapshots
cmd-snapshot-create-title = Time Travel: Create Snapshot
cmd-snapshot-restore-title = Time Travel: Restore Snapshot
cmd-snapshot-restore-item = Restore Snapshot: { $label }
cmd-arg-snapshot-label = Checkpoint label
cmd-arg-snapshot-id = Snapshot ID
time-travel-trigger-tooltip = Open Time Travel Snapshots ({ $shortcut })
time-travel-drawer-title = Time Travel Snapshots
time-travel-drawer-subtitle = Named checkpoints & auto AI-turn .zonda/history.db snapshots
time-travel-close-label = Close Time Travel Snapshots
time-travel-label-placeholder = Checkpoint name…
time-travel-create-btn = + Save Checkpoint
time-travel-default-label = Checkpoint Rev { $rev }
time-travel-filter-all = All ({ $count })
time-travel-filter-named = Named ({ $count })
time-travel-filter-auto = Auto AI ({ $count })
time-travel-kind-named = Named
time-travel-kind-auto = Auto AI
time-travel-restore-btn = Restore
time-travel-restore-tooltip = Restore zonda.json and attached Copy Docs to this snapshot
time-travel-empty = No snapshots yet. Save a named checkpoint or run an AI turn to populate .zonda/history.db.
time-travel-created-notice = Saved checkpoint: { $label }
time-travel-restored-notice = Restored snapshot: { $label }
time-travel-fetch-failed = Could not load snapshots: { $reason }
time-travel-create-failed = Could not create checkpoint: { $reason }
time-travel-restore-failed = Could not restore snapshot: { $reason }
time-travel-invalid-label = Invalid checkpoint name: { $reason }
time-travel-err-label-control = Checkpoint name cannot contain control characters.
time-travel-err-label-empty = Checkpoint name cannot be empty.
time-travel-err-label-too-long = Checkpoint name exceeds 256 bytes.
time-travel-err-no-active-project = No active project selected.
time-travel-err-id-bounds = Snapshot ID must be non-empty and within length bounds.
time-travel-err-id-traversal = Snapshot ID cannot contain path traversal segments.
time-travel-err-id-charset = Snapshot ID contains invalid characters.
time-travel-show-more = Show more ({ $count } remaining)
copy-doc-empty-hint = No Copy Docs attached to this project yet.

# Viewport Safe-Zone Overlay Guides (U4e)
cmd-category-view = View
cmd-view-toggle-safe-zones-title = Toggle Safe-Zone Guides
viewport-safe-zones-toggle = Safe Zones
viewport-safe-zones-toggle-tooltip = Toggle Platform Preset 90% action-safe and 80% title-safe viewport guides
viewport-safe-zones-toggle-aria = Toggle safe-zone overlay guides
viewport-safe-zones-indicator = { $preset } Safe Zones
viewport-safe-zones-action-label = Action 90%
viewport-safe-zones-title-label = Title 80%

# Studio Export drawer (U5e)
export-open-button = Export
export-open-tooltip = Open Studio Export drawer (Mod+E)
export-drawer-title = Studio Export
export-drawer-close = Close
export-deliverables-heading = DELIVERABLES
export-select-all = Select All
export-no-deliverables = Add a deliverable to this project before exporting.
export-no-project = Open or create a project to configure and run exports.
export-profile-heading = FORMAT PROFILE
export-profile-mp4-label = MP4 (H.264 / AAC)
export-profile-mp4-desc = Timed video · H.264 + AAC 48kHz
export-profile-png-label = PNG
export-profile-png-desc = Lossless RGBA raster
export-profile-jpg-label = JPG
export-profile-jpg-desc = Compressed high-quality photo
export-profile-webp-label = WebP
export-profile-webp-desc = Compact web raster
export-profile-pdf-label = PDF
export-profile-pdf-desc = Multi-page vector/print PDF
export-start-button = Start Export
export-start-selected-button = Export { $count } Deliverables
export-jobs-heading = EXPORT JOBS
export-jobs-empty = No export jobs run yet.
export-state-queued = Queued
export-state-running = Exporting
export-state-completed = Completed
export-state-failed = Failed
export-state-cancelled = Cancelled
export-job-progress-frames = { $current } / { $total } frames · { $percent }%
export-cancel-button = Cancel
export-reveal-button = Reveal Path
export-reveal-ready = Output ready at { $path }
export-reveal-failed = Could not reveal output: { $reason }
export-action-failed = Export failed: { $reason }

# Interactive Canvas Layer Selection, Move & Scale (U4b)
canvas-selection-bounds-label = Selected layer bounds
canvas-handle-top-left-label = Scale top-left corner
canvas-handle-top-right-label = Scale top-right corner
canvas-handle-bottom-left-label = Scale bottom-left corner
canvas-handle-bottom-right-label = Scale bottom-right corner
canvas-tx-move-layer = Move layer
canvas-tx-scale-layer = Scale layer
canvas-selection-readout = Layer { $name } · X { $x } · Y { $y } · Scale { $scaleX }% × { $scaleY }%

# Left Sidebar Deliverables management (U3a)
deliverables-create-name-placeholder = New deliverable name…
deliverables-create-static = + Static
deliverables-create-static-tooltip = Create a new static Deliverable backed by a static Composition
deliverables-create-timed = + Timed
deliverables-create-timed-tooltip = Create a new timed Deliverable backed by a timed Composition
deliverables-rename-button = Rename
deliverables-rename-tooltip = Rename deliverable { $name }
deliverables-rename-placeholder = New name…
deliverables-rename-confirm = Save
deliverables-rename-cancel = Cancel
deliverables-empty-hint = No deliverables yet. Create a static or timed deliverable above.
deliverables-default-page-name = Page 1
deliverables-default-static-name = Static Deliverable { $index }
deliverables-default-timed-name = Timed Deliverable { $index }
deliverables-tx-create-static = Create static deliverable
deliverables-tx-create-timed = Create timed deliverable
deliverables-tx-rename = Rename deliverable
deliverables-active-indicator = { $name } · { $kind }
deliverables-active-none = No active deliverable
deliverables-err-invalid-name = Deliverable name cannot be empty, whitespace, or contain NUL bytes.
deliverables-err-not-found = Deliverable { $id } was not found in the project.
deliverables-err-unchanged-name = Deliverable { $id } already has that name.
deliverables-err-protocol = Could not construct valid protocol transaction: { $reason }

# Studio ACP Chat Pane (U5a)
chat-agent-claude-code = Claude Code
chat-agent-gemini-cli = Gemini CLI
chat-agent-codex = Codex
chat-agent-mock = Mock Agent
chat-agent-label = AGENT
chat-active-agent-badge = Agent: { $agent }
chat-skills-label = SKILLS
chat-threads-heading = THREADS
chat-new-thread = + New Thread
chat-new-thread-tooltip = Start a new persisted ACP chat thread
chat-thread-untitled = Untitled Thread
chat-empty-thread = Send a prompt to run non-destructive edits or visual QA with your ACP agent.
chat-turn-you-label = You
chat-turn-assistant-label = Assistant
chat-turn-status-running = Streaming…
chat-turn-status-completed = Done
chat-turn-status-cancelled = Cancelled
chat-turn-status-failed = Failed
chat-step-status-pending = Pending
chat-step-status-in-progress = Running
chat-step-status-completed = Completed
chat-step-status-failed = Failed
chat-step-status-cancelled = Cancelled
chat-step-expand = Expand
chat-step-collapse = Collapse
chat-step-input-label = INPUT
chat-step-output-label = OUTPUT
chat-step-count = { $count ->
    [one] 1 step
   *[other] { $count } steps
}
chat-preview-heading = VISUAL QA
chat-preview-loading = Loading preview…
chat-preview-unavailable = Preview unavailable
chat-preview-dimensions = { $width } × { $height }
chat-send = Send
chat-send-tooltip = Send prompt to active ACP agent
chat-cancel = Cancel
chat-cancel-tooltip = Cancel the in-flight ACP turn
chat-action-failed = Chat request failed: { $reason }

# Left Sidebar Hierarchical Layer Tree (U3b)
layers-kind-image = Image
layers-kind-text = Text
layers-kind-image-label = Image layer
layers-kind-text-label = Text layer
layers-empty-no-composition = Add a composition to inspect and arrange its layers.
layers-empty-page = No layers on this page yet.
layers-empty-timed = No tracks in this timed composition yet.
layers-timed-readonly-hint = Timed composition tracks (edit clips in Timeline).
layers-page-count = { $count ->
    [one] 1 layer
   *[other] { $count } layers
}
layers-page-collapse-tooltip = Collapse { $name }
layers-page-expand-tooltip = Expand { $name }
layers-visibility-show = Show
layers-visibility-hide = Hide
layers-visibility-show-tooltip = Show layer { $name }
layers-visibility-hide-tooltip = Hide layer { $name }
layers-hidden-badge = Hidden
layers-lock-lock = Lock
layers-lock-unlock = Unlock
layers-lock-lock-tooltip = Lock layer { $name }
layers-lock-unlock-tooltip = Unlock layer { $name }
layers-locked-badge = Locked
layers-move-up-label = Move layer up
layers-move-up-tooltip = Move { $name } forward in stacking order
layers-move-down-label = Move layer down
layers-move-down-tooltip = Move { $name } backward in stacking order
layers-tx-toggle-visibility = Toggle layer visibility
layers-tx-toggle-lock = Toggle layer lock
layers-tx-reorder = Reorder layer
layers-err-composition-not-found = Composition { $id } was not found in the project.
layers-err-composition-not-static = Composition { $id } does not contain static pages.
layers-err-page-not-found = Page { $pageId } was not found in composition { $compId }.
layers-err-layer-not-found = Layer { $layerId } was not found on page { $pageId } in composition { $compId }.
layers-err-layer-locked = Layer { $id } is locked and cannot be reordered.
layers-err-reorder-bounds = Layer { $id } is already at the stacking boundary.
layers-err-protocol = Could not construct valid layer transaction: { $reason }
# Studio Markdown Copy Doc Editor & Social Copy Helper Guides (U5b)
copy-doc-editor-heading = Markdown Copy Doc
copy-doc-deliverable-label = Deliverable: { $name }
copy-doc-no-deliverable = Add a deliverable to this project to attach and edit Copy Docs.
copy-doc-new-btn = + New Copy Doc
copy-doc-new-tooltip = Create and attach a new docs/*.md Copy Doc on the active deliverable
copy-doc-default-title = Copy Doc { $index }
copy-doc-save-btn = Save
copy-doc-save-tooltip = Save Markdown edits via an undoable zondad Transaction (Mod+S)
copy-doc-revert-btn = Revert
copy-doc-revert-tooltip = Discard unsaved edits and restore committed docs/*.md content
copy-doc-undo-btn = Undo
copy-doc-redo-btn = Redo
copy-doc-dirty-badge = Unsaved
copy-doc-saved-badge = Saved
copy-doc-saved-notice = Saved { $path }
copy-doc-template-inserted-notice = Inserted template: { $name }
copy-doc-external-update-notice = Updated externally while editing. Reload to sync latest copy.
copy-doc-reload-external-btn = Reload
copy-doc-editor-placeholder = Write Markdown copy, hooks, captions, or scripts…
copy-doc-editor-aria-label = Markdown Copy Doc editor
copy-doc-guides-heading = SOCIAL COPY GUIDES
copy-doc-char-counter = { $count } / { $limit } chars
copy-doc-status-ok = Within limit
copy-doc-status-warning = Near limit
copy-doc-status-overflow = Over limit
copy-doc-remaining-detail = { $remaining } remaining
copy-doc-overflow-detail = Over by { $over } chars
copy-doc-hook-badge = Hook { $count }/{ $limit }
copy-doc-hook-badge-no-limit = Hook { $count }
copy-doc-hashtag-badge = Tags { $count }/{ $limit }
copy-doc-hashtag-badge-no-limit = Tags { $count }
copy-doc-cta-present = CTA ready
copy-doc-cta-missing = Add CTA
copy-doc-templates-heading = STARTER TEMPLATES
copy-doc-templates-empty = No Social Copy starter templates discovered.
copy-doc-template-insert-tooltip = Insert { $name } starter template via undoable transaction
copy-doc-tx-update = Update Copy Doc
copy-doc-tx-create = Create Copy Doc
copy-doc-template-failed = Could not insert copy template: { $reason }
copy-doc-err-no-active-doc = No attached Copy Doc is selected.
copy-doc-err-content-too-large = Copy Doc exceeds the 512 KiB maximum size.
copy-doc-err-content-nul = Copy Doc content cannot contain NUL bytes.
copy-doc-err-invalid-content = Copy Doc content is invalid.
copy-doc-err-invalid-tx = Could not prepare the Copy Doc transaction.
copy-doc-err-invalid-deliverable = Active deliverable identifier is invalid.
copy-doc-err-deliverable-not-found = Active deliverable was not found in this project.
copy-doc-err-invalid-language = Copy Doc language tag is invalid.
copy-doc-err-path-allocation-failed = Could not allocate a unique docs/*.md Copy Doc path.
copy-guide-name-tiktok = TikTok Caption
copy-guide-name-instagram-reels = Instagram Reels
copy-guide-name-youtube-shorts = YouTube Shorts
copy-guide-name-linkedin = LinkedIn Post
copy-guide-name-instagram-carousel = Instagram Carousel
copy-guide-name-x-post = X Short Post
copy-template-name-tiktok-hook-caption = TikTok Hook & Caption
copy-template-name-reels-caption = Instagram Reels Caption
copy-template-name-shorts-post = YouTube Shorts Copy
copy-template-name-linkedin-post = LinkedIn Post
copy-template-name-carousel-slides = Carousel Slide Copy

# Left Sidebar Smart Media assets, Missing Media banner, Relink & Consolidate (U3c)
media-storage-copied = Copied
media-storage-reflinked = Reflinked
media-storage-linked = Linked
media-kind-image = Image
media-kind-video = Video
media-kind-audio = Audio
media-missing-reason-not-found = Source file not found
media-missing-reason-unsafe-path = Unsafe source path
media-missing-reason-not-a-file = Target is not a file
media-missing-reason-unreadable = Source file unreadable
media-import-path-placeholder = Local media file path…
media-import-button = + Import Media
media-import-tooltip = Import a local image, audio, or video non-destructively via zondad
media-empty-hint = No Smart Media imported yet. Import a local image, audio, or video above.
media-missing-banner-title = Missing Media
media-missing-banner-count = { $count ->
    [one] 1 missing
   *[other] { $count } missing
}
media-missing-banner-subtitle = Linked source files moved or vanished. Relink from a folder or consolidate into the project.
media-missing-pill-badge = ! { $count } missing
media-missing-item-badge = Missing
media-relink-path-placeholder = Relink folder or file path…
media-relink-button = Relink Missing Media
media-relink-tooltip = Scan a folder or file to relink missing media without mutating source files
media-consolidate-button = Consolidate Into Project
media-consolidate-tooltip = Copy or reflink external linked media into project assets/
media-import-success-notice = Imported { $name }
media-relink-success-notice = { $count ->
    [one] Relinked 1 media asset
   *[other] Relinked { $count } media assets
}
media-relink-none-notice = No matching missing media found in that location.
media-consolidate-success-notice = { $count ->
    [one] Consolidated 1 media asset into assets/
   *[other] Consolidated { $count } media assets into assets/
}
media-consolidate-already-local-notice = All project media assets are already stored in assets/.
media-import-failed = Could not import media: { $reason }
media-relink-failed = Could not relink missing media: { $reason }
media-consolidate-failed = Could not consolidate media: { $reason }
media-status-failed = Could not check media status: { $reason }
media-err-empty-path = Enter an absolute local file or folder path first.
media-err-nul-byte = Media path cannot contain NUL characters.
media-err-not-absolute = Media path must be an absolute local path.
media-err-path-traversal = Media path cannot contain parent traversal segments.

# Left Sidebar Configurable Skills Panel & Reload Plugins/Skills (U3e)
cmd-category-plugins = Plugins
cmd-plugins-reload-title = Reload Plugins/Skills
skills-panel-heading = SKILLS
skills-reload-btn = Reload
skills-reloading-btn = Reloading…
skills-reload-tooltip = Reload discovered plugins and Markdown skills from zondad
skills-scope-global = Global
skills-scope-project = Project
skills-scope-global-tooltip = Persist skill toggles globally for your user profile
skills-scope-project-tooltip = Persist skill toggles per project in zonda.json
skills-source-builtin = Built-in
skills-source-global = Global
skills-source-project = Project override
skills-toggle-enabled = Enabled
skills-toggle-disabled = Disabled
skills-toggle-pending = Saving…
skills-toggle-disable-tooltip = Disable skill { $name }
skills-toggle-enable-tooltip = Enable skill { $name }
skills-empty = No Markdown skills discovered.
skills-reloaded-notice = { $count ->
    [one] Reloaded 1 skill
   *[other] Reloaded { $count } skills
}
skills-warnings-count = { $count ->
    [one] 1 discovery warning
   *[other] { $count } discovery warnings
}
skills-fetch-failed = Could not load skills: { $reason }
skills-toggle-failed = Could not update skill: { $reason }
skills-err-id-bounds = Skill identifier must be 1 to 128 bytes.
skills-err-id-traversal = Skill identifier cannot contain path traversal segments.
skills-err-id-charset = Skill identifier contains invalid characters.
skills-err-no-active-project = Open a project to persist per-project skill overrides.
skills-err-disconnected = Daemon is disconnected.

# Clickable Whisper Transcript Viewer (U5c)
transcript-panel-title = Whisper Transcript
transcript-word-count = { $count ->
    [one] { $count } word
   *[other] { $count } words
}
transcript-lang-badge = Lang: { $lang }
transcript-playhead-label = Playhead
transcript-selector-label = TRANSCRIPT
transcript-empty-static-title = Timed composition required
transcript-empty-static-body = Switch to a timed Deliverable to browse word-level Whisper timestamps, click words to seek, and cut word spans.
transcript-empty-none-title = No transcript loaded
transcript-empty-none-body = Run Whisper transcription on this timed composition to view clickable word timestamps and dispatch transcript cuts.
transcript-selection-hint = Click a word to seek. Use Span to mark a range, then Cut.
transcript-selection-summary = { $count ->
    [one] Selected #{ $start } ({ $count } word · { $from }–{ $to })
   *[other] Selected #{ $start }–#{ $end } ({ $count } words · { $from }–{ $to })
}
transcript-extend-span-btn = Span
transcript-extend-span-armed = Pick end…
transcript-extend-span-tooltip = Arm multi-word selection: click another word to select the span between them
transcript-mode-delete = Delete
transcript-mode-keep = Keep
transcript-btn-cut = Cut
transcript-btn-cut-pending = Cutting…
transcript-btn-cut-tooltip = Dispatch an undoable transcript-to-cut transaction for the selected word span
transcript-btn-clear = Clear
transcript-btn-undo = Undo
transcript-btn-undo-tooltip = Undo the most recent transaction
transcript-word-seek-tooltip = Click to seek viewport to { $time }
transcript-truncated-notice = Showing first { $shown } of { $total } words
transcript-cut-tx-label = Transcript cut ({ $transcript }: #{ $start }–#{ $end })
transcript-cut-applied-notice = Transcript cut applied — reversible via Undo
transcript-cut-failed = Transcript cut failed: { $reason }
transcript-err-comp-not-found = Composition { $id } was not found in the project.
transcript-err-comp-not-timed = Composition { $id } is static and has no timeline.
transcript-err-not-found = Transcript { $id } was not found in the project.
transcript-err-doc-not-loaded = Transcript document { $id } is not loaded yet.
transcript-err-no-selection = Select at least one word before cutting.
transcript-err-word-out-of-range = Word #{ $index } is out of range ({ $count } words available).
transcript-err-cannot-delete-all = Cannot delete all { $count } words; at least one word must remain.
transcript-err-no-removable-ranges = Kept word span already covers the entire timeline; nothing to cut.
transcript-err-exceeds-duration = Transcript span exceeds the composition timeline duration.
transcript-err-shared-across-compositions = Transcript { $transcript } is also used by composition { $other }.
transcript-err-protocol = Could not construct valid transcript cut transaction: { $reason }
transcript-err-stale-project = Active project changed before transcript cut could be dispatched.
