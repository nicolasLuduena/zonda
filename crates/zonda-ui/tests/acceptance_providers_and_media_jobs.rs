//! Frozen acceptance tests for Issue #136 (`zonda-ui` Providers / Keys masked secret drawer state,
//! Fluent BCP-47 `en`/`es` localization, live Media Jobs progress/cancel state, and `DaemonBridge`
//! roundtrip with `0600` persistence and zero secret leakage).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::init_project_in_dir;
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths,
    MediaJobRecord, MediaJobState, SecretInput, SecretMetadata,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::providers::{
    MASKED_SECRET_DISPLAY, MAX_TRACKED_MEDIA_JOBS, MediaJobsState, ProvidersDrawerState,
    mask_secret_display, media_job_progress_percent, media_job_state_key,
};

const RAW_UI_SECRET: &str = "sk-ui-topsecret-never-leak-7777";

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    static BUILT_ZONDAD: OnceLock<PathBuf> = OnceLock::new();
    BUILT_ZONDAD
        .get_or_init(|| {
            let current = std::env::current_exe().expect("current_exe");
            let target_profile = current
                .parent()
                .and_then(|p| {
                    if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                        p.parent()
                    } else {
                        Some(p)
                    }
                })
                .expect("target profile dir");
            let candidate = target_profile.join(if cfg!(windows) {
                "zondad.exe"
            } else {
                "zondad"
            });

            let is_ci_prebuilt = std::env::var("ZONDA_UI_HEADLESS_TIER")
                .map(|v| v.eq_ignore_ascii_case("ci"))
                .unwrap_or(false)
                && candidate.is_file();
            if is_ci_prebuilt {
                return candidate;
            }

            let root = repo_root();
            let mut cmd = Command::new("cargo");
            cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
                .current_dir(&root);
            if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
                cmd.arg("--release");
            }
            let out = cmd.output().expect("build zondad binary");
            assert!(
                out.status.success(),
                "building zondad failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                candidate.is_file(),
                "expected built zondad binary at {}",
                candidate.display()
            );
            candidate
        })
        .clone()
}

fn sample_media_job(job_id: &str, state: MediaJobState) -> MediaJobRecord {
    MediaJobRecord {
        job_id: job_id.to_string(),
        project_dir: "/tmp/zonda-proj".to_string(),
        tool_id: "user.cloud.image".to_string(),
        tool_kind: "image_gen".to_string(),
        backend_kind: "http_async".to_string(),
        state,
        created_at: "2026-12-20T00:00:00Z".to_string(),
        updated_at: "2026-12-20T00:00:01Z".to_string(),
    }
}

#[test]
fn fluent_i18n_localizes_all_providers_and_media_jobs_copy_in_en_and_es() {
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let required_translated_keys = [
        "providers-open-button",
        "providers-drawer-title",
        "providers-drawer-close",
        "providers-keys-heading",
        "providers-keys-empty",
        "providers-key-name-label",
        "providers-key-value-label",
        "providers-key-save-button",
        "providers-key-delete-button",
        "providers-key-present-badge",
        "providers-key-invalid-name",
        "providers-key-empty-value",
        "media-jobs-heading",
        "media-jobs-empty",
        media_job_state_key(&MediaJobState::Queued),
        media_job_state_key(&MediaJobState::Running { progress: 0.5 }),
        media_job_state_key(&MediaJobState::Succeeded {
            asset_id: "a1".to_string(),
            relative_path: "assets/a1.png".to_string(),
        }),
        media_job_state_key(&MediaJobState::Failed {
            reason: "err".to_string(),
        }),
        media_job_state_key(&MediaJobState::Cancelled),
        "media-job-cancel-button",
    ];

    for key in required_translated_keys {
        let en = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("en catalog missing Fluent key `{key}`"));
        let es = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("es catalog missing Fluent key `{key}`"));
        assert!(!en.trim().is_empty() && en != key);
        assert!(!es.trim().is_empty() && es != key);
        assert!(
            !en.contains('\u{2068}') && !en.contains('\u{2069}'),
            "en key `{key}` leaked bidi isolates: {en:?}"
        );
        assert!(
            !es.contains('\u{2068}') && !es.contains('\u{2069}'),
            "es key `{key}` leaked bidi isolates: {es:?}"
        );
        assert_ne!(
            en, es,
            "Fluent key `{key}` must be localized differently in en (`{en}`) and es (`{es}`)"
        );
    }

    // Parameterized keys interpolate cleanly in both `en` and `es`.
    let mut key_args = FluentArgs::new();
    key_args.set("key", "OPENAI_API_KEY");
    let en_saved = catalog.lookup_for("en", "providers-key-saved-notice", Some(&key_args));
    let es_saved = catalog.lookup_for("es", "providers-key-saved-notice", Some(&key_args));
    assert!(en_saved.contains("OPENAI_API_KEY") && es_saved.contains("OPENAI_API_KEY"));
    assert_ne!(en_saved, es_saved);

    let en_deleted = catalog.lookup_for("en", "providers-key-deleted-notice", Some(&key_args));
    let es_deleted = catalog.lookup_for("es", "providers-key-deleted-notice", Some(&key_args));
    assert!(en_deleted.contains("OPENAI_API_KEY") && es_deleted.contains("OPENAI_API_KEY"));
    assert_ne!(en_deleted, es_deleted);

    let mut pct_args = FluentArgs::new();
    pct_args.set("percent", 75i64);
    let en_pct = catalog.lookup_for("en", "media-job-progress-percent", Some(&pct_args));
    let es_pct = catalog.lookup_for("es", "media-job-progress-percent", Some(&pct_args));
    assert!(en_pct.contains("75") && es_pct.contains("75"));

    let mut count_args = FluentArgs::new();
    count_args.set("count", 2i64);
    let en_active = catalog.lookup_for("en", "media-job-active-indicator", Some(&count_args));
    let es_active = catalog.lookup_for("es", "media-job-active-indicator", Some(&count_args));
    assert!(en_active.contains('2') && es_active.contains('2'));
    assert_ne!(en_active, es_active);
}

