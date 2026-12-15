use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rune::tok::motion;
use rune::{App, AppSpec, Cx, El, LiveText, TextEdit, Tx, Waker, col, el, row, text, text_input};

use crate::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, DaemonBridge, DaemonPaths, ReadOnlyMirror,
    RegistryEntry,
};
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::theme::DirectionCTheme;

const WINDOW_W: f32 = 1160.0;
const WINDOW_H: f32 = 720.0;
const MIN_WINDOW_W: f32 = 860.0;
const MIN_WINDOW_H: f32 = 560.0;
const TOP_BAR_H: f32 = 52.0;
const SIDEBAR_W: f32 = 296.0;
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(5);
const HEADLESS_ACTION_TIMEOUT: Duration = Duration::from_secs(3);

/// Custom application launch options parsed from `rune::extra_args()`.
#[derive(Clone, Debug, Default)]
pub struct LaunchConfig {
    pub runtime_dir: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub projects_dir: Option<PathBuf>,
    pub locale: Option<String>,
    pub project: Option<PathBuf>,
    pub new_project_name: Option<String>,
    pub open_folder_path: Option<PathBuf>,
}

impl LaunchConfig {
    pub fn from_extra_args(args: &[String]) -> Self {
        let mut cfg = Self::default();
        let mut i = 0;
        while let Some(arg) = args.get(i) {
            match arg.as_str() {
                "--" => {
                    i += 1;
                    continue;
                }
                "--runtime-dir" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.runtime_dir = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--config-dir" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.config_dir = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--projects-dir" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.projects_dir = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--locale" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.locale = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--project" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.project = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--new-project-name" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.new_project_name = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--open-folder-path" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.open_folder_path = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        cfg
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DaemonStatus {
    Connecting,
    Connected { pid: u32, port: u16 },
    Disconnected(String),
}

struct ShellState {
    catalog: I18nCatalog,
    theme: DirectionCTheme,
    bridge: DaemonBridge,
    projects_dir: Option<PathBuf>,
    status: DaemonStatus,
    ws_live: bool,
    recent_projects: Vec<RegistryEntry>,
    active_mirror: Option<ReadOnlyMirror>,
    switcher_expanded: bool,
    new_project_input: TextEdit,
    open_folder_input: TextEdit,
    next_untitled_index: u32,
    error_banner: Option<String>,
    headless: bool,
    live_metrics: LiveText,
}

impl ShellState {
    fn new(config: LaunchConfig, headless: bool) -> Self {
        let mut catalog = I18nCatalog::bundled().unwrap_or_else(|_| {
            // Bundled en/es `.ftl` files are statically embedded and verified by unit tests;
            // fall back to a minimal empty en catalog only if corrupted.
            I18nCatalog::from_sources([("en", "app-brand-name = Zonda\n")]).unwrap_or_else(|_| {
                std::process::abort()
            })
        });

        if let Some(tag) = config.locale.as_deref() {
            let _ = catalog.set_locale(tag);
        }

        let bootstrap_timeout = if headless {
            BOOTSTRAP_TIMEOUT
        } else {
            Duration::ZERO
        };

        let (bridge, projects_dir, initial_event) = match DaemonPaths::resolve(
            config.runtime_dir.clone(),
            config.config_dir.clone(),
            config.projects_dir.clone(),
        ) {
            Ok(paths) => {
                let pdir = paths.projects_dir.clone();
                let (b, ev) = DaemonBridge::start(paths, config.project.clone(), bootstrap_timeout);
                (b, Some(pdir), ev)
            }
            Err(err) => (
                DaemonBridge::disconnected(),
                None,
                Some(BridgeEvent::Disconnected {
                    reason: err.to_string(),
                }),
            ),
        };

        let mut new_project_input = TextEdit::default();
        if let Some(name) = config.new_project_name {
            new_project_input.text = name;
        }
        let mut open_folder_input = TextEdit::default();
        if let Some(folder) = config.open_folder_path {
            open_folder_input.text = folder.to_string_lossy().into_owned();
        }

        let mut state = Self {
            catalog,
            theme: DirectionCTheme::default(),
            bridge,
            projects_dir,
            status: DaemonStatus::Connecting,
            ws_live: false,
            recent_projects: Vec::new(),
            active_mirror: None,
            switcher_expanded: true,
            new_project_input,
            open_folder_input,
            next_untitled_index: 1,
            error_banner: None,
            headless,
            live_metrics: LiveText::new(String::new()),
        };

        if let Some(ev) = initial_event {
            state.apply_bridge_event(ev);
        }
        state.refresh_live_metrics();
        state
    }

    fn apply_bridge_event(&mut self, event: BridgeEvent) {
        match event {
            BridgeEvent::Connected {
                pid,
                port,
                recent_projects,
                active_mirror,
                ws_live,
            } => {
                self.status = DaemonStatus::Connected { pid, port };
                self.recent_projects = recent_projects;
                self.active_mirror = active_mirror;
                self.ws_live = ws_live;
                self.error_banner = None;
            }
            BridgeEvent::Disconnected { reason } => {
                self.status = DaemonStatus::Disconnected(reason);
                self.ws_live = false;
            }
            BridgeEvent::ProjectsUpdated {
                recent_projects,
                active_mirror,
                ws_live,
            } => {
                self.recent_projects = recent_projects;
                self.active_mirror = active_mirror;
                self.ws_live = ws_live;
                self.error_banner = None;
            }
            BridgeEvent::MirrorSynced { mirror, ws_live } => {
                self.active_mirror = Some(mirror);
                self.ws_live = ws_live;
            }
            BridgeEvent::ActionError { kind, reason } => {
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                let key = match kind {
                    BridgeActionErrorKind::CreateProject => "switcher-create-failed",
                    BridgeActionErrorKind::OpenProject => "switcher-open-failed",
                };
                self.error_banner = Some(self.catalog.lookup_args(key, &args));
            }
        }
        self.refresh_live_metrics();
    }

    fn refresh_live_metrics(&mut self) {
        let rate = self.catalog.lookup("status-refresh-rate");
        let text = match &self.status {
            DaemonStatus::Connected { pid, .. } => {
                if self.headless {
                    // Keep headless snapshot pixels deterministic (no ephemeral OS PID in goldens).
                    let local_label = self.catalog.lookup("shell-daemon-local");
                    format!("{rate} · {local_label}")
                } else {
                    let mut args = FluentArgs::new();
                    args.set("pid", i64::from(*pid));
                    let pid_label = self.catalog.lookup_args("shell-daemon-pid", &args);
                    format!("{rate} · {pid_label}")
                }
            }
            DaemonStatus::Connecting => rate,
            DaemonStatus::Disconnected(_) => rate,
        };
        self.live_metrics.set(text);
    }

    fn dispatch_bridge_command(&mut self, cmd: BridgeCommand) {
        self.error_banner = None;
        if self.headless {
            if let Some(ev) = self.bridge.send_blocking(cmd, HEADLESS_ACTION_TIMEOUT) {
                self.apply_bridge_event(ev);
            }
        } else {
            self.bridge.send_async(cmd);
        }
    }

    fn trigger_new_default_project(&mut self) {
        let trimmed = self.new_project_input.text.trim().to_string();
        let project_name = if trimmed.is_empty() {
            let base = self.catalog.lookup("switcher-default-project-name");
            loop {
                let candidate = if self.next_untitled_index == 1 {
                    base.clone()
                } else {
                    format!("{base} {}", self.next_untitled_index)
                };
                self.next_untitled_index = self.next_untitled_index.saturating_add(1);

                let collides_recent = self
                    .recent_projects
                    .iter()
                    .any(|entry| entry.title == candidate);
                let collides_disk = self
                    .projects_dir
                    .as_ref()
                    .is_some_and(|dir| dir.join(&candidate).exists());
                if !collides_recent && !collides_disk {
                    break candidate;
                }
                if self.next_untitled_index > 10_000 {
                    break candidate;
                }
            }
        } else {
            self.new_project_input.text.clear();
            trimmed
        };
        self.dispatch_bridge_command(BridgeCommand::NewDefaultProject { name: project_name });
    }

    fn trigger_open_folder(&mut self) {
        let trimmed = self.open_folder_input.text.trim().to_string();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            self.dispatch_bridge_command(BridgeCommand::OpenFolder { path });
        }
    }

    fn trigger_switch_project(&mut self, path: PathBuf) {
        self.dispatch_bridge_command(BridgeCommand::SwitchProject { path });
    }

    fn set_locale(&mut self, tag: &str) {
        if self.catalog.set_locale(tag).is_ok() {
            self.refresh_live_metrics();
        }
    }
}

fn setup(s: &mut ShellState, waker: Waker) {
    // Wrap `rune::Waker` (`Arc<dyn Fn() + Send + Sync>`) into an opaque closure; invoke as `waker()`.
    s.bridge.set_waker(Arc::new(move || waker()));
}

fn poll(s: &mut ShellState, _t: f64, tx: &mut Tx) -> bool {
    let events = s.bridge.drain_events();
    if !events.is_empty() {
        for ev in events {
            s.apply_bridge_event(ev);
        }
        return true;
    }
    // Zero-rebuild 120Hz steady state: no structural state changed, skip view() and layout.
    tx.live_only();
    false
}

fn view_top_bar(s: &ShellState) -> El {
    let t = s.theme;
    let brand_name = s.catalog.lookup("app-brand-name");
    let active_title = s
        .active_mirror
        .as_ref()
        .map(|m| m.project().title.clone())
        .unwrap_or_else(|| s.catalog.lookup("switcher-no-project"));
    let has_active = s.active_mirror.is_some();

    let brand_mark = el()
        .key("brand-mark")
        .size(26.0, 26.0)
        .radius(6.0)
        .fill(t.accent_amber)
        .center()
        .a11y_hidden()
        .child(
            text("Z")
                .font(DirectionCTheme::sans(14.0, 700.0))
                .color(t.accent_amber_ink),
        );

    let brand_cluster = row()
        .key("brand-cluster")
        .items_center()
        .gap(9.0)
        .child(brand_mark)
        .child(
            text(brand_name)
                .font(DirectionCTheme::sans(15.0, 700.0))
                .color(t.text_primary),
        );

    let switcher_trigger = row()
        .key("projects-switcher-trigger")
        .role("button")
        .label(active_title.clone())
        .focusable(true)
        .h(32.0)
        .px(12.0)
        .radius(7.0)
        .fill(t.bg_canvas)
        .hover_fill(t.bg_surface_raised)
        .border(
            1.0,
            if s.switcher_expanded {
                t.border_strong
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .gap(8.0)
        .motion(motion::SNAPPY)
        .on_press(|s: &mut ShellState| {
            s.switcher_expanded = !s.switcher_expanded;
        })
        .child(
            el().key("switcher-trigger-dot")
                .size(7.0, 7.0)
                .radius(4.0)
                .fill(if has_active {
                    t.accent_amber
                } else {
                    t.text_muted
                })
                .a11y_hidden(),
        )
        .child(
            text(active_title)
                .w(156.0)
                .truncate()
                .font(DirectionCTheme::sans(12.5, 500.0))
                .color(t.text_primary),
        )
        .child(
            text("v")
                .font(DirectionCTheme::mono_tabular(10.0, 600.0))
                .color(t.text_muted)
                .a11y_hidden(),
        );

    let resolved_locale = s.catalog.resolved_locale().to_string();
    let locale_label = s.catalog.lookup("locale-selector-label");
    let mut locale_row = row()
        .key("locale-switcher")
        .label(locale_label)
        .h(30.0)
        .px(3.0)
        .py(3.0)
        .radius(7.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .items_center()
        .gap(2.0);

    for tag in s.catalog.available_locales() {
        let is_selected = tag == resolved_locale;
        let display = tag.to_uppercase();
        let key_str = format!("locale-btn-{tag}");
        let tag_for_click = tag.clone();
        let btn = el()
            .key(key_str)
            .role("button")
            .label(display.clone())
            .focusable(true)
            .h(24.0)
            .px(9.0)
            .radius(5.0)
            .fill(if is_selected {
                t.bg_surface_raised
            } else {
                t.bg_canvas
            })
            .hover_fill(t.bg_surface_hover)
            .center()
            .motion(motion::SNAPPY)
            .on_press(move |s: &mut ShellState| {
                s.set_locale(&tag_for_click);
            })
            .child(
                text(display)
                    .font(DirectionCTheme::mono_tabular(11.0, 600.0))
                    .color(if is_selected {
                        t.accent_amber
                    } else {
                        t.text_secondary
                    }),
            );
        locale_row = locale_row.child(btn);
    }

    let (dot_color, chip_bg, chip_border, status_text) = match &s.status {
        DaemonStatus::Connected { .. } => (
            t.status_emerald,
            t.status_emerald_soft,
            t.status_emerald.alpha(0.32),
            s.catalog.lookup("status-connected"),
        ),
        DaemonStatus::Connecting => (
            t.accent_amber,
            t.accent_amber_soft,
            t.accent_amber.alpha(0.32),
            s.catalog.lookup("status-connecting"),
        ),
        DaemonStatus::Disconnected(_) => (
            t.status_error,
            t.status_error_soft,
            t.status_error.alpha(0.32),
            s.catalog.lookup("status-disconnected"),
        ),
    };

    let status_chip = row()
        .key("daemon-status-chip")
        .label(status_text.clone())
        .h(30.0)
        .px(11.0)
        .radius(15.0)
        .fill(chip_bg)
        .border(1.0, chip_border)
        .items_center()
        .gap(7.0)
        .child(
            el().key("daemon-status-dot")
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(status_text)
                .font(DirectionCTheme::sans(12.0, 600.0))
                .color(dot_color),
        )
        .child(
            el().key("daemon-status-sep")
                .size(1.0, 12.0)
                .fill(chip_border)
                .a11y_hidden(),
        )
        .child(
            text("")
                .key("daemon-status-metrics")
                .w(88.0)
                .truncate()
                .live_text(&s.live_metrics)
                .font(DirectionCTheme::mono_tabular(11.0, 500.0))
                .color(t.text_secondary),
        );

    let left_group = row()
        .key("top-bar-left")
        .items_center()
        .gap(16.0)
        .child(brand_cluster)
        .child(switcher_trigger);

    let right_group = row()
        .key("top-bar-right")
        .items_center()
        .gap(12.0)
        .child(locale_row)
        .child(status_chip);

    row()
        .key("top-chrome-bar")
        .w_full()
        .h(TOP_BAR_H)
        .px(18.0)
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .child(left_group)
        .child(right_group)
}

fn view_projects_switcher(s: &ShellState) -> El {
    let t = s.theme;
    let projects_heading = s.catalog.lookup("switcher-projects-heading");
    let mut count_args = FluentArgs::new();
    count_args.set("count", s.recent_projects.len() as i64);
    let count_badge = s.catalog.lookup_args("switcher-projects-count", &count_args);

    let new_project_label = s.catalog.lookup("switcher-new-project");
    let new_project_placeholder = s.catalog.lookup("switcher-new-project-placeholder");
    let open_folder_label = s.catalog.lookup("switcher-open-folder");
    let open_folder_placeholder = s.catalog.lookup("switcher-open-folder-placeholder");
    let recent_heading = s.catalog.lookup("switcher-recent-heading");
    let recent_empty = s.catalog.lookup("switcher-recent-empty");
    let active_badge = s.catalog.lookup("switcher-active-badge");

    let header = row()
        .key("switcher-header-row")
        .w_full()
        .items_center()
        .justify_between()
        .child(
            text(projects_heading)
                .font(DirectionCTheme::sans(11.0, 600.0).tracking(0.8))
                .color(t.text_muted),
        )
        .child(
            text(count_badge)
                .font(DirectionCTheme::mono_tabular(11.0, 500.0))
                .color(t.text_secondary),
        );

    let new_name_field = row()
        .key("new-project-input-box")
        .w_full()
        .h(32.0)
        .px(10.0)
        .radius(6.0)
        .fill(t.bg_input)
        .border(1.0, t.border_subtle)
        .items_center()
        .child(
            text_input(&s.new_project_input, DirectionCTheme::sans(12.5, 400.0))
                .key("new-project-name-input")
                .label(new_project_placeholder.clone())
                .single_line()
                .w_full()
                .color(t.text_primary)
                .placeholder(new_project_placeholder, t.text_muted)
                .on_edit(|s: &mut ShellState| &mut s.new_project_input)
                .chain_on_submit(|s: &mut ShellState, _tx| {
                    s.trigger_new_default_project();
                }),
        );

    let btn_new = el()
        .key("btn-new-project")
        .role("button")
        .label(new_project_label.clone())
        .focusable(true)
        .w_full()
        .h(34.0)
        .px(12.0)
        .radius(6.0)
        .fill(t.accent_amber)
        .hover_fill(t.accent_amber_hover)
        .center()
        .motion(motion::SNAPPY)
        .on_press(|s: &mut ShellState| {
            s.trigger_new_default_project();
        })
        .child(
            text(new_project_label)
                .font(DirectionCTheme::sans(12.5, 600.0))
                .color(t.accent_amber_ink),
        );

    let new_project_card = col()
        .key("new-project-card")
        .w_full()
        .px(10.0)
        .py(10.0)
        .radius(8.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .gap(8.0)
        .child(new_name_field)
        .child(btn_new);

    let open_path_field = row()
        .key("open-folder-input-box")
        .w_full()
        .h(32.0)
        .px(10.0)
        .radius(6.0)
        .fill(t.bg_input)
        .border(1.0, t.border_subtle)
        .items_center()
        .child(
            text_input(&s.open_folder_input, DirectionCTheme::mono_tabular(11.5, 400.0))
                .key("open-folder-path-input")
                .label(open_folder_placeholder.clone())
                .single_line()
                .w_full()
                .color(t.text_primary)
                .placeholder(open_folder_placeholder, t.text_muted)
                .on_edit(|s: &mut ShellState| &mut s.open_folder_input)
                .chain_on_submit(|s: &mut ShellState, _tx| {
                    s.trigger_open_folder();
                }),
        );

    let btn_open = el()
        .key("btn-open-folder")
        .role("button")
        .label(open_folder_label.clone())
        .focusable(true)
        .w_full()
        .h(32.0)
        .px(12.0)
        .radius(6.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .border(1.0, t.border_strong)
        .center()
        .motion(motion::SNAPPY)
        .on_press(|s: &mut ShellState| {
            s.trigger_open_folder();
        })
        .child(
            text(open_folder_label)
                .font(DirectionCTheme::sans(12.5, 500.0))
                .color(t.text_primary),
        );

    let open_folder_card = col()
        .key("open-folder-card")
        .w_full()
        .px(10.0)
        .py(10.0)
        .radius(8.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .gap(8.0)
        .child(open_path_field)
        .child(btn_open);

    let active_dir = s
        .active_mirror
        .as_ref()
        .map(|m| m.project_dir().to_string_lossy().into_owned());

    let mut recent_list = col()
        .key("recent-projects-list")
        .w_full()
        .grow(1.0)
        .gap(6.0)
        .child(
            text(recent_heading)
                .font(DirectionCTheme::sans(10.5, 600.0).tracking(0.8))
                .color(t.text_muted),
        );

    if s.recent_projects.is_empty() {
        recent_list = recent_list.child(
            el().key("recent-projects-empty")
                .w_full()
                .px(10.0)
                .py(12.0)
                .radius(7.0)
                .fill(t.bg_canvas)
                .border(1.0, t.border_subtle)
                .child(
                    text(recent_empty)
                        .font(DirectionCTheme::sans(12.0, 400.0))
                        .color(t.text_muted),
                ),
        );
    } else {
        for (idx, entry) in s.recent_projects.iter().take(8).enumerate() {
            let is_active = active_dir.as_deref() == Some(entry.path.as_str());
            let entry_path = PathBuf::from(&entry.path);
            let item_key = format!("recent-project-{idx}");
            let title_text = entry.title.clone();
            let path_display = entry.path.clone();

            let mut title_row = row()
                .key(format!("recent-project-title-row-{idx}"))
                .w_full()
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(
                    row()
                        .key(format!("recent-project-title-left-{idx}"))
                        .items_center()
                        .gap(7.0)
                        .child(
                            el().key(format!("recent-project-dot-{idx}"))
                                .size(6.0, 6.0)
                                .radius(3.0)
                                .fill(if is_active {
                                    t.accent_amber
                                } else {
                                    t.text_muted
                                })
                                .a11y_hidden(),
                        )
                        .child(
                            text(title_text.clone())
                                .w(165.0)
                                .truncate()
                                .font(DirectionCTheme::sans(12.5, if is_active { 600.0 } else { 500.0 }))
                                .color(t.text_primary),
                        ),
                );

            if is_active {
                title_row = title_row.child(
                    el().key(format!("recent-project-active-pill-{idx}"))
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(t.accent_amber_soft)
                        .child(
                            text(active_badge.clone())
                                .font(DirectionCTheme::mono_tabular(10.0, 600.0))
                                .color(t.accent_amber),
                        ),
                );
            }

            let row_btn = col()
                .key(item_key)
                .role("button")
                .label(title_text)
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(7.0)
                .fill(if is_active {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if is_active {
                        t.accent_amber.alpha(0.55)
                    } else {
                        t.border_subtle
                    },
                )
                .gap(3.0)
                .motion(motion::SNAPPY)
                .on_press(move |s: &mut ShellState| {
                    s.trigger_switch_project(entry_path.clone());
                })
                .child(title_row)
                .child(
                    text(path_display)
                        .w(236.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                );

            recent_list = recent_list.child(row_btn);
        }
    }

    col()
        .key("projects-switcher-panel")
        .w(SIDEBAR_W)
        .h_full()
        .px(16.0)
        .py(16.0)
        .fill(t.bg_surface)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border_subtle)
        .gap(12.0)
        .child(header)
        .child(new_project_card)
        .child(open_folder_card)
        .child(recent_list)
}

fn view_workspace_stage(s: &ShellState) -> El {
    let t = s.theme;

    let mut stage = col()
        .key("workspace-stage")
        .grow(1.0)
        .h_full()
        .px(28.0)
        .py(24.0)
        .fill(t.bg_canvas)
        .gap(16.0);

    if let Some(err_msg) = &s.error_banner {
        stage = stage.child(
            el().key("shell-error-banner")
                .w_full()
                .px(14.0)
                .py(10.0)
                .radius(8.0)
                .fill(t.status_error_soft)
                .border(1.0, t.status_error.alpha(0.4))
                .child(
                    text(err_msg.clone())
                        .w_full()
                        .wrap()
                        .font(DirectionCTheme::sans(12.5, 500.0))
                        .color(t.status_error),
                ),
        );
    }

    if let Some(mirror) = &s.active_mirror {
        let proj = mirror.project();
        let mut rev_args = FluentArgs::new();
        rev_args.set("rev", mirror.revision() as i64);
        let rev_label = s.catalog.lookup_args("shell-revision-badge", &rev_args);

        let ws_label = if s.ws_live {
            s.catalog.lookup("stage-ws-live")
        } else {
            s.catalog.lookup("stage-ws-syncing")
        };

        let path_heading = s.catalog.lookup("stage-project-path-label");
        let mirror_heading = s.catalog.lookup("stage-mirror-heading");

        let mut deliv_args = FluentArgs::new();
        deliv_args.set("count", proj.deliverables.len() as i64);
        let deliv_label = s
            .catalog
            .lookup_args("stage-deliverables-count", &deliv_args);

        let mut comp_args = FluentArgs::new();
        comp_args.set("count", proj.compositions.len() as i64);
        let comp_label = s
            .catalog
            .lookup_args("stage-compositions-count", &comp_args);

        let header_badges = row()
            .key("active-project-badges")
            .items_center()
            .gap(8.0)
            .child(
                el().key("active-revision-badge")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(t.accent_amber_soft)
                    .border(1.0, t.accent_amber.alpha(0.35))
                    .child(
                        text(rev_label)
                            .font(DirectionCTheme::mono_tabular(11.5, 600.0))
                            .color(t.accent_amber),
                    ),
            )
            .child(
                row()
                    .key("active-ws-badge")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(t.status_emerald_soft)
                    .border(1.0, t.status_emerald.alpha(0.35))
                    .items_center()
                    .gap(6.0)
                    .child(
                        el().key("active-ws-dot")
                            .size(6.0, 6.0)
                            .radius(3.0)
                            .fill(t.status_emerald)
                            .a11y_hidden(),
                    )
                    .child(
                        text(ws_label)
                            .font(DirectionCTheme::mono_tabular(11.5, 600.0))
                            .color(t.status_emerald),
                    ),
            );

        let card_top = row()
            .key("active-project-header")
            .w_full()
            .items_center()
            .justify_between()
            .child(
                text(proj.title.clone())
                    .key("active-project-title")
                    .font(DirectionCTheme::sans(21.0, 600.0))
                    .color(t.text_primary),
            )
            .child(header_badges);

        let path_box = col()
            .key("active-project-path-box")
            .w_full()
            .px(14.0)
            .py(11.0)
            .radius(8.0)
            .fill(t.bg_canvas)
            .border(1.0, t.border_subtle)
            .gap(4.0)
            .child(
                text(path_heading)
                    .font(DirectionCTheme::sans(10.5, 600.0).tracking(0.8))
                    .color(t.text_muted),
            )
            .child(
                text(mirror.project_dir().to_string_lossy().into_owned())
                    .w(620.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(12.0, 400.0))
                    .color(t.text_secondary),
            );

        let stats_row = row()
            .key("active-mirror-stats")
            .w_full()
            .gap(12.0)
            .child(
                col()
                    .key("mirror-deliverables-tile")
                    .grow(1.0)
                    .px(14.0)
                    .py(12.0)
                    .radius(8.0)
                    .fill(t.bg_canvas)
                    .border(1.0, t.border_subtle)
                    .gap(4.0)
                    .child(
                        text(mirror_heading.clone())
                            .font(DirectionCTheme::sans(10.0, 600.0).tracking(0.8))
                            .color(t.text_muted),
                    )
                    .child(
                        text(deliv_label)
                            .font(DirectionCTheme::mono_tabular(13.5, 600.0))
                            .color(t.text_primary),
                    ),
            )
            .child(
                col()
                    .key("mirror-compositions-tile")
                    .grow(1.0)
                    .px(14.0)
                    .py(12.0)
                    .radius(8.0)
                    .fill(t.bg_canvas)
                    .border(1.0, t.border_subtle)
                    .gap(4.0)
                    .child(
                        text(mirror_heading)
                            .font(DirectionCTheme::sans(10.0, 600.0).tracking(0.8))
                            .color(t.text_muted),
                    )
                    .child(
                        text(comp_label)
                            .font(DirectionCTheme::mono_tabular(13.5, 600.0))
                            .color(t.text_primary),
                    ),
            );

        let project_card = col()
            .key("active-project-card")
            .w_full()
            .px(22.0)
            .py(20.0)
            .radius(10.0)
            .fill(t.bg_surface)
            .border(1.0, t.border_subtle)
            .gap(16.0)
            .child(card_top)
            .child(path_box)
            .child(stats_row);

        stage = stage.child(project_card);
    } else {
        let empty_title = s.catalog.lookup("stage-empty-title");
        let empty_subtitle = s.catalog.lookup("stage-empty-subtitle");

        let empty_card = col()
            .key("stage-empty-card")
            .w(520.0)
            .px(28.0)
            .py(26.0)
            .radius(10.0)
            .fill(t.bg_surface)
            .border(1.0, t.border_subtle)
            .gap(12.0)
            .child(
                el().key("stage-empty-accent-bar")
                    .size(36.0, 4.0)
                    .radius(2.0)
                    .fill(t.accent_amber)
                    .a11y_hidden(),
            )
            .child(
                text(empty_title)
                    .font(DirectionCTheme::sans(20.0, 600.0))
                    .color(t.text_primary),
            )
            .child(
                text(empty_subtitle)
                    .w_full()
                    .wrap()
                    .font(DirectionCTheme::sans(13.5, 400.0).lh(20.0))
                    .color(t.text_secondary),
            );

        stage = stage.center().child(empty_card);
    }

    stage
}

fn view(s: &ShellState, _cx: &mut Cx<ShellState>) -> El {
    let t = s.theme;
    let mut body = row()
        .key("shell-body")
        .w_full()
        .grow(1.0);

    if s.switcher_expanded {
        body = body.child(view_projects_switcher(s));
    }
    body = body.child(view_workspace_stage(s));

    col()
        .key("zonda-shell-root")
        .w_full()
        .h_full()
        .fill(t.bg_canvas)
        .child(view_top_bar(s))
        .child(body)
}

/// Launches the native 120Hz `anomalyco/rune` Zonda desktop shell (or headless tooling run).
pub fn run_shell() {
    let headless = rune::is_headless();
    let config = LaunchConfig::from_extra_args(rune::extra_args());

    // Use Rune's embedded Inter in headless mode so snapshots are pixel-deterministic across
    // local RADV and CI lavapipe; use system monospace in live desktop windows.
    let families = if headless {
        ("Inter", "Inter")
    } else {
        ("Inter", "ui-monospace")
    };

    let spec = AppSpec {
        min_size: Some((MIN_WINDOW_W, MIN_WINDOW_H)),
        families,
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::without_init("Zonda", (WINDOW_W, WINDOW_H), view)
    };

    App::new_with(spec, move || ShellState::new(config.clone(), headless)).run();
}
