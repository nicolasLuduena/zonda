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
switcher-new-project = New Project
switcher-new-project-placeholder = Project name…
switcher-default-project-name = Untitled Project
switcher-open-folder = Open Folder
switcher-open-folder-placeholder = Local project folder path…
switcher-recent-heading = Recent
switcher-recent-empty = No recent projects yet.
switcher-active-badge = Active
switcher-open-failed = Could not open project: { $reason }
switcher-create-failed = Could not create project: { $reason }

# Workspace stage (U1 shell readiness)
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
layout-mode-chat-first-tooltip = Chat in the center, preview on the right
layout-mode-editor-first = Editor-First
layout-mode-editor-first-tooltip = Preview and timeline in the center, chat on the right

splitter-left-center-label = Resize the left pane
splitter-left-center-tooltip = Drag to resize. Double-click to reset.
splitter-center-right-label = Resize the right pane
splitter-center-right-tooltip = Drag to resize. Double-click to reset.

# Resizable workspace pane slots (U2a containers for U3–U5)
pane-resources-title = Project, media and brand
pane-resources-subtitle = Project deliverables, layers, media, presets, and skills
pane-chat-copy-title = Chat & Copy
pane-chat-copy-subtitle = ACP assistant turns, copy docs, and creative workflow
pane-chat-inspector-title = Chat and edit
pane-chat-inspector-subtitle = Compact assistant thread and property inspector
pane-canvas-compact-title = Canvas & Preview
pane-canvas-compact-subtitle = Live composition viewport with compact timeline & slide strip
pane-canvas-studio-title = Canvas
pane-canvas-studio-subtitle = Primary 120Hz viewport and multi-track timeline stage
pane-canvas-mode-compact = Compact
pane-canvas-mode-expanded = Studio
pane-viewport-ready-title = Nothing to preview
pane-viewport-ready-subtitle = Create or select an output to see it here.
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
chat-tab-copy = Caption
chat-tab-transcript = Transcript
chat-tab-inspector = Edit
chat-slot-ready-hint = Select a project or send an ACP prompt to drive non-destructive transactions.
chat-composer-placeholder = Ask Zonda to edit, arrange, or caption…

# Locale metadata
locale-display-name = English

# Command Palette (U2b)
palette-dialog-label = Command bar
palette-search-placeholder = Search, or ask for a change
palette-no-results = Nothing found
palette-footer-hints = ↑↓ Choose · Enter Run · Esc Close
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
cmd-project-switch-title = Switch project
cmd-project-switch-item = Switch Project: { $title }
cmd-edit-undo-title = Undo
cmd-edit-redo-title = Redo
cmd-locale-switch-title = Switch Locale: { $name } ({ $tag })
cmd-arg-project-name = Project name
cmd-arg-project-path = Project path
palette-undo-failed = Could not undo: { $reason }
palette-redo-failed = Could not redo: { $reason }
palette-commands-failed = Could not load commands: { $reason }
palette-command-unsupported = Command "{ $id }" is not supported by this version of Zonda.

# Static GPU Canvas Viewport & Multi-Page Slide Strip (U4a)
pane-canvas-static-title = Canvas and pages
pane-canvas-static-subtitle = Static 120Hz GPU viewport and multi-page slide strip
viewport-static-badge = Static · t = 0
viewport-gpu-aria-label = Composition preview
viewport-page-position = Page { $index } / { $total }
viewport-dimensions-badge = { $width } × { $height }
slide-strip-heading = SLIDE STRIP
slide-strip-page-count = { $count ->
    [one] 1 page
   *[other] { $count } pages
}
slide-strip-add-page = + Add Page
slide-strip-add-page-tooltip = Add a page
slide-strip-move-left = Move Left
slide-strip-move-left-tooltip = Move selected page earlier in the slide strip
slide-strip-move-right = Move Right
slide-strip-move-right-tooltip = Move selected page later in the slide strip
slide-strip-default-page-name = Slide { $index }
slide-strip-card-tooltip = Select page { $index }: { $name } ({ $width } × { $height })
slide-strip-tx-add-page = Add page
slide-strip-tx-reorder-page = Reorder page
tx-dispatch-failed = Could not apply edit: { $reason }
edit-refused-other-project = Not applied: “{ $project }” was no longer the open project. Open “{ $project }” and try again.

# 120Hz In-Process Video Playback, Transport & HUD Telemetry (U4c)
pane-canvas-video-title = Canvas and timeline
pane-canvas-video-subtitle = 120Hz in-process YUV420P playback and zero-rebuild telemetry
viewport-video-aria-label = Video preview
viewport-video-fps-badge = { $fps } fps · YUV420P
transport-play = Play
transport-pause = Pause
transport-play-tooltip = Play (Space)
transport-pause-tooltip = Pause (Space)
transport-reset = Rewind
transport-reset-tooltip = Back to the start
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
timeline-scrub-tooltip = Drag to scrub
deliverable-kind-timed = Timed
deliverable-kind-static = Static
deliverable-switch-tooltip = Switch to { $name }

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