#[test]
fn providers_drawer_and_media_jobs_state_enforce_masking_redaction_and_monotonic_jobs() {
    // 1. Drawer starts closed so existing desktop goldens remain untouched.
    let mut drawer = ProvidersDrawerState::new();
    assert!(!drawer.is_open());
    assert!(drawer.secrets().is_empty());
    assert_eq!(mask_secret_display(0), "");
    assert_eq!(mask_secret_display(16), MASKED_SECRET_DISPLAY);

    drawer.open();
    assert!(drawer.is_open());

    // 2. Typing a raw secret keeps display strictly masked and Debug strictly redacted.
    drawer.set_key_input("OPENAI_API_KEY".to_string());
    drawer.set_value_input(RAW_UI_SECRET.to_string());
    assert_eq!(drawer.key_input(), "OPENAI_API_KEY");

    let masked = drawer.masked_value_display();
    assert!(!masked.is_empty());
    assert!(
        !masked.contains("sk-ui") && !masked.contains("7777") && !masked.contains(RAW_UI_SECRET),
        "masked_value_display must NEVER reveal raw secret characters: {masked:?}"
    );
    let drawer_dbg = format!("{drawer:?}");
    assert!(
        !drawer_dbg.contains(RAW_UI_SECRET) && !drawer_dbg.contains("topsecret"),
        "ProvidersDrawerState Debug leaked raw secret: {drawer_dbg}"
    );

    // 3. take_pending_secret extracts validated (key, SecretInput) and clears internal buffers.
    let (key, secret_input) = drawer
        .take_pending_secret()
        .expect("valid pending secret must submit");
    assert_eq!(key, "OPENAI_API_KEY");
    assert_eq!(secret_input.as_str(), RAW_UI_SECRET);
    assert!(drawer.key_input().is_empty());
    assert!(drawer.masked_value_display().is_empty());

    let input_dbg = format!("{secret_input:?}");
    assert!(
        !input_dbg.contains(RAW_UI_SECRET) && input_dbg.contains("[REDACTED]"),
        "SecretInput Debug must redact value: {input_dbg}"
    );
    let cmd = BridgeCommand::SetSecret {
        key: key.clone(),
        value: secret_input,
    };
    let cmd_dbg = format!("{cmd:?}");
    assert!(
        !cmd_dbg.contains(RAW_UI_SECRET) && !cmd_dbg.contains("topsecret"),
        "BridgeCommand::SetSecret Debug leaked raw secret: {cmd_dbg}"
    );

    // 4. Closing drawer clears any unsent raw secret input buffer immediately.
    drawer.set_key_input("TEMP_KEY".to_string());
    drawer.set_value_input(RAW_UI_SECRET.to_string());
    drawer.close();
    assert!(!drawer.is_open());
    assert!(drawer.masked_value_display().is_empty());
    assert!(drawer.toggle());
    assert!(drawer.is_open());

    // 5. Invalid key names and empty values rejected with Fluent error keys.
    for bad_key in ["", "   ", "../evil", "bad/key", "bad key", "key:colon"] {
        drawer.set_key_input(bad_key.to_string());
        drawer.set_value_input("valid-secret-value".to_string());
        assert_eq!(
            drawer.take_pending_secret(),
            Err("providers-key-invalid-name"),
            "invalid secret key `{bad_key:?}` must be rejected"
        );
    }
    drawer.set_key_input("VALID_KEY".to_string());
    drawer.set_value_input("   ".to_string());
    assert_eq!(
        drawer.take_pending_secret(),
        Err("providers-key-empty-value")
    );

    // Metadata list tracking + status/error feedback.
    drawer.set_secrets(vec![SecretMetadata {
        key: "OPENAI_API_KEY".to_string(),
        present: true,
        masked_preview: MASKED_SECRET_DISPLAY.to_string(),
        updated_at: "2026-12-20T00:00:00Z".to_string(),
    }]);
    assert!(drawer.has_secret("OPENAI_API_KEY"));
    assert!(!drawer.has_secret("OTHER_KEY"));
    drawer.set_status_message(Some("Saved".to_string()));
    assert_eq!(drawer.status_message(), Some("Saved"));
    drawer.set_error_message(Some("Failed".to_string()));
    assert_eq!(drawer.error_message(), Some("Failed"));

    // 6. MediaJobsState: hidden by default (no active jobs), monotonic progress, absorbing terminals, bounded.
    let mut jobs = MediaJobsState::new();
    assert!(!jobs.has_active_jobs());
    assert!(jobs.active_jobs().is_empty());

    assert_eq!(media_job_progress_percent(&MediaJobState::Queued), 0);
    assert_eq!(
        media_job_progress_percent(&MediaJobState::Running { progress: 0.42 }),
        42
    );
    assert_eq!(
        media_job_progress_percent(&MediaJobState::Running { progress: 1.5 }),
        100
    );
    assert_eq!(
        media_job_progress_percent(&MediaJobState::Succeeded {
            asset_id: "a1".to_string(),
            relative_path: "assets/a1.png".to_string(),
        }),
        100
    );
    assert_eq!(media_job_progress_percent(&MediaJobState::Cancelled), 0);

    jobs.upsert_job(sample_media_job("mjob-1", MediaJobState::Queued));
    assert!(jobs.has_active_jobs());
    assert_eq!(jobs.active_jobs().len(), 1);

    jobs.upsert_job(sample_media_job(
        "mjob-1",
        MediaJobState::Running { progress: 0.5 },
    ));
    assert_eq!(
        jobs.jobs()[0].state,
        MediaJobState::Running { progress: 0.5 }
    );

    // Out-of-order lower progress or Queued must not regress active Running job.
    jobs.upsert_job(sample_media_job("mjob-1", MediaJobState::Queued));
    jobs.upsert_job(sample_media_job(
        "mjob-1",
        MediaJobState::Running { progress: 0.2 },
    ));
    assert_eq!(
        jobs.jobs()[0].state,
        MediaJobState::Running { progress: 0.5 }
    );

    // Terminal Succeeded is strictly absorbing.
    jobs.upsert_job(sample_media_job(
        "mjob-1",
        MediaJobState::Succeeded {
            asset_id: "media-1".to_string(),
            relative_path: "assets/media-1.png".to_string(),
        },
    ));
    assert!(!jobs.has_active_jobs());
    jobs.upsert_job(sample_media_job(
        "mjob-1",
        MediaJobState::Running { progress: 0.9 },
    ));
    assert!(matches!(
        jobs.jobs()[0].state,
        MediaJobState::Succeeded { .. }
    ));

    // Bounded capacity at MAX_TRACKED_MEDIA_JOBS.
    for i in 0..(MAX_TRACKED_MEDIA_JOBS + 16) {
        jobs.upsert_job(sample_media_job(
            &format!("bulk-mjob-{i}"),
            MediaJobState::Cancelled,
        ));
    }
    assert!(jobs.jobs().len() <= MAX_TRACKED_MEDIA_JOBS);

    jobs.replace_jobs(vec![sample_media_job("mjob-x", MediaJobState::Queued)]);
    assert!(jobs.has_active_jobs());
    jobs.clear_for_project_switch();
    assert!(jobs.jobs().is_empty());
    assert!(!jobs.has_active_jobs());
}

