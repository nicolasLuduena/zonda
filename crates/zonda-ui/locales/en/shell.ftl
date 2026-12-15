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