brand-presets-brand-kits-heading = Brand kits
brand-presets-platform-presets-heading = Platform presets
brand-presets-active-badge = Active
brand-presets-reload = Reload
brand-presets-reload-tooltip = Reload brand presets
brand-presets-no-project = Open a project to apply Brand Kits and Platform Presets.
brand-presets-no-composition = Add a composition to apply Platform Presets.
brand-presets-empty-kits = No brand kits found.
brand-presets-empty-presets = No platform presets found.
brand-presets-dimensions-label = { $width } × { $height }
brand-kit-apply-tooltip = Apply { $name }
platform-preset-apply-tooltip = Resize to { $name } ({ $width } × { $height })
brand-kit-apply-failed = Could not apply Brand Kit: { $reason }
platform-preset-apply-failed = Could not apply Platform Preset: { $reason }
plugins-fetch-failed = Could not load plugins: { $reason }

# Time Travel Snapshot Drawer & Command Palette integration (U5d)
cmd-category-history = Versions
cmd-snapshot-open-title = All versions
cmd-snapshot-create-title = Save a version
cmd-snapshot-restore-title = Time Travel: Restore Snapshot
cmd-snapshot-restore-item = Restore Snapshot: { $label }
cmd-arg-snapshot-label = Checkpoint label
cmd-arg-snapshot-id = Snapshot ID
time-travel-trigger-tooltip = Saved versions ({ $shortcut } for all)
time-travel-drawer-title = Snapshots
time-travel-drawer-subtitle = Named checkpoints & auto AI-turn .zonda/history.db snapshots
time-travel-close-label = Close
time-travel-label-placeholder = Checkpoint name…
time-travel-create-btn = Save checkpoint
time-travel-default-label = Checkpoint Rev { $rev }
time-travel-filter-all = All ({ $count })
time-travel-filter-named = Named ({ $count })
time-travel-filter-auto = Auto AI ({ $count })
time-travel-kind-named = Named
time-travel-kind-auto = Auto AI
time-travel-restore-btn = Restore
time-travel-restore-tooltip = Restore the project to this snapshot
time-travel-empty = No snapshots yet. Save a checkpoint, or run an agent turn.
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
time-travel-err-agent-running = Wait for the active agent turn to finish or cancel it before restoring a snapshot.
time-travel-err-unsaved-copy-doc = Save or revert your unsaved Copy Doc edits before restoring a snapshot.
time-travel-err-id-bounds = Snapshot ID must be non-empty and within length bounds.
time-travel-err-id-traversal = Snapshot ID cannot contain path traversal segments.
time-travel-err-id-charset = Snapshot ID contains invalid characters.
time-travel-show-more = Show more ({ $count } remaining)
copy-doc-empty-hint = No Copy Docs attached to this project yet.

# Viewport Safe-Zone Overlay Guides (U4e)
cmd-category-view = View
cmd-view-toggle-safe-zones-title = Toggle Safe-Zone Guides
viewport-safe-zones-toggle = Safe Zones
viewport-safe-zones-toggle-tooltip = Show action-safe (90%) and title-safe (80%) guides
viewport-safe-zones-toggle-aria = Toggle safe-zone overlay guides
viewport-safe-zones-indicator = { $preset } Safe Zones
viewport-safe-zones-action-label = Action 90%
viewport-safe-zones-title-label = Title 80%

# Studio Export drawer (U5e)
export-open-button = Export
export-open-tooltip = Export (Mod+E)
export-drawer-title = Export
export-drawer-close = Close
export-deliverables-heading = Deliverables
export-select-all = Select All
export-no-deliverables = Add a deliverable to this project before exporting.
export-no-project = Open or create a project to configure and run exports.
export-profile-heading = Format
export-profile-mp4-label = MP4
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
export-jobs-heading = Jobs
export-jobs-empty = No export jobs run yet.
export-state-queued = Queued
export-state-running = Exporting
export-state-completed = Completed
export-state-failed = Failed
export-state-cancelled = Cancelled
export-job-progress-frames = { $current } / { $total } frames · { $percent }%
export-cancel-button = Cancel
export-reveal-button = Reveal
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
deliverables-create-static-tooltip = New static Deliverable: an image or a set of pages
deliverables-create-timed = + Timed
deliverables-create-timed-tooltip = New timed Deliverable: a video with a timeline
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
chat-agent-mock = Mock Agent
chat-agent-label = Agent
chat-skills-label = Skills
chat-threads-heading = Past conversations
chat-new-thread = New
chat-new-thread-tooltip = Start a new conversation
chat-thread-untitled = New conversation
chat-empty-thread = Say what you want changed. You can undo anything the AI does.
chat-turn-you-label = You
chat-turn-assistant-label = Assistant
chat-turn-status-running = Working…
chat-turn-status-completed = Done
chat-turn-status-max-tokens = Cut short
chat-turn-status-refusal = Declined
chat-turn-status-cancelled = Cancelled
chat-turn-status-failed = Failed
chat-step-status-pending = Pending
chat-step-status-in-progress = Running
chat-step-status-completed = Done
chat-step-status-failed = Failed
chat-step-status-cancelled = Cancelled
chat-step-expand = Expand
chat-step-collapse = Collapse
chat-step-input-label = Input
chat-step-output-label = Output
chat-step-count = { $count ->
    [one] 1 step
   *[other] { $count } steps
}
chat-preview-heading = Preview
chat-preview-loading = Loading preview…
chat-preview-unavailable = Preview unavailable
chat-preview-dimensions = { $width } × { $height }
chat-send = Send
chat-send-tooltip = Send to the agent
chat-cancel = Cancel
chat-cancel-tooltip = Stop the agent
chat-action-failed = Chat request failed: { $reason }
chat-turn-interrupted = Zonda stopped before this turn finished.
chat-unreadable-notice = { $count ->
    [one] 1 conversation could not be loaded: { $names }. Its file was left as it is.
   *[other] { $count } conversations could not be loaded: { $names }. Their files were left as they are.
}
chat-permission-question = Allow { $agent } to do this?
chat-permission-unnamed-action = Use a tool it did not describe.
chat-permission-allow-once = Allow
chat-permission-allow-once-tooltip = Let the agent do this once
chat-permission-allow-always = Always allow
chat-permission-allow-always-tooltip = Let the agent do this and similar things without asking again
chat-permission-reject-once = Deny
chat-permission-reject-once-tooltip = Do not let the agent do this
chat-permission-reject-always = Always deny
chat-permission-reject-always-tooltip = Do not let the agent do this, and stop it asking again
chat-permission-other-thread = The AI is waiting for your answer in another conversation.
chat-permission-review-button = Review request

