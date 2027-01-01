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
switcher-outputs-count = { $count ->
    [one] 1 output
   *[other] { $count } outputs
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
switcher-all-projects = All projects…
switcher-new-project-menu = New project…
switcher-open-folder-menu = Open a folder…
switcher-needs-approval = Needs approval
switcher-menu-label = Projects menu
switcher-project-more = Project options for { $name }
switcher-project-more-tooltip = Project options
switcher-project-archive = Archive
switcher-project-unarchive = Unarchive
switcher-project-archived-badge = Archived
switcher-archived-toggle = Archived ({ $count })
switcher-archived-toggle-tooltip = Show or hide archived projects
switcher-archived-heading = Archived
switcher-archive-failed = Could not update project archive state: { $reason }
palette-archived-toggle-show = Show archived ({ $count })
palette-archived-toggle-hide = Hide archived ({ $count })

# Scratch projects (#190)
scratch-start-without-project = Start without a project
scratch-start-without-project-hint = Try an idea now and decide later whether to keep it
scratch-temporary-badge = Temporary
scratch-keep-button = Keep project…
scratch-keep-button-tooltip = Name this temporary project and move it to your Projects folder
scratch-default-title = Untitled
scratch-leave-title = Keep this project?
scratch-keep-only-title = Keep project
scratch-holds-summary = This temporary project has { $items }.
scratch-holds-deliverables = { $count ->
    [one] 1 deliverable
   *[other] { $count } deliverables
}
scratch-holds-chats = { $count ->
    [one] 1 chat
   *[other] { $count } chats
}
scratch-holds-media = { $count ->
    [one] 1 media file
   *[other] { $count } media files
}
scratch-holds-copy-docs = { $count ->
    [one] 1 copy doc
   *[other] { $count } copy docs
}
scratch-holds-other-edits = unsaved changes
scratch-list-two = { $a } and { $b }
scratch-list-pair = { $a }, { $b }
scratch-agent-working-note = An agent is currently working. Keeping moves the folder once its turn ends; discarding stops it immediately.
scratch-agent-working-keep-only-note = An agent is currently working. The project becomes permanent now and its folder will move once its turn ends.
scratch-name-label = Project name
scratch-name-placeholder = Project name…
scratch-action-keep = Keep
scratch-action-discard = Discard
scratch-action-decide-later = Decide later
scratch-action-cancel = Cancel
scratch-err-empty-name = Enter a project name to keep it.
scratch-keep-failed = Could not keep project: { $reason }
scratch-discard-failed = Could not discard project: { $reason }
scratch-create-failed = Could not start temporary project: { $reason }

# Workspace stage (U1 shell readiness)
stage-project-path-label = WORKSPACE PATH
stage-mirror-heading = READ-ONLY MIRROR
stage-deliverables-count = { $count ->
    [one] 1 output
   *[other] { $count } outputs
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
cmd-category-locale = Language
cmd-project-create-title = New Project
cmd-project-switch-title = Switch project
cmd-project-switch-item = Switch Project: { $title }
cmd-edit-undo-title = Undo
cmd-edit-redo-title = Redo
cmd-locale-switch-title = Switch language: { $name } ({ $tag })
cmd-arg-project-name = Project name
cmd-arg-project-path = Project path
palette-undo-failed = Could not undo: { $reason }
palette-redo-failed = Could not redo: { $reason }
palette-commands-failed = Could not load commands: { $reason }
palette-command-unsupported = Command "{ $id }" is not supported by this version of Zonda. Update Zonda or choose another command.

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
timeline-track-text = Text
timeline-track-shapes = Shapes
timeline-action-split = Split
timeline-action-split-tooltip = Split selected clip at exact playhead tick
timeline-action-trim-in = Trim the start
timeline-action-trim-in-tooltip = Trim selected clip start in exact timeline ticks
timeline-action-trim-out = Trim the end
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
timeline-text-add = Add text
timeline-text-add-tip = Put a title on the picture where the playhead is
timed-text-name = Title
timed-text-new-words = Your title
timeline-clip-tooltip = Select clip { $name } ({ $start } · { $duration })
timeline-scrub-tooltip = Drag to scrub
deliverable-kind-timed = Timed
deliverable-kind-static = Static
deliverable-switch-tooltip = Switch to { $name }

# Brand Kits & Platform Presets (U3d)
cmd-category-brand-kit = Brand Kit
cmd-category-platform-preset = Size
cmd-brand-kit-apply-title = Apply Brand Kit
cmd-brand-kit-apply-item = Apply Brand Kit: { $name }
cmd-platform-preset-apply-title = Change the size
cmd-platform-preset-apply-item = Change the size to { $name }
cmd-arg-brand-kit-id = Brand Kit ID
cmd-arg-brand-kit-name = Brand Kit name
cmd-arg-preset-id = Platform Preset ID
cmd-arg-preset-name = Platform Preset name
cmd-arg-preset-dimensions = Canvas dimensions
cmd-arg-composition-id = Composition ID

brand-presets-brand-kits-heading = Brand kits
brand-presets-platform-presets-heading = Sizes
brand-presets-active-badge = Active
brand-presets-reload = Reload
brand-presets-reload-tooltip = Read the list of sizes again
brand-presets-no-project = Open a project to choose its size.
brand-presets-no-composition = Nothing to size yet. Ask your AI for a post, a story or a video.
brand-presets-empty-kits = No brand kits found.
brand-presets-empty-presets = No sizes found.
brand-presets-dimensions-label = { $width } × { $height }
brand-kit-apply-tooltip = Apply { $name }
platform-preset-apply-tooltip = Make it { $name } ({ $width } × { $height })
brand-kit-apply-failed = Could not apply Brand Kit: { $reason }
platform-preset-apply-failed = Could not change the size: { $reason }
plugins-fetch-failed = Could not load plugins: { $reason }
file-watch-limited = The system lets Zonda watch no more folders. Changed media still show up by themselves. After you change plugins or skills, reload them by hand.

# Time Travel Snapshot Drawer & Command Palette integration (U5d)
cmd-category-history = Versions
cmd-snapshot-open-title = All versions
cmd-snapshot-create-title = Save a version
cmd-snapshot-restore-title = Go back to a version
cmd-arg-snapshot-label = Name of the version
cmd-arg-snapshot-id = ID of the version
time-travel-trigger-tooltip = Saved versions ({ $shortcut } for all)
time-travel-drawer-title = Versions
time-travel-close-label = Close
time-travel-label-placeholder = Name this version…
time-travel-create-btn = Save
time-travel-default-label = Version of { $when }
time-travel-filter-all = All ({ $count })
time-travel-filter-named = Yours ({ $count })
time-travel-filter-auto = Your AI ({ $count })
time-travel-kind-named = You
time-travel-kind-auto = Your AI
time-travel-restore-tooltip = Go back to this version. You can undo it.
time-travel-restoring = Going back…
time-travel-empty = No versions yet. Save one, or ask your AI for a change.
time-travel-created-notice = Saved: { $label }
time-travel-restored-notice = You are back at: { $label }
time-travel-fetch-failed = Could not load the versions: { $reason }
time-travel-create-failed = Could not save this version: { $reason }
time-travel-restore-failed = Could not go back: { $reason }
time-travel-invalid-label = This name does not work: { $reason }
time-travel-err-label-control = It has characters that cannot be shown.
time-travel-err-label-empty = It is empty.
time-travel-err-label-too-long = It is too long.
time-travel-err-no-active-project = No active project selected.
time-travel-err-agent-running = Your AI is working. Wait for it to finish, or stop it first.
time-travel-err-unsaved-copy-doc = The text posted with this has changes that are not saved. Save or revert them first.
time-travel-err-id-bounds = This version has no valid ID.
time-travel-err-id-traversal = This version has an ID that points outside the project.
time-travel-err-id-charset = This version has an ID with characters that are not allowed.
time-travel-show-more = Show more ({ $count } remaining)
copy-doc-empty-hint = No caption yet. Press New to write one, or ask your AI.

# Viewport Safe-Zone Overlay Guides (U4e)
cmd-category-view = View
cmd-view-toggle-safe-zones-title = Show or hide safe zones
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
export-deliverables-heading = What do you want to save?
export-select-all = Pick all
export-no-deliverables = There is nothing to export yet. Make a page or a video first.
export-no-project = Open or make a project first.
export-profile-heading = File type
export-profile-mp4-label = MP4
export-profile-mp4-desc = Plays everywhere. H.264 picture, AAC sound at 48 kHz.
export-profile-png-label = PNG
export-profile-png-desc = Exact colours and sharp text. Can be see-through. Larger files.
export-profile-jpg-label = JPG
export-profile-jpg-desc = Small files for photos, accepted everywhere.
export-profile-webp-label = WebP
export-profile-webp-desc = Smallest files, for websites.
export-profile-pdf-label = PDF
export-profile-pdf-desc = One document with all pages, ready to share or print.
export-start-button = Pick something to export
export-start-selected-button = Export { $count } things
export-jobs-heading = Your files
export-jobs-empty = What you export shows here.
export-state-queued = Waiting
export-state-running = Working
export-state-completed = Done
export-state-failed = Didn’t work
export-state-cancelled = Cancelled
export-job-progress-frames = { $percent }% · frame { $current } of { $total }
export-job-progress-images = { $percent }% · image { $current } of { $total }
export-cancel-button = Cancel
export-reveal-button = Show in folder
export-reveal-ready = Your file is { $path } in the project’s folder
export-reveal-ready-elsewhere = Your file is { $path }
export-place = Saved in
export-place-own = The project’s folder
export-place-use-own = Use the project’s folder
export-why-no-folder = The folder for exports isn’t there any more, or it is a link. Choose another one.
export-reveal-failed = The folder could not be opened: { $reason }
export-action-failed = The export did not work. { $reason }

# Interactive Canvas Layer Selection, Move & Scale (U4b)
canvas-selection-bounds-label = Selected layer bounds
canvas-handle-top-left-label = Scale top-left corner
canvas-handle-top-right-label = Scale top-right corner
canvas-handle-bottom-left-label = Scale bottom-left corner
canvas-handle-bottom-right-label = Scale bottom-right corner
canvas-handle-left-label = Change the width at the left side
canvas-handle-right-label = Change the width at the right side
canvas-handle-top-label = Change the height at the top
canvas-handle-bottom-label = Change the height at the bottom
canvas-handle-text-left-label = Change the text width at the left side
canvas-handle-text-right-label = Change the text width at the right side
canvas-handle-corner-tooltip = Drag to resize. Hold Shift to change the proportions. With the keyboard: arrow keys for 1 pixel, Shift+arrow keys for 10.
canvas-handle-side-tooltip = Drag to stretch. With the keyboard: arrow keys for 1 pixel, Shift+arrow keys for 10.
canvas-handle-text-tooltip = Drag to wrap the words at another width. With the keyboard: arrow keys for 1 pixel, Shift+arrow keys for 10.
canvas-tx-wrap-text = Change text width
canvas-text-width-readout = Layer { $name } · Width { $width } px
canvas-tx-move-layer = Move layer
canvas-tx-scale-layer = Scale layer
canvas-selection-readout = Layer { $name } · X { $x } · Y { $y } · Scale { $scaleX }% × { $scaleY }%
canvas-clip-bounds-label = Selected clip
canvas-clip-readout = { $name } · X { $x } · Y { $y } · Scale { $scaleX }% × { $scaleY }%
canvas-tx-move-clip = Move clip on the picture
canvas-tx-scale-clip = Resize clip
canvas-rotate-label = Rotate
canvas-rotate-tooltip = Drag around to rotate. Hold Shift for steps of { $step }°. With the keyboard: arrow keys for 1°, Shift+arrow keys for { $step }°.
canvas-tx-rotate-layer = Rotate layer
canvas-tx-rotate-clip = Rotate clip

# Left Sidebar Deliverables management (U3a)
deliverables-rename-button = Rename
deliverables-rename-placeholder = New name…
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
chat-turn-status-failed = That didn't work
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
chat-send-tooltip = Send (Enter)
chat-cancel = Cancel
chat-cancel-tooltip = Stop the AI
chat-queue = Queue
chat-queue-tooltip = Send when the AI is done (Enter)
chat-steer = Steer
chat-steer-tooltip = Stop the AI and send this now (Mod+Enter)
chat-action-failed = Chat request failed: { $reason }
chat-turn-interrupted = This reply stopped before it finished.
chat-unreadable-notice = { $count ->
    [one] 1 conversation could not be loaded: { $names }. Its file was left as it is.
   *[other] { $count } conversations could not be loaded: { $names }. Their files were left as they are.
}
chat-permission-question = Allow { $agent } to do this?
chat-permission-unnamed-action = Use a tool it did not describe.
chat-permission-allow-once = Allow once
chat-permission-allow-once-tooltip = Let the AI do this one time
chat-permission-allow-always = Always allow
chat-permission-allow-always-tooltip = Let the AI do this and similar things without asking again
chat-permission-reject-once = Deny
chat-permission-reject-once-tooltip = Do not let the AI do this
chat-permission-reject-always = Always deny
chat-permission-reject-always-tooltip = Do not let the AI do this, and stop it asking again
chat-permission-other-thread = { $agent } is waiting for your answer in “{ $name }”.
chat-permission-review-button = Show it

# Left Sidebar Hierarchical Layer Tree (U3b)
layers-kind-image = Image
layers-kind-text = Text
layers-kind-image-label = Image layer
layers-kind-text-label = Text layer
layers-empty-no-composition = What your output is made of shows up here.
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
layers-move-up-tooltip = Move { $name } to the front by one, Alt+Up
layers-move-down-label = Move layer down
layers-move-down-tooltip = Move { $name } to the back by one, Alt+Down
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
copy-doc-editor-heading = Caption
copy-doc-deliverable-label = Posted with { $name }
copy-doc-no-deliverable = Nothing to post yet. The caption goes with a post, a story or a video.
copy-doc-new-btn = New
copy-doc-new-tooltip = Write another caption for this
copy-doc-default-title = Caption { $index }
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
copy-doc-external-update-notice = This text was changed somewhere else. Reload to see it and discard your draft.
copy-doc-reload-external-btn = Reload
copy-doc-recoverable-heading = Unsaved drafts to recover
copy-doc-recoverable-hint = Copy the text to keep it, or discard it. A draft from another project comes back when you open that project.
copy-doc-recoverable-source = { $title } ({ $path }) in { $project }
copy-doc-recoverable-copy-btn = Copy text
copy-doc-recoverable-discard-btn = Discard draft
copy-doc-recoverable-copy-failed = Could not copy the draft. Try again, or select the text and copy it.
copy-doc-save-refused-other-project = Not saved: “{ $project }” was no longer the open project. Your text is kept as an unsaved draft there. Open “{ $project }” to save it.
copy-doc-close-warning-title = Unsaved text will be lost
copy-doc-close-warning-body = { $count ->
    [one] You have { $count } unsaved draft that could not be saved for recovery. If you close Zonda now, it will be lost.
   *[other] You have { $count } unsaved drafts that could not be saved for recovery. If you close Zonda now, they will be lost.
}
copy-doc-close-warning-projects = { $count ->
    [one] Project: { $projects }
   *[other] Projects: { $projects }
}
copy-doc-close-warning-go-back-btn = Go back
copy-doc-close-warning-discard-btn = Discard and close
copy-doc-editor-placeholder = Write the words that go with it…
copy-doc-editor-aria-label = Caption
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
copy-doc-tx-update = Edit caption
copy-doc-tx-create = New caption
copy-doc-template-failed = Could not insert copy template: { $reason }
copy-doc-err-no-active-doc = Choose a caption first.
copy-doc-err-content-too-large = The caption is too long (over 512 KiB).
copy-doc-err-content-nul = The caption has characters that cannot be saved.
copy-doc-err-invalid-content = The caption cannot be saved as it is.
copy-doc-err-invalid-tx = The caption could not be saved.
copy-doc-err-invalid-deliverable = The caption belongs to something with an invalid name.
copy-doc-err-deliverable-not-found = What this caption belongs to is not in the project any more.
copy-doc-err-invalid-language = The language of the caption is not valid.
copy-doc-err-path-allocation-failed = No free file name was found in docs/ for the caption.
copy-doc-err-invalid-project = The open project folder is not valid.
copy-doc-err-invalid-template = The chosen template is not valid.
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
media-kind-animation = Animation
media-animation-source = Rendered from { $path }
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
media-import-undrawn-notice = Imported { $name }. Not drawn: { $parts }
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
media-hover-preview-mute = Mute preview audio
media-hover-preview-unmute = Unmute preview audio
media-hover-preview-no-audio = No audio track
media-hover-preview-label = Preview of { $name }
media-search-placeholder = Search media…
media-search-clear = Clear search
media-search-empty = No matching media found.
media-section-yours = Yours
media-section-library = Library
media-library-row-templates = Templates
media-library-row-photos = Photos
media-library-row-clips = Clips
media-library-row-sounds = Sounds
media-library-row-stickers = Stickers
media-library-kind-template = Template
media-library-kind-photo = Photo
media-library-kind-clip = Clip
media-library-kind-sound = Sound
media-library-kind-sticker = Sticker
media-template-title = Add your clips
media-template-subtitle = Pick videos and photos to fill this template. Zonda cuts them to the beat.
media-template-places = { $count ->
    [one] 1 place
   *[other] { $count } places
}
media-template-pick = Choose videos and photos
media-template-applying = Creating reel…
media-template-cancel = Cancel
media-template-listen = Listen
media-template-close = Close
media-template-tx-apply = Apply template { $name }
media-template-applied-notice = Created { $name }
media-template-err-apply = Could not create reel: { $reason }
media-template-texts-heading = Text
media-template-texts-hint = Optional. Skipped fields keep their example text.
media-template-text-shrunk = Shrunk to fit ({ $count }/{ $max })
media-template-text-overflow = Too long ({ $count }/{ $max }) — shrunk, may still wrap or overflow
media-template-preview-badge = Live preview
export-example-text-badge = Example text
export-example-text-note = Still uses example text: { $names }
export-example-text-warning = Exporting with example text left ({ $names }). You can edit it anytime and export again.
media-library-preview-coming = Getting the preview…
media-library-about = About this item
media-library-about-author = Author
media-library-about-source = Source
media-library-about-licence = Licence
media-library-about-licence-page = Licence page
media-library-about-checked = Date checked
media-library-about-close = Close
media-library-adding = Adding…
media-library-added-notice = Added { $name }
media-library-needs-internet = Needs internet.
media-library-err-hash = The downloaded file did not match its expected checksum, so nothing was changed.
media-library-err-oversized = The library file was larger than allowed, so nothing was changed.
media-library-err-malformed-index = The library catalogue could not be read, so the previous list was kept.
media-library-err-redirect = The library server redirected the request, which is not allowed.
media-library-err-connection = Could not reach the library right now.
media-library-err-unavailable = That library item isn't available right now. Try again later or choose another item.
media-library-offline-badge = Offline
media-library-tx-add = Add { $name }

# Left Sidebar Configurable Skills Panel & Reload Plugins/Skills (U3e)
cmd-category-plugins = Plugins
cmd-plugins-reload-title = Look for new plugins and skills
skills-panel-heading = Skills
skills-reload-btn = Reload
skills-reloading-btn = Reloading…
skills-reload-tooltip = Reload skills from disk
skills-scope-global = All projects
skills-scope-project = This project
skills-scope-global-tooltip = Save these switches for all projects
skills-scope-project-tooltip = Save these switches for this project only
skills-source-builtin = Built-in
skills-source-global = Yours
skills-source-project = This project’s own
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
transcript-lang-badge = In { $lang }
transcript-playhead-label = Now
transcript-selector-label = Transcripts
transcript-empty-static-title = Stills have no words to cut
transcript-empty-static-body = Open a video to see what is said in it.
transcript-empty-none-title = No words yet
transcript-empty-none-body = Ask the AI to transcribe this video. Then you can cut it by its words.
transcript-selection-hint = Press a word to go there and pick it
transcript-selection-summary = { $count ->
    [one] 1 word, { $time }: “{ $words }”
   *[other] { $count } words, { $time }: “{ $words }”
}
transcript-btn-cut = Cut these words
transcript-btn-cut-pending = Cutting…
transcript-word-seek-tooltip = Go to { $time }
transcript-truncated-notice = Showing first { $shown } of { $total } words
transcript-cut-tx-label = Cut { $count ->
    [one] 1 word
   *[other] { $count } words
}
transcript-cut-applied-notice = Cut. Undo brings the words back.
transcript-cut-failed = The words could not be cut: { $reason }
transcript-err-comp-not-found = { $id } is not in this project any more.
transcript-err-comp-not-timed = { $id } is a still, so there is nothing to cut.
transcript-err-not-found = The transcript { $id } is not in this project any more.
transcript-err-doc-not-loaded = The words of { $id } are still loading.
transcript-err-no-selection = Pick at least one word first.
transcript-err-word-out-of-range = Word { $index } does not exist: there are { $count }.
transcript-err-cannot-delete-all = You can’t cut all { $count } words. Leave at least one.
transcript-err-no-removable-ranges = These words fill the whole film, so there is nothing to cut.
transcript-err-exceeds-duration = The words go on after the film ends.
transcript-err-trimmed-or-retimed = The start of this clip is trimmed, these words are trimmed away, or it plays at another speed. Such words can’t be cut here.
transcript-err-shared-across-compositions = The transcript { $transcript } is also used in { $other }, which a cut would break.
transcript-err-protocol = The cut could not be made: { $reason }
transcript-err-stale-project = Another project was opened before the cut was made.

# Top bar history entry and dismissible error banner
history-open-button = Versions
error-banner-dismiss = Dismiss

# Issue #111 chat composer, attachments, media/copy-doc controls, and transcript find
chat-attach-button = Attach
chat-attach-tooltip = Attach files or project media
chat-attach-browse = Browse files…
chat-attach-project-media = Pictures, videos and sounds
chat-attach-project-docs = Captions
chat-attach-empty-project = This project has no pictures, videos, sounds or captions yet.
chat-attach-search-placeholder = Search this project…
chat-attach-chip-copy-doc = Caption
chat-attach-remove-tooltip = Remove attachment
chat-attach-drop-hint = Drop files here to attach
# On the chip of a pasted image, and in brackets in the words that refer to it.
chat-image-label = Image { $number }
chat-paste-no-project = Open a project before pasting images.
chat-paste-too-many-attachments = You can attach up to { $max } files at a time.
chat-paste-image-too-large = That image is still too large to attach after resizing.
chat-paste-image-invalid = Could not read the pasted image.
chat-paste-image-save-failed = Could not save the pasted image to this project.
chat-paste-files-invalid = Could not attach the pasted files.
chat-recap-notice = { $agent } can't reopen this chat. Your next message will include a summary of it.
chat-model-label = Model
chat-model-tooltip = Choose the model for this conversation
chat-effort-label = Effort
chat-effort-tooltip = Choose how much thought the model spends
chat-mode-label = Mode
chat-mode-tooltip = Choose whether the AI asks before it does something
chat-mode-fallback-ask = Ask first
chat-mode-fallback-auto-approve = Auto-approve
media-browse-button = Browse…
copy-doc-preview-btn = Preview
copy-doc-edit-btn = Edit
copy-doc-preview-tooltip = See it the way it reads
copy-doc-edit-tooltip = Go back to writing
copy-doc-preview-aria-label = How the caption reads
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
updater-unsaved-copy-doc = Save or discard what you changed in the caption, then restart to update.
updater-notice-label = v{ $version } available
updater-notice-open = View release
updater-notice-open-tooltip = Open the GitHub release page for Zonda v{ $version }
updater-notice-dismiss = Dismiss update notice for v{ $version }

# W0-6 Selection-driven Inspector & W0-7 Canvas Zoom / Pan
inspector-layer-locked-hint = Unlock this layer to change it.
inspector-reset-btn = Reset
inspector-transform-heading = Position and size
inspector-pos-x-label = Across
inspector-pos-y-label = Down
inspector-scale-label = Size
inspector-rotation-label = Turn
inspector-opacity-label = Opacity
inspector-text-heading = Typography
inspector-font-family-label = Font
inspector-font-size-label = Text size
inspector-color-label = Color
inspector-language-label = Language
inspector-media-heading = Source media
inspector-media-id-label = Picture
inspector-dimensions-label = Size
inspector-timing-heading = Timing
inspector-animation-heading = Animation
inspector-animation-hint = Made from a file in this project. Ask the AI to change it, or edit the file, then render it again.
inspector-animation-render = Render again
inspector-animation-rendering = Rendering…
inspector-animation-show = Show the file
inspector-animation-show-failed = The file of this animation could not be shown. It may have been moved or deleted.
inspector-clip-in-label = Starts at
inspector-clip-duration-label = Lasts
inspector-clip-source-in-label = Starts in the file at
inspector-clip-rate-label = Speed
inspector-audio-readonly-hint = Sound is changed on the timeline, or by asking your AI.
inspector-page-label = Page
inspector-background-label = Background
inspector-select-layer-hint = Pick something on the canvas to change it.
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
turn-receipt-compare-tooltip = See before and after side by side
turn-receipt-undo = Before
turn-receipt-undo-tooltip = Go back to how it was before this request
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
    [one] 1 caption
   *[other] { $count } captions
}
turn-receipt-summary-generic = Project updated
turn-receipt-undo-success = Back to how it was before this request
turn-receipt-undo-failed = Could not go back: { $reason }
turn-receipt-err-no-snapshot = No version was kept from before this request.
viewport-compare-before = Before
viewport-compare-after = After
viewport-compare-split = Split
viewport-compare-toggle-btn = Before / After
viewport-compare-toggle-tooltip = Cycle Split, Before, and After comparison views (B)
viewport-compare-exit-btn = Exit compare
viewport-compare-loading = Drawing both versions…
viewport-compare-error = Could not compare: { $reason }

# Dynamic scaling text safe-margin & overflow warning overlays (B2 / #143)
canvas-text-safe-margin-label = Text safe margin
canvas-text-overflow-warning-label = Text overflow warning
canvas-text-overflow-badge = Overflow +{ $dx }×{ $dy } px
inspector-text-overflow-badge = Text does not fit
inspector-text-overflow-detail = Sticks out by { $dx } × { $dy } px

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
external-mcp-edit-heading = Editing External MCP Server: { $name }
external-mcp-save-btn = Save changes
external-mcp-cancel-edit-btn = Cancel
external-mcp-secret-add-btn = Add header / env
external-mcp-secret-kept-placeholder = Leave blank to keep saved value
external-mcp-secret-remove-btn = Remove
external-mcp-err-name-required = Enter a server name.
external-mcp-err-endpoint-required = Enter a server URL or executable command.
external-mcp-err-duplicate-secret-key = Duplicate header or environment variable name: { $key }

layers-kind-shape = Shape
layers-kind-shape-label = Shape layer
layers-toolbar-add-shape = + Shape
layers-tx-insert-shape = Insert shape layer
inspector-shape-heading = Shape
inspector-shape-geometry-label = Shape
inspector-shape-geom-rect = Rectangle
inspector-shape-geom-ellipse = Ellipse
inspector-shape-geom-line = Line
inspector-shape-fill-label = Fill
inspector-shape-fill-none = None
inspector-shape-fill-solid = Solid
inspector-shape-fill-gradient = Gradient
inspector-shape-gradient-angle-label = Direction
inspector-shape-var-bound-label = Brand color
inspector-shape-stroke-label = Outline
inspector-shape-stroke-none = Off
inspector-shape-stroke-clear = Clear
inspector-shape-stroke-add = Add
inspector-shape-stroke-width-label = Outline width
inspector-shape-corner-radius-label = Round corners
inspector-tx-shape-fill = Update shape fill
inspector-tx-shape-stroke = Update shape stroke
inspector-tx-shape-corner-radius = Update shape corner radius
cmd-shape-insert-rect-title = Insert Rectangle Shape
cmd-shape-insert-rounded-rect-title = Insert Rounded Card Shape
cmd-shape-insert-ellipse-title = Insert Ellipse Shape
cmd-shape-insert-line-title = Insert Line Shape

providers-open-button = AI services
providers-keys-heading = Saved keys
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
media-gen-busy-button = Generating…
media-gen-no-reason = the generator gave no reason

# AI Background Removal & Cutout (matte_segment)
cmd-category-layer = Layer
cmd-layer-remove-background-title = Remove Background
inspector-remove-background-button = Remove Background
matte-segment-setup-hint = Add a plugin that removes backgrounds to use this.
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
image-gen-place-no-page-hint = No page is open to place it on. The image is added to Media only.
image-gen-submit-button = Generate Image
image-gen-setup-hint-title = No image generator configured
image-gen-setup-hint-body = Add an image generator to your plugins folder, then save its key in Settings, under Advanced.
image-gen-open-providers-button = Open Settings
image-gen-started-notice = Image generation started. Watch progress in Media Jobs.
image-gen-running-notice = Generating the image… { $percent }%
image-gen-succeeded-notice = Image generated. Find it in Media.
image-gen-failed-notice = Image generation failed: { $reason }
image-gen-cancelled-notice = Image generation cancelled.
image-gen-err-empty-prompt = Enter a prompt before generating an image.
image-gen-err-prompt-too-long = Prompt exceeds the maximum supported length.
image-gen-err-negative-prompt-too-long = Negative prompt exceeds the maximum supported length.
image-gen-err-invalid-request = Check your prompt, aspect ratio, and target selection before generating.
image-gen-err-no-tool = Configure an image generator before generating an image.
image-gen-palette-subtitle-ready = Describe a picture and AI makes it
image-gen-palette-subtitle-setup = Set one up in Settings

# AI Voiceover & TTS (audio_synth)
cmd-category-media = Media
cmd-audio-synth-generate-title = Generate Voiceover
copy-doc-generate-voiceover-btn = Generate Voiceover
copy-doc-generate-voiceover-tooltip = Have this text read aloud, as sound for a video
audio-synth-completed-notice = Generated voiceover at { $path }.
audio-synth-failed-notice = Voiceover synthesis failed: { $reason }
copy-doc-err-invalid-voiceover-request = This text cannot be read aloud as it is.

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
video-gen-running-notice = Generating the video… { $percent }%
video-gen-succeeded-notice = Video generated. Find it in Media.
video-gen-failed-notice = Video generation failed: { $reason }
video-gen-cancelled-notice = Video generation cancelled.

# AI Image Inpaint & Magic Erase (inpaint_edit) Mask Overlay Mode
inpaint-mask-overlay-title = Mark what should change
inpaint-mask-tool-rect = Box
inpaint-mask-tool-brush = Brush
inpaint-mask-clear = Start over
inpaint-mask-erase = Remove it
inpaint-mask-fill = Replace it
inpaint-mask-cancel = Cancel
inpaint-mask-prompt-placeholder = What should be there instead?
inpaint-mask-hint = Drag over what should go. Then remove it, or say what comes in its place.
palette-cmd-inpaint-mask-overlay = Erase or replace part of a picture
inpaint-mask-err-no-selected-layer = Pick a picture that isn’t locked first.
inpaint-mask-err-layer-not-found = That picture is not on this page any more.
inpaint-mask-err-not-image-layer = This works on pictures only.
inpaint-mask-err-layer-locked = The picture is locked. Unlock it first.
inpaint-mask-err-layer-hidden = The picture is hidden. Show it first.
inpaint-mask-err-empty-mask = Mark something on the picture first.
inpaint-mask-err-prompt-too-long = That text is too long.
inpaint-mask-err-invalid-request = This can’t be done as marked. Start over and mark it again.

# Signing in to an agent (redesign A1)
chat-turn-signed-out = Not answered: the AI was signed out. Choose an AI under the message box, and ask again.
chat-turn-signed-out-now = Not answered: you are signed out of { $ai }. Sign in to { $ai } below to go on.
chat-turn-signed-out-other = Not answered: { $ai } was signed out. To use { $ai } again, choose it under the message box.
chat-turn-signed-out-before = Not answered: { $ai } was signed out then.
chat-problem-lost = Zonda was interrupted. Nothing is lost: please try again.
problem-connection-lost = Zonda was interrupted. Please try again.

# Workbench window: top bar, side panes and command bar (redesign F1)
left-tab-project = Project
left-tab-media = Media
left-tab-brand = Brand
left-heading-outputs = Outputs
left-pane-hide = Hide the left pane
left-pane-show = Show the left pane
right-pane-hide = Hide the right pane
right-pane-show = Show the right pane
rail-left-label = Left activity rail
rail-right-label = Right activity rail
rail-view-tooltip = { $name } ({ $shortcut })
rail-view-hide-tooltip = Hide { $name } ({ $shortcut })
rail-reset-layout = Reset rail layout
rail-reset-layout-subtitle = Restore default left and right activity rails
rail-drop-zone-label = Drop here to dock on this side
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

# R3: the left pane, Project and Media.
outputs-new = New
outputs-new-tooltip = Make something new
outputs-empty = What do you want to make? It will be listed here.
outputs-new-carousel = Carousel
outputs-new-poster = Poster
outputs-new-reel = Reel
outputs-new-wide = Wide video
outputs-about-carousel = Pages people swipe
outputs-about-poster = One still image
outputs-about-reel = Vertical video
outputs-about-wide = For YouTube and web
outputs-tx-new-carousel = New carousel
outputs-tx-new-poster = New poster
outputs-tx-new-reel = New reel
outputs-tx-new-wide = New wide video
outputs-page-word = Page
outputs-kind-carousel = Carousel
outputs-kind-poster = Poster
outputs-kind-reel = Reel
outputs-kind-video = Video
outputs-long-carousel = { $count ->
    [one] Carousel, 1 page
   *[other] Carousel, { $count } pages
}
outputs-long-reel = { $count ->
    [one] Reel, 1 second
   *[other] Reel, { $count } seconds
}
outputs-long-video = { $count ->
    [one] Video, 1 second
   *[other] Video, { $count } seconds
}
outputs-more = What to do with { $name }
outputs-more-tooltip = Rename, duplicate or delete
outputs-rename-help = Enter keeps the new name, Escape the old one
outputs-duplicate = Duplicate
outputs-delete = Delete
outputs-copy-name = { $name } copy
outputs-tx-duplicate = Duplicate { $name }
outputs-tx-delete = Delete { $name }
layers-caption-words = { $count ->
    [one] { $count } word
   *[other] { $count } words
}
media-heading = In this project
media-import-short = Import
media-working = Working…
media-more = More ways to get media
media-generate-picture = Generate a picture…
media-generate-video = Generate a video…
media-set-up-video = Set up video generation…
media-type-path = Type the path of a file…
media-type-folder = Type the folder of missing files…
media-empty = Pictures, videos, sounds and fonts that you import show up here, ready to go into your outputs. Your own files stay as they are.
media-empty-import = Import files…
media-cant-find-why = They were moved, renamed or deleted. Choose the folder they are in now.
media-find-button = Find them…
media-find-folder-title = Folder with the missing files
media-find-one-title = Where is this file now?
media-picture-coming = Its picture is on its way
media-tx-add = Add { $name }
media-add-failed = This could not be added: { $reason }
media-cant-no-output = Make an output first
media-cant-reading = Reading it…
media-cant-unreadable = Can't be read
media-cant-needs-reel = Goes in a reel
media-cant-needs-text = Pick a text first
media-cant-text-locked = The text is locked
media-cant-font-bound = Brand sets the font
media-cant-refused = Couldn't be added
media-cant-find = { $count ->
    [one] 1 file can't be found
   *[other] { $count } files can't be found
}
media-import-many-notice = { $count ->
    [one] Imported 1 file
   *[other] Imported { $count } files
}

# Chat (redesign R1)
chat-list-tooltip = Past conversations
chat-list-empty = No conversations yet.
chat-rename = Rename
chat-rename-tooltip = Rename this conversation (F2)
chat-rename-hint = Automatic name
chat-rename-failed = Could not rename the conversation: { $reason }
cmd-chat-rename = Rename this conversation
time-day-today = Today
time-day-yesterday = Yesterday
time-day-date = { $month } { $day }
time-day-date-year = { $month } { $day }, { $year }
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

# R5: the player, the timeline, the transcript, the mask and export
r5-player-play = Play
r5-player-play-tip = Play (Space)
r5-player-pause = Pause
r5-player-pause-tip = Pause (Space)
r5-player-start = Go to the start
r5-player-start-tip = Go to the start (Home)
r5-player-back = One frame back
r5-player-back-tip = One frame back (←)
r5-player-forward = One frame forward
r5-player-forward-tip = One frame forward (→)
r5-player-loop = Repeat
r5-player-loop-tip = Start again at the end (L)
r5-player-mute = Sound off
r5-player-mute-tip = Turn the sound off (M)
r5-player-unmute = Sound on
r5-player-unmute-tip = Turn the sound on (M)
r5-player-volume = Volume
r5-player-volume-tip = Volume: { $percent }%
r5-player-volume-wheel = Volume: { $percent }%. Turn the wheel to change it
r5-player-now = Where you are
r5-player-now-of = Where you are. The whole film is { $whole } long
r5-player-whole = Whole length
r5-player-unseen = { $file } can't be shown: it is damaged, or not a video that Zonda can open
r5-player-unheard = The sound of { $file } can't be played: { $reason }
r5-player-unheard-more = { $count ->
    [one] Nor can that of 1 more file
   *[other] Nor can that of { $count } more files
}
r5-player-sound-refused = it is damaged, or not a file that Zonda can open
r5-player-sound-damaged = the file is damaged
r5-player-sound-silent = there is no sound in the file
r5-player-sound-gone = the file is not there
r5-player-sound-locked = Zonda has no permission to read the file
r5-player-sound-unreadable = the file can't be read
r5-pane = Player and timeline
r5-timeline-hint = Press a clip to split, trim or move it
r5-timeline-empty = Clips that you add show here
r5-timeline-ruler = Place in the film
r5-timeline-ruler-tip = Press or drag to go there. Turn the wheel to zoom.
r5-zoom-out = Zoom out
r5-zoom-out-tip = See more of the film (-)
r5-zoom-fit = Fit
r5-zoom-fit-tip = See the whole film (0)
r5-zoom-in = Zoom in
r5-zoom-in-tip = See it closer (+)
r5-overview = What part you see
r5-overview-tip = Drag to see another part (Page Up, Page Down)
r5-clip-split = Split
r5-clip-split-tip = Make two clips here, at the playhead (S)
r5-clip-trim-start = Trim start
r5-clip-trim-start-tip = Take off what comes before the playhead, or a little when it is elsewhere ([)
r5-clip-trim-end = Trim end
r5-clip-trim-end-tip = Take off what comes after the playhead, or a little when it is elsewhere (])
r5-clip-earlier = Earlier
r5-clip-earlier-tip = Move it a little earlier (,)
r5-clip-later = Later
r5-clip-later-tip = Move it a little later (.)
r5-clip-remove = Remove
r5-clip-remove-tip = Remove it and close the gap (Delete)
r5-clip-sound-note = Sound can’t be cut here yet
r5-clip-tip = { $name }. Starts at { $start }, { $duration } long. Drag it to move it, or its ends to trim it.
r5-clip-slot-tip = { $name }. Starts at { $start }, { $duration } long. Drop a video or photo here, or press Replace to swap it.
timeline-clip-replace = Replace
timeline-clip-replace-tip = Swap this clip for another video or photo, keeping its timing and movement
timeline-clip-replace-pick-title = Choose a video or photo to replace this clip
timeline-clip-replace-tx = Replace clip with { $name }
timeline-clip-replace-failed = Could not replace clip: { $reason }
r5-drag-start = Starts at { $at }, { $long } long
r5-drag-end = Ends at { $at }, { $long } long
r5-drag-end-short = Ends at { $at }
r5-drag-move = Starts at { $at }
r5-crowd-captions = { $count ->
    [one] 1 caption
   *[other] { $count } captions
}
r5-crowd-clips = { $count ->
    [one] 1 clip
   *[other] { $count } clips
}
r5-crowd-tip = Press to come closer
r5-transcript-pick-hint = Shift+click picks up to there. Esc lets go
r5-transcript-keep = Keep only these
r5-transcript-cut-tip = Takes { $time } out of the film. You can undo it.
r5-transcript-keep-tip = Takes the other { $time } out of the film. You can undo it.
r5-seconds = { $whole }.{ $tenth } s
r5-find-tip = Find a word (Ctrl+F)
r5-find-none = Not found
r5-find-count = { $current } of { $total }
r5-mask-rect-tip = Drag a box over it
r5-mask-brush-tip = Paint over it
r5-mask-clear-tip = Take all marks away
r5-mask-erase-tip = Take what is marked out of the picture (Enter)
r5-mask-fill-tip = Put what you wrote in its place (Enter)
r5-mask-cancel-tip = Leave the picture as it is (Esc)
r5-export-video = Video, { $long }
r5-export-pictures = { $count ->
    [one] 1 picture
   *[other] { $count } pictures
}
r5-export-for-reels = for Reels, Stories and TikTok
r5-export-for-stories = for Stories
r5-export-for-youtube = for YouTube and screens
r5-export-for-screens = for screens
r5-export-for-posts = for Instagram posts
r5-export-start-video = Export the video
r5-export-start-pictures = { $count ->
    [one] Export the picture
   *[other] Export { $count } pictures
}
r5-export-start-pdf = Export as PDF
r5-export-under-way = It is being made, see below
r5-export-beside = This makes a new file. The ones you have stay as they are.
r5-export-copy-why = Copy the details
r5-export-why-busy = A lot is being exported already. Wait until some of it is done.
r5-export-why-full = There is no room left on the disk. Make some and try again.
r5-export-why-closed = Files can’t be saved in that folder. Check that it isn’t locked.
r5-export-why-missing = A file that is used here can’t be found. Put it back or choose another one.
r5-export-why-unreadable = A picture, video or sound that is used here can’t be read. Choose another one.
r5-export-why-graphics = The graphics card couldn’t do it. Close other programs and try again.
r5-export-why-other = Try again. If it keeps happening, copy the details and ask for help.
r5-export-why-gone = the file isn’t there any more.
r5-export-why-folder = no program that shows folders was found.
r5-export-why-elsewhere = the file isn’t in the project’s own folder.

# R2: connecting an AI, requests that wait, and the start screen
ai-name-claude = Claude
ai-name-chatgpt = ChatGPT
ai-name-gemini = Gemini
ai-name-opencode = OpenCode
ai-account-claude = Your Claude account
ai-account-chatgpt = Your ChatGPT account
ai-account-gemini = Your Google account
ai-account-opencode = Free, no account needed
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
connect-problem-node = Zonda couldn’t set up the runtime needed for this AI on this computer.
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
chat-waiting-steers = Stopping the AI to send this next.
chat-waiting-paused = Paused, because you stopped the AI.
chat-waiting-send = Send now
chat-waiting-steer = Steer now
chat-waiting-steer-tooltip = Stop the AI and send this now
chat-waiting-edit = Edit
chat-waiting-edit-tooltip = Put this back into the message box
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
start-templates-heading = Or start from a template
start-using = Using { $name }. Type what you want in the bar above and it makes it.
start-change = Change
start-no-ai = No AI connected. You can make everything by hand.
start-connect-one = Connect one
start-open-folder = Open a folder
start-continue = Continue { $name }
palette-ask-make = Make it for me

# R4: Edit, Brand and Versions
edit-place = Position
edit-words = Text
edit-bold = Bold
edit-regular = Regular
edit-align-left = Left
edit-align-center = Center
edit-align-right = Right
edit-effects-heading = Effects
edit-effect-grade = Warm film
edit-effect-vignette = Dark edges
edit-effect-film = AgX film
edit-effect-streaks = Wind streaks
edit-effect-leak = Light leak
edit-effect-grain = Film grain
edit-effect-dust = Dust
edit-overlay-density = Density
edit-overlay-length = Length
edit-overlay-angle = Direction
edit-overlay-speed = Speed
edit-overlay-seed = Seed
edit-overlay-x = Across
edit-overlay-y = Down
edit-overlay-size = Size
edit-overlay-color = Color
edit-film-exposure = Exposure
edit-film-contrast = Contrast
edit-film-shoulder = Shoulder
edit-strength = Strength
edit-blend-label = Blend
edit-blend-normal = Normal
edit-blend-multiply = Multiply
edit-blend-screen = Screen
edit-blend-overlay = Overlay
edit-blend-add = Add
edit-blend-difference = Difference
edit-blend-soft-light = Soft Light
edit-blend-darken = Darken
edit-blend-lighten = Lighten
edit-looks = LUT & track matte
edit-lut-heading = LUT
edit-lut-choose = Choose .cube…
edit-lut-adding = Adding LUT…
edit-lut-remove = Remove
edit-lut-pick-title = Choose a .cube LUT
edit-lut-why-large = This LUT file is too large. The limit is 16 MB.
edit-lut-why-link = This LUT is a link to another file. Choose the file itself.
edit-lut-why-gone = This LUT file is no longer there. Choose it again.
edit-lut-why-kind = This is not a .cube file. Choose a LUT that ends in .cube.
edit-lut-why-invalid = This LUT can't be used. It has to be a complete 3D .cube file with at most 65 steps per side.
edit-lut-why-other = The LUT could not be added. Your project is unchanged.
edit-matte-heading = Track matte
edit-matte-source = Matte source
edit-matte-none = None
edit-matte-mode = Matte mode
edit-matte-alpha = Alpha
edit-matte-alpha-inverted = Alpha inverted
edit-matte-luma = Luma
edit-matte-luma-inverted = Luma inverted
edit-matte-no-layer = Add another layer to this page to use it as a matte.
edit-matte-no-track = Add another track to use it as a matte.
edit-z-order-label = Stack order
edit-z-order-top = Top (default)
edit-z-order-back = Behind all tracks
edit-z-order-below = Below { $name }
edit-z-order-level = Slot { $n }
edit-tx-z-order = Change stack order
timeline-track-forward-label = Bring track forward
timeline-track-backward-label = Send track backward
timeline-track-forward-tooltip = Bring { $name } forward in z-order
timeline-track-backward-tooltip = Send { $name } backward in z-order
timeline-track-order-desc = Track { $z } of { $total }
timeline-tx-reorder-track = Reorder track
layers-matte-badge = Matte
edit-captions-heading = Caption style
edit-captions-karaoke = Karaoke
edit-captions-highlight = Highlighted word
edit-captions-pop = Pop
edit-duplicate = Duplicate
edit-delete = Delete
edit-copy-of = { $name } copy
edit-tx-text = Update text style
edit-tx-words = Update text
edit-tx-effect-off = Remove effect
edit-tx-effect-number = Change effect
edit-tx-blend = Change blend mode
edit-tx-lut = Change LUT
edit-tx-lut-off = Remove LUT
edit-tx-matte = Change track matte
edit-tx-matte-off = Remove track matte
edit-more = Position and more
edit-more-open = Open
edit-more-closed = Folded
edit-font-of-brand = Brand
edit-larger = Larger
edit-smaller = Smaller
edit-use-color = Use the color { $name }
edit-use-font = Use the font { $name }
edit-to-left = Align left
edit-to-center = Align center
edit-to-right = Align right
edit-center-on-page = Center on page
edit-effect-add = Add effect: { $name }
edit-effect-remove = Remove effect: { $name }
edit-captions-use = Captions: { $name }
# Movement of what is picked in a film.
edit-movement = Movement
edit-tx-movement = Change movement
edit-move-in = In
edit-move-while = While it shows
edit-move-out = Out
edit-move-none = None
edit-move-fade = Fade
edit-move-zoom = Zoom
edit-move-pop = Pop
edit-move-from-left = From left
edit-move-from-right = From right
edit-move-from-top = From top
edit-move-from-bottom = From bottom
edit-move-to-left = To left
edit-move-to-right = To right
edit-move-to-top = To top
edit-move-to-bottom = To bottom
edit-move-zoom-in = Slow zoom in
edit-move-zoom-out = Slow zoom out
edit-move-pan-left = Pan left
edit-move-pan-right = Pan right
edit-move-length = Length
# The camera of a film or a clip.
edit-camera = Camera
edit-tx-camera = Change camera
edit-camera-hint = How the whole film is seen. Captions stay where they are.
edit-camera-move = Camera move
edit-camera-zoom-in = Zoom in
edit-camera-zoom-out = Zoom out
edit-camera-pan-left = Look left
edit-camera-pan-right = Look right
edit-camera-pan-up = Look up
edit-camera-pan-down = Look down
edit-camera-by-hand = Keyframes
edit-camera-hand = Camera shake
edit-camera-handheld = Handheld
edit-camera-sway = Sway
edit-camera-period = One sway lasts
edit-camera-reseed = Another sway
edit-camera-x = Look right
edit-camera-y = Look down
edit-camera-zoom = Zoom
edit-camera-key = Keyframe here
edit-camera-key-add = Add a camera keyframe
edit-camera-key-remove = Remove the camera keyframe
edit-camera-key-before = To the keyframe before
edit-camera-key-after = To the next keyframe
edit-camera-outside = Move the playhead onto the clip to change its camera.
# What becomes of words that somebody else changed, or that could not be saved.
words-changed-meanwhile = This text was changed while you were writing. Yours will be kept.
words-kept-over-other = This text was changed while you were writing. Yours was kept.
words-kept-over-other-left = The text was changed while you were writing. Yours was kept. Undo brings the other one back.
words-take-other = Use the other text
words-not-saved = This text could not be saved. It is still here.
words-try-again = Try again
words-not-saved-left = Your text could not be saved. It comes back when you select its layer again.
words-voice-not-saved-left = Your brand’s voice could not be saved. It is still in Brand.
versions-before-ask = Before “{ $ask }”
versions-after-ask = “{ $ask }”
versions-before-ai = Before a change by your AI
versions-after-ai = A change by your AI
versions-kept = Saved automatically
versions-by-zonda = Zonda
versions-before-going-back = Before going back to { $name }
versions-before-going-back-earlier = Before going back to an earlier version
# When something happened. The versions and the chat both say it like this.
time-just-now = Just now
time-minutes-ago = { $count ->
    [one] 1 minute ago
   *[other] { $count } minutes ago
}
time-today = Today, { $time }
time-yesterday = Yesterday, { $time }
time-date = { $month } { $day }, { $time }
time-date-year = { $month } { $day }, { $year }, { $time }
time-month-1 = January
time-month-2 = February
time-month-3 = March
time-month-4 = April
time-month-5 = May
time-month-6 = June
time-month-7 = July
time-month-8 = August
time-month-9 = September
time-month-10 = October
time-month-11 = November
time-month-12 = December
time-now-short = now
time-minutes-short = { $count }m
time-hours-short = { $count }h
time-day-date-short = { $day } { $month }
time-month-short-1 = Jan
time-month-short-2 = Feb
time-month-short-3 = Mar
time-month-short-4 = Apr
time-month-short-5 = May
time-month-short-6 = Jun
time-month-short-7 = Jul
time-month-short-8 = Aug
time-month-short-9 = Sep
time-month-short-10 = Oct
time-month-short-11 = Nov
time-month-short-12 = Dec
versions-go-back-to = Go back to { $name }
versions-compare = Compare
versions-compare-tooltip = See it side by side with how it is now
preview-says = Preview: { $name }
brand-colors = Colors
brand-fonts = Fonts
brand-logo = Logo
brand-voice = Voice
brand-add = Add
brand-edit = Edit
brand-remove = Remove
brand-remove-named = Remove { $name }
brand-everywhere = Changes it everywhere it is used.
brand-mix-hue = Hue
brand-mix-strength = Strength
brand-mix-light = Brightness
brand-empty = This project has no colors or fonts of its own yet. Take those it is made with, and changing one later changes it everywhere.
brand-empty-design = This project has no colors or fonts of its own yet. Add a color, or put something on a page to take them from.
brand-take = Take them from the design
brand-color-primary = Primary
brand-color-accent = Accent
brand-color-secondary = Secondary
brand-color-text = Text
brand-color-surface = Surface
brand-color-background = Background
brand-color-numbered = Color { $number }
brand-font-heading = Headings
brand-font-text = Text
brand-font-mono = Fixed width
brand-font-numbered = Font { $number }
brand-logo-choose = Choose
brand-logo-replace = Replace
brand-logo-add = Add the logo to this page
brand-logo-reel = Open a page to add the logo to it. It can’t go into a reel yet.
brand-logo-none = Choose one of the project’s pictures, and it is always at hand here.
brand-logo-no-pictures = This project has no pictures yet.
brand-logo-import = Go to Media
brand-voice-hint = How your brand talks. Your AI reads this.
brand-voice-placeholder = Friendly and short.
brand-tx-use = Use a brand color or font
brand-tx-change = Change the brand
brand-hex-wrong = That is not a color. Type six digits, such as #2F6FED.
brand-hex-not-saved = This color could not be saved. Press Enter to try again.
brand-hex-kept-over = This color was changed while you were typing. Yours was kept. Undo brings the other one back.
# Fonts, names, what removing does, and a logo that is gone.
brand-name = Name
brand-name-not-saved = This name could not be saved. Press Enter to try again.
brand-rename = Rename in the brand
brand-uses-none = Not used anywhere yet.
brand-uses = { $count ->
    [one] Used in 1 place. Without it that keeps its look, and no longer changes with the brand.
   *[other] Used in { $count } places. Without it they keep their look, and no longer change with the brand.
}
brand-uses-many = Used in { $count } places. That is too many to take it out at once: give some of them another one first.
brand-logo-gone = The logo’s picture can’t be found. Find the file again in Media, or press Replace for another one.
brand-logo-find = Find it in Media
# Brand kits (#214)
brand-kits-new = New
brand-kits-in-use = In use
brand-kits-in-use-changed = In use, changed
brand-kits-source-builtin = Comes with Zonda
brand-kits-source-global = All projects
brand-kits-source-project = This project
brand-kits-use-item = Use { $name }
brand-kits-new-copy = Copy into this project
brand-kits-new-copy-hint = Saves the colors, fonts, logo and voice in use as a kit for this project.
brand-kits-new-ai = Ask AI to make one
brand-kits-new-ai-prompt = Make a brand kit from
brand-kits-copy-name = { $name } copy
brand-kits-copy-default-name = Project Brand
brand-kits-copy-failed = Could not save brand kit: { $reason }
brand-kits-copy-saved = Saved “{ $name }” in this project.
# The sizes that Zonda brings itself. Those of plugins keep their own names.
size-name-9-16 = Vertical Video (9:16)
size-name-4-5 = Feed Portrait (4:5)
size-name-1-1 = Square Feed (1:1)
size-name-16-9 = Widescreen (16:9)

# R1: the conversation, second round
chat-permission-question-in = Allow { $agent } to do this in “{ $name }”?
chat-went-before = This request and everything after it were undone. Ctrl+Z brings them back.
chat-went-after = Everything after this request was undone. Ctrl+Z brings it back.
skills-off = Off
skills-off-tooltip = This skill is off. Switch it on to use it.

# Settings
settings-title = Settings
settings-open-tooltip = Settings ({ $shortcut })
settings-close = Close
settings-close-tooltip = Close ({ $shortcut })
settings-search-hint = Search settings, shortcuts…
settings-search-tooltip = Search the settings ({ $shortcut })
settings-found = What was found
settings-no-results = Nothing here is called “{ $query }”.
settings-section-look = Look & Language
settings-section-assistant = AI Assistant
settings-section-storage = Media & Storage
settings-projects-folder = Projects folder
settings-projects-folder-about = New projects are made here. Those you have stay where they are.
settings-projects-folder-words = default folder, location, save, disk, storage
settings-projects-folder-change = Change…
settings-projects-folder-reset = Reset
settings-projects-folder-pick = Choose where new projects go
settings-projects-folder-failed = New projects can’t go there. Choose another folder.
settings-projects-folder-no-dialog = The system’s folder window didn’t open. Try again.
settings-media-copy = Videos, sounds and pictures you add
settings-media-copy-about = A copy stays with the project. A link takes no room, but breaks when the file is moved.
settings-media-copy-words = import, media, copy, link, reference, threshold
settings-media-copy-under = Copy under { $size }
settings-media-copy-always = Always copy
settings-media-copy-never = Always link
settings-live-reload = Follow changes from other programs
settings-live-reload-about = When another program saves a file that the project uses, Zonda shows the new one at once.
settings-live-reload-words = live reload, watch, external edits, refresh
settings-disk-use = Room on this computer
settings-disk-use-about = Clearing never touches your projects, your media, saved versions, chats or AI models.
settings-disk-use-words = disk usage, clear cache, free space, storage, temporary files, thumbnails
settings-storage-clear = Clear Cache
settings-storage-clearing = Clearing…
settings-storage-clear-tooltip = Removes temporary files and previews of the open project and of Zonda
settings-storage-temporary = Temporary files
settings-storage-regenerable = Previews and waveforms, made again when needed
settings-storage-models = AI models on this computer, always kept
settings-storage-total = { $size } in all
settings-storage-measuring = Measuring…
settings-storage-partial = Some folders couldn’t be looked at, so there may be more.
settings-storage-freed = { $size } freed.
settings-storage-freed-none = There was nothing to clear.
settings-storage-left = { $size } stay, because they are in use or can’t be removed.
settings-storage-busy = Zonda is working in this project right now. Clear the cache when it’s done.
settings-storage-not-cleared = The cache couldn’t be cleared. Try again.
settings-storage-unmeasured = Zonda couldn’t measure how much room it takes.
settings-storage-unread = Your saved choices can’t be read, so Zonda uses the usual ones. What you change here is saved again.
settings-storage-unsaved = The change couldn’t be saved. Nothing is different.
settings-storage-offline = Zonda is still connecting. These settings can be changed once it is.
settings-size-b = { $whole } B
settings-size-kb = { $whole }.{ $tenth } KB
settings-size-mb = { $whole }.{ $tenth } MB
settings-size-gb = { $whole }.{ $tenth } GB
settings-size-mb-whole = { $whole } MB
settings-photo-length = How long photos stay
settings-photo-length-about = When you add a photo to a video. You can still change each one on the timeline.
settings-photo-length-words = photo duration, picture, still, seconds, default length
settings-photo-length-seconds = { $whole } s
settings-photo-length-seconds-part = { $whole }.{ $part } s
settings-rotate-steps = Steps when rotating
settings-rotate-steps-about = Hold Shift while you rotate something to turn it by these steps.
settings-rotate-steps-words = angle, degrees, snap, Shift, turn, canvas
settings-snap = Settle when nearly straight
settings-snap-about = What you rotate stops at 0°, 90°, 180° and 270° when it comes close.
settings-snap-words = snap to guides, magnet, straight, align, canvas
settings-graphics = Graphics card
settings-graphics-words = GPU, video card, hardware, driver, acceleration, slow
settings-graphics-in-use = Zonda draws with your graphics card
settings-graphics-none = Zonda draws without a graphics card
settings-graphics-unknown = Zonda doesn’t know yet what draws the window.
settings-graphics-slow = Without a graphics card, playing and exporting are slow. Installing the driver for your card usually helps.
settings-sound = Sound
settings-sound-words = audio, speaker, headphones, output, device
settings-sound-closed = The sound opens when you open a video.
settings-sound-refused = No sound comes out. Check the sound settings of your computer.
settings-sound-open = The sound is on
settings-sound-to = The sound goes to
settings-section-playback = Canvas & Playback
settings-section-exports = Export & Versions
settings-export-folder = Export folder
settings-export-folder-about = Where finished files go. You can choose another folder for each export.
settings-export-folder-words = save, destination, location, output, default folder
settings-export-folder-own = In the exports folder of each project
settings-export-folder-pick = Choose where exports go
settings-export-folder-failed = Exports can’t go there. Choose another folder.
settings-export-quality = Quality
settings-export-quality-about = For videos, JPG pictures, and PDFs. Better quality makes larger files.
settings-export-quality-words = export, compression, file size, video, JPG, PDF, social
export-quality-high = Best
export-quality-social = For sharing
export-quality-small = Small file
settings-checkpoints = Save a version before the AI changes something
settings-checkpoints-about = So that you can go back. Without it, what the AI did in a chat can’t be undone from there.
settings-checkpoints-words = checkpoints, snapshots, backup, undo, history, AI
settings-checkpoints-kept = Automatic versions to keep
settings-checkpoints-kept-about = The oldest go first. Versions that you saved yourself always stay.
settings-checkpoints-kept-words = checkpoints, snapshots, history, limit, clean up
settings-section-shortcuts = Keyboard Shortcuts
settings-section-advanced = Advanced
settings-theme = Theme
settings-theme-dark = Dark
settings-theme-light = Light
settings-theme-words = appearance, colors, dark mode, light mode
settings-language = Language
settings-language-words = locale, translation, English, Spanish
settings-motion = Reduce motion
settings-motion-about = Things appear in place instead of sliding or turning.
settings-motion-words = animation, accessibility
settings-ai-looking = Looking for your AIs…
settings-ai-none = No AI is connected
settings-ai-switch = Switch AI
settings-ai-switch-words = connect, account, Claude, ChatGPT, Gemini, OpenCode
settings-ai-sign-out = Sign out
settings-ai-sign-out-words = log out, disconnect, account
settings-ai-sign-out-about = Signing out stops Zonda from using { $name }. The { $name } program on this computer stays signed in.
settings-keys-words = API keys, secrets, providers, AI services
settings-external-mcp-words = mcp, external, server, tools, stdio, http, assistant
settings-jobs-words = media tools, images, videos, progress
settings-tools = Custom media tools
settings-tools-about = Tools that you put in this folder work in every project.
settings-tools-words = plugins, folder, extensions
settings-tools-open = Open folder
settings-tools-failed = The folder can’t be opened: { $reason }
settings-dev = Developer Mode
settings-dev-about = Shows how fast Zonda draws, and writes down what happens. F12 marks a problem.
settings-dev-words = debug, trace, performance, HUD
settings-updates = Check for updates
settings-updates-about = Checks GitHub releases when Zonda starts and once a day, without sending personal information.
settings-updates-words = updates, releases, version, new version, check
settings-diagnostics = Diagnostics
settings-diagnostics-about = Version, system, connection, theme and language, to send along with a problem. No keys or project names.
settings-diagnostics-words = version, bug report, support, system
settings-diagnostics-copy = Copy Diagnostics
settings-diagnostics-copied = Copied. Paste it where you report the problem.
settings-diagnostics-failed = It can’t be copied: { $reason }
settings-shortcuts-general = General
settings-shortcuts-playback = Playback
settings-shortcuts-timeline = Timeline
settings-shortcut-commands = Open the command bar
settings-shortcut-settings = Open the settings
settings-shortcut-find = Search in the settings or the transcript
settings-shortcut-undo = Undo
settings-shortcut-redo = Redo
settings-shortcut-back = Close, cancel or let go
settings-shortcut-rename = Rename an output or a chat
settings-shortcut-left-pane = Show or hide the left pane
settings-shortcut-right-pane = Show or hide the right pane
settings-shortcut-export = Export
settings-shortcut-versions = Saved versions
settings-shortcut-image = Generate an image
settings-shortcut-video = Generate a video
settings-shortcut-erase = Erase or fill part of a picture
settings-shortcut-keys = Saved keys and media jobs
settings-shortcut-bookmark = Mark a problem in Developer Mode
settings-shortcut-play = Play or pause
settings-shortcut-frame = One frame back or forward
settings-shortcut-ends = Go to the start or the end
settings-shortcut-loop = Repeat
settings-shortcut-mute = Mute
settings-shortcut-split = Split the clip
settings-shortcut-trim = Trim the start or the end here
settings-shortcut-move = Move the clip one frame
settings-shortcut-delete = Delete the clip and close the gap
settings-shortcut-zoom = Zoom in or out
settings-shortcut-fit = Show the whole timeline
settings-key-space = Space
settings-key-left = ←
settings-key-right = →
settings-key-home = Home
settings-key-end = End
settings-key-delete = Delete
settings-why-none = Zonda has no folder for its settings.
settings-why-link = it is a link to another place. Put a real folder there.
settings-why-file = there is a file with that name. Move it away.
settings-why-closed = Zonda isn’t allowed to use it. Check that it isn’t locked.
settings-why-other = the system said no. Try again.

# Connected services
settings-section-services = Connected Services
settings-voiceover-words = ElevenLabs, OpenAI, API key, voice, text to speech, narration
settings-images-words = OpenAI, fal.ai, Flux, API key, pictures, generate
settings-captions-words = Whisper, subtitles, transcript, speech to text, offline, fast, balanced, accurate, model, size
services-count = { $count ->
    [one] 1 connected
   *[other] { $count } connected
}
services-looking = Looking at your services…
services-failed = Your services can’t be shown right now.
services-again = Try again
services-advanced-about = Need a custom JSON tool or local CLI?
services-advanced = Open Advanced →
service-does-voiceover = Voiceover
service-does-images = Images
service-does-captions = Captions
service-connect = Connect
service-connect-label = Connect { $name }
service-connected = Connected
service-broken = Not working
service-edit-key = Edit key
service-try-again = Try again
service-disconnect = Disconnect
service-disconnect-tooltip = Stops using { $name } and removes its key from this computer
service-disconnect-local-tooltip = Stops using { $name }. Its files stay on this computer.
service-key = API key
service-key-kept = API key (leave it empty to use the saved one)
service-key-hint = Paste your { $name } API key. It is kept on this computer, and never in a project.
service-key-page = Get a key at { $site } →
secret-paste = Paste
secret-clear = Clear
service-try = Test & Connect
service-trying = Testing…
service-cancel = Cancel
service-local-ready = Free and offline. Everything it needs is on this computer.
service-why-key = { $name } doesn’t accept this key. Copy it again and paste the whole of it.
service-why-quota = { $name } says that this account has no credit left, or was asked too often. Check your account there, or try again later.
service-why-unreachable = { $name } can’t be reached. Check your internet connection and try again.
service-why-no-key = It has no key. Paste one to go on.
service-why-program = The program whisper-cli isn’t on this computer. Install whisper.cpp, then try again.
service-why-model = There is no Whisper model yet. Put one, a file such as ggml-base.bin, in { $folder }.
service-why-browser = The page can’t be opened. Its address is { $url }
service-why-other = That didn’t work. Try again.
service-voice = Default Voice
service-voice-standard = Standard voice
service-voice-tooltip = Choose who speaks when nobody says which voice
service-voices-none = The voices can’t be listed right now
service-sample-play = Preview
service-sample-stop = Stop
service-sample-tooltip = Listen to a short sample of this voice
service-sample-none = There is no sample of this voice
service-model = Quality / Model
service-size = Size
service-size-fast = Fast
service-size-balanced = Balanced
service-size-accurate = Accurate
service-size-here = Installed · { $size }
service-size-missing = Not installed · about { $size }
service-default-voiceover = Default for Voiceover
service-default-images = Default for Images
service-default-captions = Default for Captions
service-default-voiceover-label = Use { $name } for voiceover
service-default-images-label = Use { $name } for images
service-default-captions-label = Use { $name } for captions
service-default-tooltip = It does this work when nobody names a service
service-why-sample = This sample can’t be played right now. Try again.
service-why-kept = That couldn’t be saved. Try again.
service-why-size = This size isn’t on this computer. Put its file in { $folder }.
settings-voices-words = voice, narrator, preview, sample, ElevenLabs, OpenAI
settings-paid = Ask before paid cloud jobs
settings-paid-about = Your AI asks you before it makes images, voices, sound effects or videos with a service that may charge you. What runs on this computer never asks.
settings-paid-words = cost, money, credits, permission, approval, cloud
settings-auto-compact = Compact long chats automatically
settings-auto-compact-about = When a turn ends over the limit below, Zonda starts a fresh session with a summary before the next message. Your messages stay in the chat.
settings-auto-compact-words = context, tokens, window, compaction, summary, session, limit
settings-auto-compact-at = Compact from
settings-auto-compact-at-about = How many tokens a chat may use. If a fresh session still starts above this, Zonda waits until the chat has grown.
settings-auto-compact-at-words = context, tokens, window, threshold, limit, automatic
settings-auto-compact-at-tokens = { $count } tokens
chat-permission-paid = Make this with “{ $tool }”? That is a cloud service, and your account there may be charged.
service-does-sfx = Sound effects
service-does-video = Video
service-does-cutout = Cutout
service-high-cost = Videos cost far more than pictures, and long ones the most. Your AI asks before it makes one, unless you turn that off under AI Assistant.
service-local-cutout-ready = Free, and your pictures stay on this computer. The first cutout downloads a model, so it takes longer.
service-why-rembg = The program rembg isn’t on this computer. Install it, then try again.
service-why-rembg-link = The rembg that was found is only a link to another file, and Zonda doesn’t run those. Put the program itself in a folder of your PATH, then try again.
service-default-sfx = Default for Sound effects
service-default-video = Default for Video
service-default-cutout = Default for Cutout
service-default-sfx-label = Use { $name } for sound effects
service-default-video-label = Use { $name } for video
service-default-cutout-label = Use { $name } for cutouts
settings-sfx-words = ElevenLabs, API key, sfx, noise, ambience, generate
settings-video-words = fal.ai, Kling, API key, generate, clip, movie, cost
settings-cutout-words = fal.ai, rembg, remove background, matte, transparent, offline
chat-permission-paid-high = Make this video with “{ $tool }”? That is a cloud service that may charge your account, and a video costs far more than a picture.
chat-permission-paid-always = Let the AI use “{ $tool }” in this conversation without asking again. Other paid tools and other conversations still ask.

# Plugins and skills
settings-section-plugins = Plugins & Skills
settings-plugins-skills = Skills
settings-plugins-skills-about = What your AI knows how to do. These switches are for every project.
settings-plugins-skills-words = skills, abilities, AI, enable, disable, on, off, built-in
settings-plugins-skills-failed = Your skills can’t be shown right now.
settings-plugins-looking = Looking at your skills…
settings-plugins-skills-folder = Your skills
settings-plugins-skills-folder-about = Skills that you put in this folder work in every project.
settings-plugins-skills-folder-words = folder, add a skill, Markdown, install
settings-plugins-skills-folder-open = Open Skills Folder
settings-plugins-folder = Your plugins
settings-plugins-folder-about = Plugins that you put in this folder work in every project.
settings-plugins-folder-words = folder, add a plugin, extensions, media tools, install
settings-plugins-folder-open = Open Plugins Folder
settings-plugins-warnings = Files with problems
settings-plugins-warnings-about = Plugins and skills that Zonda left out. The rest work as usual.
settings-plugins-warnings-words = plugin warnings, errors, broken, invalid, skipped, not loading
settings-plugins-warnings-none = No problems. Everything in your folders works.
settings-plugins-warnings-more = There are { $count } more.
settings-plugins-check = Check Again
settings-plugins-checking = Checking…
settings-plugins-unread = Zonda couldn’t check your plugins. Try again.
settings-plugins-why-large = { $file } is too large.
settings-plugins-why-json = { $file } can’t be read. Something in how it is written is wrong, such as a missing comma or a name that Zonda doesn’t know.
settings-plugins-why-skill = { $file } can’t be read. A skill begins with its name and description between two lines of ---.
settings-plugins-why-invalid = { $file } can be read, but something in it isn’t allowed.
settings-plugins-why-link = { $file } leads out of its folder. Put the file or folder itself there, not a link.
settings-plugins-why-many = There are too many files in { $file }, so some were left out.
settings-plugins-why-closed = { $file } can’t be opened. Check that you are allowed to read it.
settings-plugins-why-other = { $file } can’t be used.

# Going back, and an app that went away
chat-going-before = Later requests and changes are undone too, also your own. Ctrl+Z brings them back.
chat-going-after = Everything after this request is undone, also your own changes. Ctrl+Z brings it back.
chat-going-back-yes = Go Back
chat-turn-undone = { $summary } · Undone
chat-permission-not-taken = Your answer didn’t arrive. If the AI still asks, answer again.
chat-offline = Zonda isn’t connected, so nothing can be sent now. What you write stays here.
chat-reconnect = Reconnect
chat-reconnecting = Reconnecting…
chat-send-offline = Reconnect first to send this

# Keyframes of the shapes over a film: diamonds in the timeline, and what Edit has for them.
keyframe-heading = Keyframes
keyframe-position = Position
keyframe-label = Keyframe at { $at }: { $what }
keyframe-tip = Press to go there. Drag it to another moment, or move it frame by frame (← →). Delete removes it.
keyframe-drag = Keyframe at { $at }
keyframe-remove = Remove keyframe
keyframe-remove-tip = Remove the keyframe that is picked (Delete)
keyframe-add-one = Add a keyframe: { $name }
keyframe-remove-one = Remove the keyframe: { $name }
keyframe-hint = Add a keyframe where the playhead is, move the playhead, and change the value.
keyframe-outside = Move the playhead onto the shape to change its keyframes.
keyframe-width = Width
keyframe-height = Height
keyframe-ease = To the next keyframe
keyframe-ease-linear = Linear
keyframe-ease-hold = Hold
keyframe-ease-in = Ease in
keyframe-ease-out = Ease out
keyframe-ease-in-out = Ease in & out
keyframe-ease-bezier = Cubic Bézier
keyframe-bezier-x1 = Start, time
keyframe-bezier-y1 = Start, value
keyframe-bezier-x2 = End, time
keyframe-bezier-y2 = End, value
keyframe-tx-add = Add keyframe
keyframe-tx-change = Change keyframe
keyframe-tx-move = Move keyframe
keyframe-tx-remove = Remove keyframe
keyframe-tx-ease = Change easing

# Guide song (reels)
timeline-use-song = Use a song
timeline-use-song-tip = Import an audio file from your computer as a guide track (not included in exports)
timeline-use-song-pick-title = Use a song
timeline-use-song-tx = Use a song
timeline-use-song-replace = Replace song
timeline-use-song-not-audio = Choose an audio file for the song.
timeline-use-song-failed = That audio file couldn’t be added. Try another file.
timeline-guide-not-exported = Not in the export
timeline-lane-guide = Song
timeline-tx-audio-move = Move audio clip
timeline-tx-audio-trim-in = Trim audio start
timeline-tx-audio-trim-out = Trim audio end
timeline-tx-audio-remove = Remove audio clip
inspector-audio-volume-label = Volume
inspector-audio-mute = Mute
inspector-audio-unmute = Unmute
inspector-tx-audio-volume = Change volume
inspector-tx-audio-mute = Toggle audio mute
guide-include-in-export = Include in the export
guide-include-rights-note = Only include a song if you have the rights to publish it.
guide-include-cancel = Cancel
guide-include-tx = Include song in export
export-guide-excluded = { $song } won’t be in the file
export-guide-default-song = Song
export-song-heading = Song
export-song-unnamed = Say which one it is
export-song-title = Title
export-song-artist = Artist
export-song-page = Web page
export-song-start = Start it at { $time }.
export-song-page-wrong = A web page starts with https:// and has no spaces.
export-song-start-wrong = Write minutes and seconds, like 0:42.
export-song-from-guide = Starts at { $time }, where the guide song is trimmed to.
export-song-add = Add this song when you post: { $title }, { $artist }.
export-song-add-title = Add this song when you post: { $title }.
export-song-add-yours = Add your song.
export-song-add-by = Add your song by { $artist }.
export-song-start-at = Starts at
export-song-comes-in = It comes in at { $time } of the video.
export-song-copy = Copy the name
export-song-open-page = Open its page
export-song-tx = Change the song’s details

# Beats of the song (reels)
beats-tap = Tap the beat
beats-tap-tip = Play the film and mark the beats by pressing T along with the song
beats-tapping = Press T on every beat
beats-pad = Tap
beats-pad-tip = Press here on every beat, or press T
beats-count = { $count ->
    [one] 1 beat
   *[other] { $count } beats
}
beats-even = Even out
beats-even-tip = Set the beats at one steady tempo, up to the end of the film
beats-done = Done
beats-cancel = Cancel
beats-row = Beats
beats-row-tip = Drag a mark to move it. Press Delete to remove it.
beats-remove = Remove beat
beats-remove-tip = Remove the beat that is picked (Delete)
beats-clear = Clear beats
beats-song-moved = The song moved. Move its beats too?
beats-follow = Move the beats
beats-stay = Leave them
beats-cut = Cut to the beat
beats-cut-tip = Put the picked clips one after another, each on the beat. Hold Shift and press another clip to pick several.
beats-cut-ask = How long each clip stays
beats-cut-shown = { $count ->
    [one] A cut on every beat
   *[other] A cut every { $count } beats
}
beats-cut-too-few = There aren’t enough beats after the first clip
beats-cut-cannot = These clips can’t be cut to the beat
beats-tx-tap = Tap the beat
beats-tx-move = Move beat
beats-tx-remove = Remove beat
beats-tx-even = Even out beats
beats-tx-clear = Clear beats
beats-tx-follow = Move beats with the song
beats-tx-cut = Cut to the beat
settings-shortcut-tap = Mark a beat, while tapping
settings-shortcut-several = Pick clips up to another one, with a press
settings-shortcut-no-snap = Drag without snapping, while held
effects-not-drawn = Effects not drawn: { $names }

# Save as template (#264)
save-template-cmd = Save as template
save-template-title = Save as template
save-template-subtitle = Tick which clips and texts people can replace. Your project will not be changed.
save-template-privacy-note = Replaceable clips are left out of the folder so nobody’s footage is published by accident. Only a preview video is an exception.
save-template-guide-note = The guide audio track is never saved — only the song’s title, artist, page, start time and beats.
save-template-close = Close
save-template-name-label = Title
save-template-name-hint = Name this template
save-template-words-en-label = Search words (English)
save-template-words-en-hint = e.g. summer, travel, beat
save-template-words-es-label = Search words (Spanish)
save-template-words-es-hint = e.g. verano, viaje, ritmo
save-template-approved-by-label = Approved by (optional)
save-template-approved-by-hint = Leave blank to save as an unapproved draft
save-template-items-heading = Clips, texts and extras
save-template-replaceable = Replaceable
save-template-part-of-template = Part of template
save-template-from-library = From the Library
save-template-own-work-heading = Confirm your own files
save-template-own-work-hint = Files kept in the template must come from the Library or be your own work.
save-template-own-work-check = This is my own work
save-template-song-heading = Song details
save-template-song-title-label = Song title
save-template-song-title-hint = e.g. Midnight Pulse
save-template-song-artist-label = Artist
save-template-song-artist-hint = e.g. Aria
save-template-song-page-label = Song page
save-template-song-page-hint = https://...
save-template-song-start-label = Starts at
save-template-song-start-hint = 0:42
save-template-save-button = Choose folder and save
save-template-saving = Saving template…
save-template-pick-folder = Choose where to save the template
save-template-saved = Template saved to { $path }.
save-template-err-title = Add a title before saving the template.
save-template-err-title-slug = Include at least one letter or number (A–Z, 0–9) in the title.
save-template-err-words = Add search words in both English and Spanish before saving.
save-template-err-song = Add the song’s title, artist, https:// page and start time (e.g. 0:42) before saving.
save-template-err-no-clips = Tick at least one clip that people can replace.
save-template-err-own-work = Confirm that every non-Library file kept in the template is your own work.
save-template-err-not-video = Only a video output can be saved as a template.
save-template-err-refused = The open project changed before the template could be saved.
save-template-err-bad-reply = Unexpected reply from the local service.
save-template-err-failed = Could not save template: { $reason }

# Bloodshot managed installer & Settings card
service-bloodshot-name = Bloodshot
service-bloodshot-does = 3D & motion graphics
settings-bloodshot-words = bloodshot, 3d, motion graphics, kinetic typography, animation, particles, install, update
service-bloodshot-install = Install Bloodshot
service-bloodshot-install-managed = Install Zonda Copy
service-bloodshot-update = Update Bloodshot
service-bloodshot-repair = Repair Bloodshot
service-bloodshot-check = Check for updates
service-bloodshot-recheck = Recheck
service-bloodshot-installing = Installing…
service-bloodshot-updating = Updating…
service-bloodshot-checking = Checking…
service-bloodshot-installed = Installed
service-bloodshot-update-badge = Update available
service-bloodshot-not-installed = Not installed. Free and runs locally on this computer.
service-bloodshot-ready-version = Installed · v{ $version }. Free and runs locally on this computer.
service-bloodshot-ready-plain = Installed. Free and runs locally on this computer.
service-bloodshot-ready-path-version = Installed on PATH · v{ $version }. Install Zonda’s copy for 1-click updates.
service-bloodshot-ready-path = Installed on PATH. Install Zonda’s copy for 1-click updates.
service-bloodshot-ready-path-readonly-version = Installed on PATH · v{ $version }. Free and runs locally on this computer.
service-bloodshot-ready-path-readonly = Installed on PATH. Free and runs locally on this computer.
service-bloodshot-ready-override-version = Using custom Bloodshot manifest · v{ $version }.
service-bloodshot-ready-override = Using custom Bloodshot manifest.
service-bloodshot-update-detail = Update available: v{ $current } → v{ $available }
service-bloodshot-windows = Prebuilt Windows downloads for Bloodshot are not yet published. Put a local bloodshot.exe on your PATH or configure plugins/bloodshot.json.
service-bloodshot-unsupported = 1-click Bloodshot downloads support Linux x86_64 and macOS arm64. You can still use a local bloodshot on your PATH or plugins/bloodshot.json.
service-bloodshot-why-prerequisite = Bloodshot could not start because a required system library or runtime is missing. Install the missing dependency, then try again.
service-bloodshot-why-prerequisite-lib = Bloodshot could not start because the required system library { $library } is missing. Install { $library }, then try again.
service-bloodshot-why-smoke = Bloodshot did not pass its startup check. Repair or reinstall it, then try again.
service-bloodshot-why-unreachable = Could not reach the Bloodshot download server. Check your internet connection and try again.
service-bloodshot-why-signature = The downloaded Bloodshot package failed cryptographic verification and was discarded.
service-bloodshot-why-checksum = The downloaded Bloodshot package did not match its expected checksum and was discarded.
service-bloodshot-why-revoked = This Bloodshot release has been revoked and was not installed.
service-bloodshot-why-archive = The downloaded Bloodshot archive was invalid or unsafe and was discarded.
service-bloodshot-why-other = Bloodshot installation or update failed. Your existing setup was left untouched. Try again.
chat-composer-hint = Enter to send · Shift+Enter for new line
chat-composer-hint-working = Enter to queue · Mod+Enter to steer · Shift+Enter for new line
chat-composer-hint-working-short = Enter to queue · Mod+Enter to steer
chat-retry-send = Retry
chat-retry-send-tooltip = Try sending this message again
chat-error-dismiss = Dismiss error

# Chats sidebar
chat-sidebar-heading = Chats
chat-sidebar-new = + New
chat-sidebar-search = Search chats…
chat-sidebar-search-none = No chats match that search.
chat-sidebar-search-more = { $count ->
    [one] Showing top results (1 more match)
   *[other] Showing top results ({ $count } more matches)
}
chat-sidebar-group-today = Today
chat-sidebar-group-yesterday = Yesterday
chat-sidebar-group-earlier = Earlier
chat-sidebar-archived-heading = Archived { $count }
chat-sidebar-archived-badge = Archived
chat-sidebar-status-approval = Needs approval
chat-sidebar-status-working = Working…
chat-sidebar-status-interrupted = Interrupted
chat-sidebar-status-failed = Failed
chat-archive = Archive
chat-archive-tooltip = Archive this chat
chat-restore = Restore
chat-restore-tooltip = Restore this chat from archive
chat-archive-failed = Could not update chat archive: { $reason }
chat-turn-continue = Continue
chat-turn-continue-tooltip = Ask the AI to continue this reply
chat-continue-prompt = Continue
chat-message-sent-at = Sent { $time }
chat-message-replied-at = Replied { $time }
time-days-short = { $count }d

# Chat context usage, compaction, and overflow recovery
chat-context-usage-label = { $percent }%
chat-context-usage-warn = { $percent }% · High
chat-context-usage-near-limit = { $percent }% · Nearly full
chat-context-usage-full = { $percent }% · Full
chat-context-usage-tooltip = Context: { $used } / { $total } tokens ({ $percent }%) — Click to compact chat
chat-context-usage-tooltip-disabled = Context: { $used } / { $total } tokens ({ $percent }%)
chat-context-usage-tooltip-breakdown = Context: { $used } / { $total } tokens ({ $percent }%) · Session total: { $input } in, { $output } out — Click to compact chat
chat-context-usage-tooltip-breakdown-disabled = Context: { $used } / { $total } tokens ({ $percent }%) · Session total: { $input } in, { $output } out
chat-compact = Compact
chat-compacting = Compacting…
chat-compact-tooltip = Compact chat into a fresh session with a summary
chat-compact-disabled-running = Wait for the current turn to finish before compacting
chat-compact-disabled-empty = Nothing new to compact yet
chat-compact-failed = Could not compact chat: { $reason }
cmd-chat-compact = Compact chat
chat-compacted-marker = Chat compacted · Fresh session started
chat-auto-compacted-marker = Automatically compacted at { $tokens } tokens
chat-compacting-context = Compacting context…
chat-auto-compact-failed = Could not compact the context automatically. The chat goes on as it was: { $reason }
chat-overflow-banner = Context window is full. Compact this chat to continue in a fresh session with a summary.
chat-overflow-banner-compacted = Context window was full on this turn. The chat was compacted into a fresh session below.
chat-overflow-max-tokens-banner = Reply hit the context limit. Compact this chat and retry in a fresh session.
chat-compact-and-retry = Compact & retry
chat-compact-and-retry-tooltip = Compact this chat into a fresh session and resend your message
chat-compact-retry-missing-attachments = Chat compacted. Re-attach these files before sending: { $names }
chat-compact-retry-missing-attachments-kept-draft = Chat compacted. Your current draft was kept; the earlier message is still in the chat above, and these attachments could not be restored: { $names }