#[tokio::test]
async fn daemon_bridge_persists_secrets_with_0600_masked_responses_and_rejects_traversal() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (proj_dir, _) = init_project_in_dir(
        &projects_dir.join("ui-providers-proj"),
        "UI Providers Test",
        "2026-12-20T00:00:00Z",
    )
    .expect("init project");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    // 1. Direct DaemonConnection rejects traversal paths before hitting network.
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    assert!(
        conn.list_secrets(Some(Path::new("../escape")))
            .await
            .is_err()
    );
    assert!(
        conn.set_secret("OPENAI_API_KEY", RAW_UI_SECRET, Some(Path::new("../escape")))
            .await
            .is_err()
    );
    assert!(
        conn.check_secret("OPENAI_API_KEY", Some(Path::new("../escape")))
            .await
            .is_err()
    );
    assert!(
        conn.delete_secret("OPENAI_API_KEY", Some(Path::new("../escape")))
            .await
            .is_err()
    );
    assert!(conn.list_media_jobs(Path::new("../escape")).await.is_err());
    assert!(
        conn.cancel_media_job(Path::new("../escape"), "job-1")
            .await
            .is_err()
    );

    // 2. DaemonBridge roundtrip for Secrets & Media Jobs.
    let (bridge, initial) = DaemonBridge::start(paths, Some(proj_dir.clone()), Duration::from_secs(5));
    assert!(
        matches!(initial, Some(BridgeEvent::Connected { ws_live: true, .. })),
        "expected Connected bridge with live WS, got {initial:?}"
    );

    let list0 = bridge.send_blocking(BridgeCommand::ListSecrets, Duration::from_secs(3));
    match list0 {
        Some(BridgeEvent::SecretsLoaded { secrets }) => assert!(secrets.is_empty()),
        other => panic!("expected empty SecretsLoaded, got {other:?}"),
    }

    // Invalid key returns structured BridgeEvent::ActionError { kind: Secrets, .. }.
    let bad_ev = bridge.send_blocking(
        BridgeCommand::SetSecret {
            key: "../bad".to_string(),
            value: SecretInput::new(RAW_UI_SECRET),
        },
        Duration::from_secs(3),
    );
    assert!(
        matches!(
            bad_ev,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::Secrets,
                ..
            })
        ),
        "expected ActionError(Secrets) for invalid key, got {bad_ev:?}"
    );

    // Valid SetSecret saves to `<config_dir>/secrets.json` (0600) and never leaks raw secret.
    let saved_ev = bridge.send_blocking(
        BridgeCommand::SetSecret {
            key: "OPENAI_API_KEY".to_string(),
            value: SecretInput::new(RAW_UI_SECRET),
        },
        Duration::from_secs(3),
    );
    let saved_dbg = format!("{saved_ev:?}");
    assert!(
        !saved_dbg.contains(RAW_UI_SECRET) && !saved_dbg.contains("topsecret"),
        "BridgeEvent::SecretSaved leaked raw secret: {saved_dbg}"
    );
    match saved_ev {
        Some(BridgeEvent::SecretSaved { key, secrets }) => {
            assert_eq!(key, "OPENAI_API_KEY");
            assert_eq!(secrets.len(), 1);
            assert!(secrets[0].present);
            assert!(!secrets[0].masked_preview.contains(RAW_UI_SECRET));
        }
        other => panic!("expected SecretSaved, got {other:?}"),
    }

    let secrets_file = config_dir.join("secrets.json");
    assert!(secrets_file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&secrets_file)
            .expect("secrets meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Raw secret must NEVER be written anywhere inside `<project_dir>`.
    let zonda_json = fs::read_to_string(proj_dir.join("zonda.json")).expect("read zonda.json");
    assert!(!zonda_json.contains(RAW_UI_SECRET));
    assert!(!proj_dir.join("secrets.json").exists());

    assert!(
        conn.check_secret("OPENAI_API_KEY", Some(&config_dir))
            .await
            .expect("check present secret")
    );
    assert!(
        !conn
            .check_secret("MISSING_KEY", Some(&config_dir))
            .await
            .expect("check absent secret")
    );

    // DeleteSecret removes key.
    let deleted_ev = bridge.send_blocking(
        BridgeCommand::DeleteSecret {
            key: "OPENAI_API_KEY".to_string(),
        },
        Duration::from_secs(3),
    );
    match deleted_ev {
        Some(BridgeEvent::SecretDeleted {
            key,
            deleted,
            secrets,
        }) => {
            assert_eq!(key, "OPENAI_API_KEY");
            assert!(deleted);
            assert!(secrets.is_empty());
        }
        other => panic!("expected SecretDeleted, got {other:?}"),
    }
    assert!(
        !conn
            .check_secret("OPENAI_API_KEY", Some(&config_dir))
            .await
            .expect("check deleted secret")
    );

    // ListMediaJobs returns empty initially and CancelMediaJob on unknown job returns ActionError(MediaJob).
    let jobs_ev = bridge.send_blocking(BridgeCommand::ListMediaJobs, Duration::from_secs(3));
    match jobs_ev {
        Some(BridgeEvent::MediaJobsLoaded { jobs }) => assert!(jobs.is_empty()),
        other => panic!("expected empty MediaJobsLoaded, got {other:?}"),
    }
    let cancel_err = bridge.send_blocking(
        BridgeCommand::CancelMediaJob {
            project_dir: proj_dir.clone(),
            job_id: "nonexistent-job".to_string(),
        },
        Duration::from_secs(3),
    );
    assert!(
        matches!(
            cancel_err,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::MediaJob,
                ..
            })
        ),
        "cancelling missing media job must return ActionError(MediaJob), got {cancel_err:?}"
    );

    conn.shutdown().await.expect("shutdown zondad");
}