# Left Sidebar Hierarchical Layer Tree (U3b)
layers-kind-image = Image
layers-kind-text = Text
layers-kind-image-label = Image layer
layers-kind-text-label = Text layer
layers-empty-no-composition = No composition yet.
layers-empty-page = No layers on this page yet.
layers-empty-timed = No tracks in this timed composition yet.
layers-timed-readonly-hint = Edit clips in the Timeline.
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
copy-doc-editor-heading = Copy Doc
copy-doc-deliverable-label = Deliverable: { $name }
copy-doc-no-deliverable = Add a deliverable to this project to attach and edit Copy Docs.
copy-doc-new-btn = New
copy-doc-new-tooltip = New Copy Doc for this Deliverable
copy-doc-default-title = Copy Doc { $index }
copy-doc-save-btn = Save
copy-doc-save-tooltip = Save (Mod+S). You can undo it.
copy-doc-revert-btn = Revert
copy-doc-revert-tooltip = Discard unsaved edits
copy-doc-undo-btn = Undo
copy-doc-redo-btn = Redo
copy-doc-dirty-badge = Unsaved
copy-doc-saved-badge = Saved
copy-doc-saved-notice = Saved { $path }
copy-doc-template-inserted-notice = Inserted template: { $name }
copy-doc-external-update-notice = This doc changed on disk. Reload to see it and discard your draft.
copy-doc-reload-external-btn = Reload
copy-doc-recoverable-heading = Unsaved drafts to recover
copy-doc-recoverable-hint = Copy the text to keep it, or discard it. A draft from another project comes back when you open that project.
copy-doc-recoverable-source = { $title } ({ $path }) in { $project }
copy-doc-recoverable-copy-btn = Copy text
copy-doc-recoverable-discard-btn = Discard draft
copy-doc-recoverable-copy-failed = Could not copy the draft. Try again, or select the text and copy it.
copy-doc-save-refused-other-project = Not saved: “{ $project }” was no longer the open project. Your text is kept as an unsaved draft there. Open “{ $project }” to save it.
copy-doc-editor-placeholder = Write Markdown copy, hooks, captions, or scripts…
copy-doc-editor-aria-label = Markdown Copy Doc editor
copy-doc-guides-heading = Character limits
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
copy-doc-cta-present = Call to action found
copy-doc-cta-missing = No call to action
copy-doc-templates-heading = Templates
copy-doc-templates-empty = No templates yet.
copy-doc-template-insert-tooltip = Insert { $name }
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
media-kind-font = Font
media-missing-reason-not-found = Source file not found
media-missing-reason-unsafe-path = Unsafe source path
media-missing-reason-not-a-file = Target is not a file
media-missing-reason-unreadable = Source file unreadable
media-font-shadowed-badge = Rarely used
media-font-not-loaded-badge = Not used
media-font-shadowed-tooltip = Text uses another font of this family instead: one with the same style, or one that fits better. Normal width counts first, then upright. Only a font with the same style can still draw characters the other one lacks
media-font-not-loaded-tooltip = This font could not be loaded, or the project's fonts are too many or too large together
media-import-path-placeholder = File path…
media-import-button = Import media
media-import-tooltip = Import an image, audio, video, or font file. The original is not modified.
media-empty-hint = No media yet.
media-missing-banner-title = Missing Media
media-missing-banner-count = { $count ->
    [one] 1 missing
   *[other] { $count } missing
}
media-missing-banner-subtitle = Linked source files moved or vanished. Relink from a folder or consolidate into the project.
media-missing-pill-badge = ! { $count } missing
media-missing-item-badge = Missing
media-relink-path-placeholder = Folder or file path…
media-relink-button = Relink
media-relink-tooltip = Look in a folder or file for the missing media
media-consolidate-button = Copy into project
media-consolidate-tooltip = Copy linked files into the project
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
skills-panel-heading = Skills
skills-reload-btn = Reload
skills-reloading-btn = Reloading…
skills-reload-tooltip = Reload skills from disk
skills-scope-global = All projects
skills-scope-project = This project
skills-scope-global-tooltip = Save these switches for all projects
skills-scope-project-tooltip = Save these switches for this project only
skills-source-builtin = Built-in
skills-source-global = Global
skills-source-project = Project override
skills-toggle-enabled = On
skills-toggle-disabled = Off
skills-toggle-pending = Saving…
skills-toggle-disable-tooltip = Disable skill { $name }
skills-toggle-enable-tooltip = Enable skill { $name }
skills-empty = No skills found.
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
skills-err-disconnected = Zonda is not connected.

# Clickable Whisper Transcript Viewer (U5c)
transcript-panel-title = Transcript
transcript-word-count = { $count ->
    [one] { $count } word
   *[other] { $count } words
}
transcript-lang-badge = Lang: { $lang }
transcript-playhead-label = Playhead
transcript-selector-label = Transcripts
transcript-empty-static-title = No timeline here
transcript-empty-static-body = Transcripts belong to timed Deliverables. Switch to one to see its words.
transcript-empty-none-title = No transcript loaded
transcript-empty-none-body = Transcribe this composition to see its words here.
transcript-selection-hint = Click a word to seek. Use Span to mark a range, then Cut.
transcript-selection-summary = { $count ->
    [one] Selected #{ $start } ({ $count } word · { $from }–{ $to })
   *[other] Selected #{ $start }–#{ $end } ({ $count } words · { $from }–{ $to })
}
transcript-extend-span-btn = Span
transcript-extend-span-armed = Pick end…
transcript-extend-span-tooltip = Then click another word to select everything between.
transcript-mode-delete = Delete
transcript-mode-keep = Keep
transcript-btn-cut = Cut
transcript-btn-cut-pending = Cutting…
transcript-btn-cut-tooltip = Cut the selected words from the timeline. Can be undone.
transcript-btn-clear = Clear
transcript-btn-undo = Undo
transcript-btn-undo-tooltip = Undo the last change
transcript-word-seek-tooltip = Jump to { $time }
transcript-truncated-notice = Showing first { $shown } of { $total } words
transcript-cut-tx-label = Transcript cut ({ $transcript }: #{ $start }–#{ $end })
transcript-cut-applied-notice = Cut applied. Undo reverses it.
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

# Top bar history entry and dismissible error banner
history-open-button = Versions
error-banner-dismiss = Dismiss

# Issue #111 chat composer, attachments, media/copy-doc controls, and transcript find
chat-attach-button = Attach
chat-attach-tooltip = Attach files or project media
chat-attach-browse = Browse files…
chat-attach-project-media = Project Smart Media
chat-attach-project-docs = Project Copy Docs
chat-attach-empty-project = This project has no Smart Media or Copy Docs yet.
chat-attach-search-placeholder = Search Smart Media and Copy Docs…
chat-attach-chip-copy-doc = Copy Doc
chat-attach-remove-tooltip = Remove attachment
chat-attach-drop-hint = Drop files here to attach
chat-recap-notice = { $agent } can't reopen this chat. Your next message will include a summary of it.
chat-model-label = Model
chat-model-tooltip = Choose the model for this conversation
chat-effort-label = Effort
chat-effort-tooltip = Choose how much thought the model spends
chat-mode-label = Mode
chat-mode-tooltip = Choose how the agent asks before acting
chat-mode-fallback-ask = Ask first
chat-mode-fallback-auto-approve = Auto-approve
media-browse-button = Browse…
copy-doc-preview-btn = Preview
copy-doc-edit-btn = Edit
copy-doc-preview-tooltip = Show the rendered Markdown
copy-doc-edit-tooltip = Edit the Markdown source
copy-doc-preview-aria-label = Markdown preview
transcript-find-label = Find in transcript
transcript-find-placeholder = Find words…
transcript-find-previous = Previous match
transcript-find-next = Next match
transcript-find-close = Close find

# Auto-updater status controls (rune-update)
updater-ready-button = Update v{ $version }
updater-ready-tooltip = Restart Zonda to install version { $version }
updater-downloading-label = Updating v{ $version }…
updater-downloading-progress = Updating v{ $version } ({ $percent }%)
updater-installing-label = Restarting…
updater-download-required-button = Download v{ $version }
updater-download-required-tooltip = Open release download for version { $version }
updater-installed-label = Restart for v{ $version }
updater-error-button = Update failed
updater-error-tooltip = { $reason } — Click to retry
updater-export-in-progress = Wait for active exports to finish before restarting for an update.
updater-unsaved-copy-doc = Save or discard your unsaved Copy Doc edits before restarting for an update.

# W0-6 Selection-driven Inspector & W0-7 Canvas Zoom / Pan
inspector-layer-locked-hint = Unlock this layer to edit its transform, opacity, or typography.
inspector-reset-btn = Reset
inspector-transform-heading = Transform
inspector-pos-x-label = Position X
inspector-pos-y-label = Position Y
inspector-scale-label = Scale
inspector-rotation-label = Rotation
inspector-opacity-label = Opacity
inspector-text-heading = Typography
inspector-font-family-label = Font family
inspector-font-size-label = Font size
inspector-color-label = Text color
inspector-language-label = Language
inspector-media-heading = Source media
inspector-media-id-label = Media ID
inspector-dimensions-label = Dimensions
inspector-timing-heading = Timing
inspector-clip-in-label = Timeline in
inspector-clip-duration-label = Duration
inspector-clip-source-in-label = Source in
inspector-clip-rate-label = Speed
inspector-audio-readonly-hint = Audio clip properties are read-only in this preview; use the timeline or chat to adjust audio.
inspector-page-label = Slide
inspector-background-label = Background
inspector-select-layer-hint = Select a layer on the canvas or in the Layers tree to edit its transform and opacity.
inspector-fps-label = Frame rate
inspector-tx-transform-layer = Update layer transform
inspector-tx-layer-opacity = Update layer opacity
inspector-tx-text-font-size = Update text font size
inspector-tx-clip-opacity = Update clip opacity
viewport-zoom-reset = Reset
viewport-zoom-reset-tooltip = Reset canvas zoom and pan to fit (Mod+0)

# B3 Before/After Turn Diff & 1-Click Turn Undo
turn-receipt-rev = Rev { $from } → { $to }
turn-receipt-compare = Compare
turn-receipt-compare-active = Comparing
turn-receipt-compare-tooltip = Compare before and after in the viewport
turn-receipt-undo = Undo turn
turn-receipt-undo-tooltip = Restore the project to the snapshot captured before this turn
turn-receipt-summary-deliverables = { $count ->
    [one] 1 output
   *[other] { $count } outputs
}
turn-receipt-summary-layers = { $count ->
    [one] 1 layer
   *[other] { $count } layers
}
turn-receipt-summary-clips = { $count ->
    [one] 1 clip
   *[other] { $count } clips
}
turn-receipt-summary-variables = { $count ->
    [one] 1 variable
   *[other] { $count } variables
}
turn-receipt-summary-copy-docs = { $count ->
    [one] 1 copy doc
   *[other] { $count } copy docs
}
turn-receipt-summary-generic = Project updated
turn-receipt-undo-success = Undid turn and restored Rev { $rev }
turn-receipt-undo-failed = Could not undo turn: { $reason }
turn-receipt-err-no-snapshot = This turn has no pre-turn snapshot to restore.
viewport-compare-before = Before
viewport-compare-after = After
viewport-compare-split = Split
viewport-compare-toggle-btn = Before / After
viewport-compare-toggle-tooltip = Cycle Split, Before, and After comparison views (B)
viewport-compare-exit-btn = Exit compare
viewport-compare-loading = Rendering comparison snapshot…
viewport-compare-error = Could not render comparison snapshot: { $reason }

# Dynamic scaling text safe-margin & overflow warning overlays (B2 / #143)
canvas-text-safe-margin-label = Text safe margin
canvas-text-overflow-warning-label = Text overflow warning
canvas-text-overflow-badge = Overflow +{ $dx }×{ $dy } px
inspector-text-overflow-badge = Text overflow
inspector-text-overflow-detail = Exceeds box or safe margin by +{ $dx } × +{ $dy } px

# A1 External MCP Servers Settings
cmd-category-settings = Settings
cmd-settings-external-mcp-title = External MCP Servers
external-mcp-drawer-title = External MCP Servers
external-mcp-empty = No External MCP Servers configured yet. Add an HTTPS or stdio server above to forward it in ACP sessions.
external-mcp-add-heading = Add External MCP Server
external-mcp-name-label = Server name
external-mcp-transport-http = HTTP
external-mcp-transport-stdio = Stdio
external-mcp-url-label = Server URL (https://…)
external-mcp-command-label = Executable command
external-mcp-args-label = Arguments (space-separated)
external-mcp-secret-key-label = Header / Env variable name
external-mcp-secret-value-label = Value or secret reference (e.g. ${ "{" }env:KEY{ "}" })
external-mcp-add-btn = Add server
external-mcp-toggle-enabled = Enabled
external-mcp-toggle-disabled = Disabled
external-mcp-edit-btn = Edit
external-mcp-remove-btn = Remove
external-mcp-close-btn = Close
external-mcp-loopback-label = Allow insecure HTTP on loopback
external-mcp-err-secret-key-required = Enter a header or environment variable name when providing a secret value.
external-mcp-err-secret-value-required = Enter a value or secret reference for this header or environment variable.
external-mcp-notice-saved = Saved External MCP Server: { $name }
external-mcp-notice-toggled = Updated External MCP Server: { $name }
external-mcp-notice-removed = Removed External MCP Server: { $name }
external-mcp-action-failed = External MCP update failed: { $reason }

layers-kind-shape = Shape
layers-kind-shape-label = Shape layer
layers-toolbar-add-shape = + Shape
layers-tx-insert-shape = Insert shape layer
inspector-shape-heading = Shape
inspector-shape-geometry-label = Geometry
inspector-shape-geom-rect = Rectangle
inspector-shape-geom-ellipse = Ellipse
inspector-shape-geom-line = Line
inspector-shape-fill-label = Fill
inspector-shape-fill-none = None
inspector-shape-fill-solid = Solid
inspector-shape-fill-gradient = Gradient
inspector-shape-gradient-angle-label = Gradient angle
inspector-shape-var-bound-label = Bound variable
inspector-shape-stroke-label = Stroke
inspector-shape-stroke-none = Off
inspector-shape-stroke-clear = Clear
inspector-shape-stroke-add = Add
inspector-shape-stroke-width-label = Stroke width
inspector-shape-corner-radius-label = Corner radius
inspector-tx-shape-fill = Update shape fill
inspector-tx-shape-stroke = Update shape stroke
inspector-tx-shape-corner-radius = Update shape corner radius
cmd-shape-insert-rect-title = Insert Rectangle Shape
cmd-shape-insert-rounded-rect-title = Insert Rounded Card Shape
cmd-shape-insert-ellipse-title = Insert Ellipse Shape
cmd-shape-insert-line-title = Insert Line Shape

providers-open-button = Providers & Keys
providers-drawer-title = Providers & API Keys
providers-drawer-close = Close
providers-keys-heading = Stored user keys
providers-keys-empty = No API keys saved yet. Keys stay in your user config folder and never enter project files.
providers-key-name-label = Key Name
providers-key-value-label = Secret Value
providers-key-save-button = Save Key
providers-key-delete-button = Delete
providers-key-present-badge = Saved
providers-key-saved-notice = Saved key { $key } securely.
providers-key-deleted-notice = Deleted key { $key }.
providers-key-invalid-name = Key name must use 1–64 letters, digits, underscores, or hyphens.
providers-key-empty-value = Secret value cannot be empty.
providers-secrets-failed = Secret store action failed: { $reason }

media-jobs-heading = Media generation jobs
media-jobs-empty = No media generation jobs in this project.
media-job-state-queued = Queued
media-job-state-running = Running
media-job-state-succeeded = Succeeded
media-job-state-failed = Failed
media-job-state-cancelled = Cancelled
media-job-cancel-button = Cancel Job
media-job-progress-percent = { $percent }%
media-job-active-indicator = Media Jobs ({ $count })
media-jobs-action-failed = Media job action failed: { $reason }

# AI Background Removal & Cutout (matte_segment)
cmd-category-layer = Layer
cmd-layer-remove-background-title = Remove Background
inspector-remove-background-button = Remove Background
matte-segment-setup-hint = Configure a matte_segment Media Tool plugin to enable background removal.
matte-segment-running-hint = Removing background…
matte-segment-select-image-hint = Select an Image layer to remove its background.
matte-segment-replace-layer-label = Replace Layer Asset
matte-segment-add-layer-above-label = Add Cutout Above
matte-segment-import-only-label = Import Cutout Only

# AI Image Generation (image_gen) drawer, Smart Media trigger, and Command Palette
image-gen-open-button = Generate Image
image-gen-drawer-title = Generate Image
image-gen-drawer-close = Close
image-gen-tool-label = Image generator
image-gen-prompt-label = Prompt
image-gen-prompt-placeholder = Describe the image to generate…
image-gen-negative-prompt-label = Negative prompt (optional)
image-gen-aspect-ratio-label = Aspect ratio
image-gen-place-on-page-label = Place on active page
image-gen-submit-button = Generate Image
image-gen-setup-hint-title = No image generator configured
image-gen-setup-hint-body = Add a local or bring-your-own-key image generator manifest in your plugins folder, then save your API key in Providers & Keys.
image-gen-open-providers-button = Open Providers & Keys
image-gen-started-notice = Image generation started. Watch progress in Media Jobs.
image-gen-err-empty-prompt = Enter a prompt before generating an image.
image-gen-err-prompt-too-long = Prompt exceeds the maximum supported length.
image-gen-err-negative-prompt-too-long = Negative prompt exceeds the maximum supported length.
image-gen-err-invalid-request = Check your prompt, aspect ratio, and target selection before generating.
image-gen-err-no-tool = Configure an image generator before generating an image.
image-gen-palette-subtitle-ready = Generate a raster image with a configured Media Tool
image-gen-palette-subtitle-setup = Configure a BYOK or local image generator in Providers & Keys

# AI Voiceover & TTS (audio_synth)
cmd-category-media = Media
cmd-audio-synth-generate-title = Generate Voiceover
copy-doc-generate-voiceover-btn = Generate Voiceover
copy-doc-generate-voiceover-tooltip = Synthesize voiceover audio from this Copy Doc
audio-synth-completed-notice = Generated voiceover at { $path }.
audio-synth-failed-notice = Voiceover synthesis failed: { $reason }
copy-doc-err-invalid-voiceover-request = Voiceover parameters are invalid for this Copy Doc.

# AI Video Generation (video_gen) UI
cmd-media-generate-video-title = Generate Video
video-gen-trigger-button = Generate Video
video-gen-drawer-title = Generate Video
video-gen-drawer-close = Close
video-gen-prompt-label = Prompt
video-gen-prompt-placeholder = Describe the video clip you want to generate…
video-gen-aspect-ratio-label = Aspect ratio
video-gen-aspect-ratio-placeholder = 16:9
video-gen-duration-label = Duration (s)
video-gen-duration-placeholder = 4
video-gen-seed-label = Seed
video-gen-seed-placeholder = 42
video-gen-reference-image-label = Reference image asset ID
video-gen-reference-image-placeholder = media-ref
video-gen-end-frame-label = End frame asset ID
video-gen-end-frame-placeholder = media-end
video-gen-track-id-label = Target track ID (optional)
video-gen-track-id-placeholder = track-v1
video-gen-timeline-start-label = Start position (ticks): { $ticks }
video-gen-place-on-timeline-label = Place on Timeline
video-gen-submit-button = Generate Video
video-gen-jobs-heading = Video generation jobs
video-gen-jobs-empty = No video generation jobs in this project yet.
video-gen-err-empty-prompt = Enter a prompt before generating a video.
video-gen-err-prompt-too-long = Prompt exceeds the 4096-byte maximum length.
video-gen-err-invalid-aspect-ratio = Aspect ratio must use positive W:H format (for example 16:9).
video-gen-err-invalid-duration = Duration must be a whole number of seconds between 1 and 60.
video-gen-err-invalid-seed = Seed must be a non-negative whole number.
video-gen-err-negative-start-ticks = Timeline start position cannot be negative.
video-gen-err-no-timed-deliverable = Select or create a timed Deliverable before placing a video clip on the Timeline.
video-gen-err-invalid-field = One or more optional identifiers are invalid.
video-gen-started-notice = Video generation job { $jobId } started.

# AI Image Inpaint & Magic Erase (inpaint_edit) Mask Overlay Mode
inpaint-mask-overlay-title = Mask Overlay Mode
inpaint-mask-tool-rect = Box
inpaint-mask-tool-brush = Brush
inpaint-mask-clear = Clear
inpaint-mask-erase = Erase
inpaint-mask-fill = Fill
inpaint-mask-cancel = Cancel
inpaint-mask-prompt-placeholder = Optional fill prompt (leave empty for Magic Erase)
inpaint-mask-hint = Drag over the image to mask a region. Press Escape to cancel without editing.
palette-cmd-inpaint-mask-overlay = Magic Erase / Generative Fill Mask Overlay
inpaint-mask-err-no-selected-layer = Select an unlocked Image Layer before opening Mask Overlay Mode.
inpaint-mask-err-layer-not-found = Target Image Layer was not found on the active page.
inpaint-mask-err-not-image-layer = Mask Overlay Mode only supports Image Layers.
inpaint-mask-err-layer-locked = Unlock this Image Layer before running Magic Erase or Generative Fill.
inpaint-mask-err-layer-hidden = Make this Image Layer visible before running Magic Erase or Generative Fill.
inpaint-mask-err-empty-mask = Draw at least one box or brush mask region before submitting.
inpaint-mask-err-prompt-too-long = Prompt exceeds the maximum allowed byte length.
inpaint-mask-err-invalid-request = Mask edit request failed validation bounds.

# Signing in to an agent (redesign A1)
chat-turn-signed-out = Not answered: nobody was signed in.

# Workbench window: top bar, side panes and command bar (redesign F1)
left-tab-project = Project
left-tab-media = Media
left-tab-brand = Brand
left-heading-outputs = Outputs
left-brand-empty = Brand kits will be here.
left-pane-hide = Hide the left pane
left-pane-show = Show the left pane
switcher-open-tooltip = Switch project, start one, or open a folder
stage-empty-button = New or open project
skills-open-tooltip = What the AI knows how to do
palette-scope-versions = Versions
palette-scope-projects = Projects
palette-scope-messages = Messages
palette-placeholder-projects = Find a project, or name a new one
palette-placeholder-filter = Filter
palette-token-scope-tooltip = Search everything
palette-token-pick-tooltip = Commands act on this first. Press to let it go.
palette-group-go-to = Go to
palette-group-go-back = Go back to a version
palette-group-start = Start or open
palette-group-ask = Ask your AI
palette-group-asked = You asked before
palette-group-chats = Other chats
palette-go-versions = Go back to how it was
palette-go-projects = Switch, start or open one
palette-go-messages = What you asked for
palette-new-project-named = New project “{ $name }”
palette-new-project-hint = Type its name first, or name it later
palette-open-folder-hint = Choose it, or type its path here
palette-write-again = Write it again
palette-picked-clip = Clip
palette-layer-hide = Hide
palette-layer-show = Show
palette-layer-lock = Lock
palette-layer-unlock = Unlock
palette-layer-forward = Bring forward
palette-layer-backward = Send backward
palette-clip-earlier = Move earlier
palette-clip-later = Move later
palette-clip-remove = Remove and close the gap
cmd-look-light = Switch to the light look
cmd-look-dark = Switch to the dark look

# Chat (redesign R1)
chat-list-tooltip = Past conversations
chat-list-search = Search conversations
chat-list-none = No conversation has these words in its name.
chat-list-empty = No conversations yet.
chat-list-more = { $count ->
    [one] 1 more. Search to find it.
   *[other] { $count } more. Search to find them.
}
chat-list-requests = { $count ->
    [one] 1 request
   *[other] { $count } requests
}
chat-list-nothing-sent = Nothing sent yet
chat-list-waits = Waiting for your answer
chat-rename = Rename
chat-rename-tooltip = Rename this conversation (F2)
chat-rename-hint = Automatic name
chat-rename-failed = Could not rename the conversation: { $reason }
cmd-chat-rename = Rename this conversation
chat-when-now = Just now
chat-when-minutes = { $count } min ago
chat-when-hours = { $count } h ago
chat-when-today = Today
chat-when-yesterday = Yesterday
chat-when-days = { $count } days ago
chat-when-date = { $day } { $month ->
    [jan] Jan
    [feb] Feb
    [mar] Mar
    [apr] Apr
    [may] May
    [jun] Jun
    [jul] Jul
    [aug] Aug
    [sep] Sep
    [oct] Oct
    [nov] Nov
   *[dec] Dec
}
chat-sending = Sending…
chat-steps-failed = { $count } failed
chat-steps-show = Show what the AI did
chat-steps-hide = Hide what the AI did
chat-turn-before = Before
chat-turn-before-tooltip = Go back to how it was before this request
chat-turn-after = After
chat-turn-after-tooltip = Go back to how it was after this request
chat-turn-after-now = This is how it is now
chat-skill-drop = Take this skill out of the message
skills-pick-tooltip = Use it in your next message

# R2: connecting an AI, requests that wait, and the start screen
ai-name-claude = Claude
ai-name-chatgpt = ChatGPT
ai-name-gemini = Gemini
ai-name-opencode = OpenCode
ai-account-claude = Your Claude account
ai-account-chatgpt = Your ChatGPT account
ai-account-gemini = Your Google account
ai-account-opencode = Free models, no account needed
ai-connect-claude = Connect your Claude account
ai-connect-chatgpt = Connect your ChatGPT account
ai-connect-gemini = Connect your Google account
ai-connect-opencode = Connect it, no account needed
ai-in-use = In use
ai-connected = Connected
ai-on-this-computer = On this computer
ai-menu-heading = Who answers
ai-menu-tooltip = Choose which AI answers
ai-menu-none = Connect an AI
connect-pick-title = Which AI do you use?
connect-pick-title-waiting = Which AI should do this?
connect-pick-about = Zonda works with the account you already have.
connect-pick-about-long = Zonda works with the account you already have. Tell it what to make, and it does the work here.
connect-skip = Skip for now
connect-back = Back
connect-title = Connecting { $name }
connect-title-done = All set
connect-title-not-ready = { $name } isn’t ready yet
connect-title-not-signed-in = You aren’t signed in to { $name } yet
connect-step-ready = Get { $name } ready
connect-step-ready-about = Only needed once
connect-step-sign-in = Sign in
connect-step-sign-in-browser = A page opens in your browser. Finish there and this carries on by itself.
connect-step-sign-in-terminal = Open a terminal, run this command and sign in there. This carries on by itself.
connect-step-sign-in-elsewhere = Sign in to { $name } in its own program. This carries on by itself.
connect-step-sign-in-key = Set up your API key in { $name } itself; Zonda never asks for it. This carries on by itself.
connect-step-connected = { $name } is connected
connect-open-again = Open the page again
connect-cancel = Cancel
connect-copy = Copy
connect-copied = Copied
connect-other-ways = Another way to sign in
connect-try-again = Try again
connect-choose-another = Choose another
connect-details = Details
connect-problem-offline = This computer isn’t connected to the internet.
connect-problem-download = The download stopped before it finished.
connect-problem-node = This needs Node.js. Install it from nodejs.org, then try again.
connect-problem-start = { $name } stopped before it answered.
connect-problem-late = Nobody finished signing in, so Zonda stopped waiting.
connect-problem-refused = The sign-in didn’t go through.
connect-problem-lost = Zonda was interrupted. Nothing is lost.
connect-signed-out-title = { $name } signed out
connect-signed-out-about = Sign in to carry on where you left off.
connect-sign-in = Sign in
connect-use-another = Use another AI
chat-waiting-about = Waits here until an AI is connected.
chat-waiting-next = Sent as soon as the AI is free.
chat-waiting-remove = Remove
start-title = What are you making?
start-bar-placeholder = Describe what you want to make
start-carousel = Carousel
start-carousel-about = Pages people swipe
start-poster = Poster
start-poster-about = One still image
start-reel = Reel
start-reel-about = Vertical video
start-wide = Wide video
start-wide-about = For YouTube and web
start-page-name = Page { $number }
start-using = Using { $name }. Type what you want in the bar above and it makes it.
start-change = Change
start-no-ai = No AI connected. You can make everything by hand.
start-connect-one = Connect one
start-open-folder = Open a folder
start-continue = Continue { $name }
palette-ask-make = Make it for me
