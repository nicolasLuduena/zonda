use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::time::Duration;

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_acp::{AgentEvent, AgentProfileKind, StopReason, find_mock_acp_binary};
use zonda_doc::{VariableId, VariableValue, init_project_in_dir};
use zonda_plugin::{
    BRAND_KIT_MANIFEST_FILE_NAME, BRAND_KIT_VOICE_NOTES_VARIABLE_ID, BUILTIN_BRAND_KIT_COBALT_ID,
    BUILTIN_BRAND_KIT_STUDIO_ID, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    SKILL_ID_AD_VARIANT_MATRIX, SKILL_ID_DESIGN_CHEAT_SHEET, SKILL_ID_HOOK_WRITER,
    SKILL_ID_REPURPOSER, SKILL_ID_VISUAL_BRAND_QA, SKILLS_DIR_NAME, SkillStateScope,
};
use zonda_proto::{Command as ProtoCommand, Transaction};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, MCP_ENDPOINT_PATH,
    PROJECT_LOCALE_EXT_NAMESPACE, RunningDaemon, WsEventStream, WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below workspace root")
        .to_path_buf()
}

fn ensure_mock_acp_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_acp_binary() {
            return found;
        }
        let status = ProcessCommand::new("cargo")
            .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(repo_root())
            .status()
            .expect("build zonda-mock-acp binary");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate zonda-mock-acp")
    })
    .clone()
}

async fn spawn_test_daemon(
    runtime_dir: PathBuf,
    config_dir: PathBuf,
    projects_dir: PathBuf,
) -> RunningDaemon {
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::create_dir_all(&projects_dir).expect("create projects dir");

    start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad")
}

fn write_file_creating_parents(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write file");
}

async fn set_project_locale(client: &DaemonClient, project_dir: &Path, locale: &str) {
    let tx = Transaction::new(
        format!("Set project locale {locale}"),
        vec![ProtoCommand::SetProjectExt {
            namespace: PROJECT_LOCALE_EXT_NAMESPACE.to_string(),
            value: Some(json!(locale)),
        }],
    )
    .expect("build locale tx");
    client
        .dispatch_tx(project_dir, tx)
        .await
        .expect("commit locale tx");
}

async fn run_echo_context_turn(
    client: &DaemonClient,
    ws: &mut WsEventStream,
    project_dir: &str,
    thread_id: &str,
) -> Value {
    let prompt_resp = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_dir.to_string(),
            thread_id: thread_id.to_string(),
            prompt: "[acp-echo-context]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send echo context prompt");

    let mut text = String::new();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("WS timeout waiting for AgentEvent")
            .expect("WS stream open")
            .expect("WS frame decode");
        if let WsServerMessage::AgentEvent {
            project_dir: ev_proj,
            thread_id: ev_thread,
            turn_id,
            event,
            ..
        } = msg
            && ev_proj == project_dir
            && ev_thread == thread_id
            && turn_id == prompt_resp.turn_id
        {
            match event {
                AgentEvent::MessageChunk { text: chunk } => text.push_str(&chunk),
                AgentEvent::TurnCompleted { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    break;
                }
                AgentEvent::TurnFailed { error } => {
                    panic!("echo context turn failed unexpectedly: {error}");
                }
                _ => {}
            }
        }
    }

    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("failed to parse echoed ACP context JSON ({err}): {text}"))
}

async fn call_mcp_reload_plugins(port: u16, token: &str, project_dir: &Path) -> Value {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback MCP");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "tools/call",
        "params": {
            "name": "reload_plugins",
            "arguments": {
                "project_dir": project_dir.to_string_lossy()
            }
        }
    }))
    .expect("serialize mcp call");

    let req = Request::builder()
        .method(Method::POST)
        .uri(MCP_ENDPOINT_PATH)
        .header(HOST, format!("127.0.0.1:{port}"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("build mcp request");

    let resp = sender.send_request(req).await.expect("send mcp request");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect mcp body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("parse mcp response json")
}

#[tokio::test]
async fn acp_session_injects_active_skills_brand_kit_and_locale_for_en_and_es_projects() {
    let mock_bin = ensure_mock_acp_binary();
    let mock_bin_str = mock_bin.to_string_lossy().into_owned();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let (en_dir, _) = init_project_in_dir(
        &projects_dir.join("campaign-en"),
        "Launch Campaign EN",
        "2026-12-15T10:00:00Z",
    )
    .expect("init en project");
    let (es_dir, _) = init_project_in_dir(
        &projects_dir.join("campaign-es"),
        "Campaña Lanzamiento ES",
        "2026-12-15T10:00:00Z",
    )
    .expect("init es project");
    let (fr_dir, _) = init_project_in_dir(
        &projects_dir.join("campaign-fr"),
        "Campagne Lancement FR",
        "2026-12-15T10:00:00Z",
    )
    .expect("init fr project");

    // Global skill override for `visual-brand-qa` and project-local override for `hook-writer` on EN.
    write_file_creating_parents(
        &config_dir.join(SKILLS_DIR_NAME).join("visual-brand-qa.md"),
        "---\nid: visual-brand-qa\nname: Global Brand QA Override\n---\n\nGLOBAL-QA-MARKER: verify WCAG contrast >= 4.5:1.\n",
    );
    write_file_creating_parents(
        &en_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("hook-writer.md"),
        "---\nid: hook-writer\nname: EN Project Hook Override\n---\n\nPROJECT-HOOK-OVERRIDE-EN: lead with 1-sentence measurable proof.\n",
    );

    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Configure explicit BCP-47 locales (`en`, `es`, `fr-CA`) via `Project.ext["zonda.locale"]`.
    set_project_locale(&client, &en_dir, "en").await;
    set_project_locale(&client, &es_dir, "es").await;
    set_project_locale(&client, &fr_dir, "fr-CA").await;

    // Disable `repurposer` globally (persisted in skills-state.json) and `ad-variant-matrix`
    // per-project on `en_dir` (persisted in `zonda.json` `ext["zonda.skills"]`).
    client
        .set_skill_enabled(
            SKILL_ID_REPURPOSER,
            false,
            SkillStateScope::Global,
            Some(&en_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable repurposer globally");
    client
        .set_skill_enabled(
            SKILL_ID_AD_VARIANT_MATRIX,
            false,
            SkillStateScope::Project,
            Some(&en_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable ad-variant-matrix in EN project");

    // Apply different built-in Brand Kits on EN (`studio-ember`) and ES (`cobalt-signal`).
    client
        .apply_brand_kit(&en_dir, BUILTIN_BRAND_KIT_STUDIO_ID, Some(&config_dir))
        .await
        .expect("apply studio-ember on EN");
    client
        .apply_brand_kit(&es_dir, BUILTIN_BRAND_KIT_COBALT_ID, Some(&config_dir))
        .await
        .expect("apply cobalt-signal on ES");

    // --- Inspect EN project ACP session context ---
    let en_str = en_dir.to_string_lossy().into_owned();
    let mut ws_en = client
        .connect_ws(Some(&en_dir))
        .await
        .expect("connect WS EN");
    let _ = ws_en.next_message().await;

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: en_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("en-thread".to_string()),
            title: Some("EN Session".to_string()),
            program: Some(mock_bin_str.clone()),
            args: None,
        })
        .await
        .expect("start EN thread");

    let en_echo = run_echo_context_turn(&client, &mut ws_en, &en_str, "en-thread").await;
    let en_initial = &en_echo["initial_context"];
    let en_text = en_echo["turn_context_text"]
        .as_str()
        .expect("EN turn context text");

    assert_eq!(en_initial["locale"].as_str(), Some("en"));
    assert!(en_text.contains("Locale: en"));

    let en_skills = en_initial["skills"].as_array().expect("EN skills array");
    let en_skill_ids: Vec<&str> = en_skills
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    // (a) Disabled skills (`repurposer` global, `ad-variant-matrix` project) are strictly absent.
    assert!(
        !en_skill_ids.contains(&SKILL_ID_REPURPOSER),
        "globally disabled skill must be absent: {en_skill_ids:?}"
    );
    assert!(
        !en_skill_ids.contains(&SKILL_ID_AD_VARIANT_MATRIX),
        "project-disabled skill must be absent: {en_skill_ids:?}"
    );
    assert!(!en_text.contains(SKILL_ID_REPURPOSER));
    assert!(!en_text.contains(SKILL_ID_AD_VARIANT_MATRIX));

    // (b) Project-local override replaced built-in `hook-writer`; global override replaced `visual-brand-qa`;
    //     built-in `design-cheat-sheet` remains enabled by default.
    assert_eq!(
        en_skill_ids,
        vec![
            SKILL_ID_DESIGN_CHEAT_SHEET,
            SKILL_ID_HOOK_WRITER,
            SKILL_ID_VISUAL_BRAND_QA
        ]
    );
    let en_hw = en_skills
        .iter()
        .find(|s| s["id"].as_str() == Some(SKILL_ID_HOOK_WRITER))
        .expect("EN hook-writer");
    assert_eq!(en_hw["source"].as_str(), Some("project"));
    assert!(
        en_hw["body"]
            .as_str()
            .expect("hw body")
            .contains("PROJECT-HOOK-OVERRIDE-EN")
    );
    assert!(en_text.contains("PROJECT-HOOK-OVERRIDE-EN"));
    assert!(
        !en_text.contains("Generate 5 Distinct Hook Angles"),
        "built-in hook-writer body must be replaced by project override"
    );
    let en_qa = en_skills
        .iter()
        .find(|s| s["id"].as_str() == Some(SKILL_ID_VISUAL_BRAND_QA))
        .expect("EN visual-brand-qa");
    assert_eq!(en_qa["source"].as_str(), Some("global"));
    assert!(en_text.contains("GLOBAL-QA-MARKER"));

    // (c) Active Brand Kit (`studio-ember`) voice notes and bound tokens appear accurately.
    let en_kit = &en_initial["brand_kit"];
    assert_eq!(
        en_kit["brand_kit_id"].as_str(),
        Some(BUILTIN_BRAND_KIT_STUDIO_ID)
    );
    assert!(
        en_kit["voice_notes"]
            .as_str()
            .is_some_and(|v| !v.trim().is_empty()),
        "EN Brand Kit voice notes must be injected"
    );
    assert!(en_text.contains("Studio Ember"));
    assert!(en_text.contains("color.primary"));
    assert!(en_text.contains("font.heading"));

    // Verify persisted `.zonda/chats/en-thread.json` stores ONLY the clean user prompt.
    let en_thread = client
        .get_chat_thread(&en_dir, "en-thread")
        .await
        .expect("get EN thread");
    assert_eq!(en_thread.thread.turns.len(), 1);
    assert_eq!(en_thread.thread.turns[0].prompt, "[acp-echo-context]");

    // --- Inspect ES project ACP session context ---
    let es_str = es_dir.to_string_lossy().into_owned();
    let mut ws_es = client
        .connect_ws(Some(&es_dir))
        .await
        .expect("connect WS ES");
    let _ = ws_es.next_message().await;

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: es_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("es-thread".to_string()),
            title: Some("ES Session".to_string()),
            program: Some(mock_bin_str.clone()),
            args: None,
        })
        .await
        .expect("start ES thread");

    let es_echo = run_echo_context_turn(&client, &mut ws_es, &es_str, "es-thread").await;
    let es_initial = &es_echo["initial_context"];
    let es_text = es_echo["turn_context_text"]
        .as_str()
        .expect("ES turn context text");

    assert_eq!(es_initial["locale"].as_str(), Some("es"));
    assert!(es_text.contains("Locale: es"));

    let es_skills = es_initial["skills"].as_array().expect("ES skills array");
    let es_skill_ids: Vec<&str> = es_skills
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    // Globally disabled `repurposer` is absent, while `ad-variant-matrix` (only disabled in EN) IS active in ES!
    assert!(!es_skill_ids.contains(&SKILL_ID_REPURPOSER));
    assert!(es_skill_ids.contains(&SKILL_ID_AD_VARIANT_MATRIX));
    assert!(es_skill_ids.contains(&SKILL_ID_HOOK_WRITER));
    assert!(es_skill_ids.contains(&SKILL_ID_VISUAL_BRAND_QA));

    // Built-in `hook-writer` in ES project uses bundled Spanish starter content (`Redactor de Ganchos`).
    let es_hw = es_skills
        .iter()
        .find(|s| s["id"].as_str() == Some(SKILL_ID_HOOK_WRITER))
        .expect("ES hook-writer");
    assert_eq!(es_hw["source"].as_str(), Some("builtin"));
    assert_eq!(es_hw["locale"].as_str(), Some("es"));
    assert_eq!(es_hw["name"].as_str(), Some("Redactor de Ganchos"));
    assert!(es_text.contains("Redactor de Ganchos"));

    // Active Brand Kit (`cobalt-signal`) voice notes and tokens appear accurately for ES project.
    let es_kit = &es_initial["brand_kit"];
    assert_eq!(
        es_kit["brand_kit_id"].as_str(),
        Some(BUILTIN_BRAND_KIT_COBALT_ID)
    );
    assert!(es_text.contains("Cobalt Signal"));
    assert!(es_text.contains("color.primary"));
    assert!(
        es_kit["voice_notes"]
            .as_str()
            .is_some_and(|v| !v.trim().is_empty())
    );

    // --- Inspect generic BCP-47 `fr-CA` project (zero hardcoded two-language enum) ---
    let fr_str = fr_dir.to_string_lossy().into_owned();
    let mut ws_fr = client
        .connect_ws(Some(&fr_dir))
        .await
        .expect("connect WS FR");
    let _ = ws_fr.next_message().await;

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: fr_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("fr-thread".to_string()),
            title: None,
            program: Some(mock_bin_str),
            args: None,
        })
        .await
        .expect("start FR thread");

    let fr_echo = run_echo_context_turn(&client, &mut ws_fr, &fr_str, "fr-thread").await;
    assert_eq!(fr_echo["initial_context"]["locale"].as_str(), Some("fr-CA"));
    assert!(
        fr_echo["turn_context_text"]
            .as_str()
            .expect("FR text")
            .contains("Locale: fr-CA")
    );

    ws_en.close().await.expect("close ws_en");
    ws_es.close().await.expect("close ws_es");
    ws_fr.close().await.expect("close ws_fr");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn editing_project_skill_or_brand_kit_and_triggering_reload_refreshes_next_acp_turn_without_restarting_daemon()
{
    let mock_bin = ensure_mock_acp_binary();
    let mock_bin_str = mock_bin.to_string_lossy().into_owned();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("reload-studio"),
        "Reload Studio",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");
    let project_str = project_dir.to_string_lossy().into_owned();

    // Seed project-local Markdown Skill V1 and project-local Brand Kit V1 on disk.
    let skill_path = project_dir
        .join(PLUGINS_DIR_NAME)
        .join(SKILLS_DIR_NAME)
        .join("hook-writer.md");
    write_file_creating_parents(
        &skill_path,
        "---\nid: hook-writer\nname: Project Hook V1\n---\n\nFORMULA-V1-ALPHA: open with a bold statistic.\n",
    );

    let brand_kit_path = project_dir
        .join(PLUGINS_DIR_NAME)
        .join("acme-brand")
        .join(BRAND_KIT_MANIFEST_FILE_NAME);
    write_file_creating_parents(
        &brand_kit_path,
        &serde_json::to_string_pretty(&json!({
            "schema_version": PLUGIN_MANIFEST_SCHEMA_VERSION,
            "id": "acme.launch",
            "name": "Acme Launch V1",
            "version": "1.0.0",
            "palette": {
                "primary": "#112233",
                "accent": "#FF8800"
            },
            "typography": {
                "heading": "Inter"
            },
            "voice_notes": "VOICE-V1-WARM: direct, human, zero jargon."
        }))
        .expect("serialize brand kit v1"),
    );

    // Single `zondad` instance kept alive across every Reload and turn below (zero restarts!).
    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let daemon_port = daemon.discovery().port;
    let daemon_token = daemon.discovery().token.clone();

    client
        .apply_brand_kit(&project_dir, "acme.launch", Some(&config_dir))
        .await
        .expect("apply project brand kit V1");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect WS");
    let _ = ws.next_message().await;

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("reload-thread".to_string()),
            title: Some("Reload Test".to_string()),
            program: Some(mock_bin_str),
            args: None,
        })
        .await
        .expect("start reload thread");

    // --- Turn 1: observes V1 skill and V1 Brand Kit ---
    let echo1 = run_echo_context_turn(&client, &mut ws, &project_str, "reload-thread").await;
    let session_id = echo1["session_id"].as_str().expect("session_id").to_string();
    assert_eq!(echo1["turn_context_received"].as_bool(), Some(true));
    let text1 = echo1["turn_context_text"].as_str().expect("turn 1 text");
    assert!(text1.contains("FORMULA-V1-ALPHA"));
    assert!(text1.contains("VOICE-V1-WARM"));
    assert!(text1.contains("#112233"));

    // --- Edit project `.md` skill on disk WITHOUT triggering Reload yet ---
    write_file_creating_parents(
        &skill_path,
        "---\nid: hook-writer\nname: Project Hook V2\n---\n\nFORMULA-V2-BETA: start with a 3-second visual pattern interrupt.\n",
    );

    // Turn 2 (before Reload): cached registry stays V1 (no silent disk auto-watch).
    let echo2 = run_echo_context_turn(&client, &mut ws, &project_str, "reload-thread").await;
    assert_eq!(echo2["session_id"].as_str(), Some(session_id.as_str()));
    assert_eq!(echo2["turn_context_received"].as_bool(), Some(false));
    let latest_text2 = echo2["latest_context_text"].as_str().expect("latest text 2");
    assert!(latest_text2.contains("FORMULA-V1-ALPHA"));
    assert!(!latest_text2.contains("FORMULA-V2-BETA"));

    // --- Trigger manual Reload via `POST /v1/plugins/reload` without restarting zondad ---
    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("manual reload_plugins");
    assert!(reloaded.warnings.is_empty());

    // Turn 3 (same thread, same live ACP session): immediately receives V2 skill content!
    let echo3 = run_echo_context_turn(&client, &mut ws, &project_str, "reload-thread").await;
    assert_eq!(echo3["session_id"].as_str(), Some(session_id.as_str()));
    assert_eq!(echo3["turn_context_received"].as_bool(), Some(true));
    let text3 = echo3["turn_context_text"].as_str().expect("turn 3 text");
    assert!(text3.contains("FORMULA-V2-BETA"));
    assert!(!text3.contains("FORMULA-V1-ALPHA"));
    assert!(text3.contains("VOICE-V1-WARM"));

    // --- Edit both project `.md` skill (V3) AND project `brand-kit.json` (V2), then trigger MCP `reload_plugins` ---
    write_file_creating_parents(
        &skill_path,
        "---\nid: hook-writer\nname: Project Hook V3\n---\n\nFORMULA-V3-GAMMA: pair tactile close-up with crisp CTA.\n",
    );
    write_file_creating_parents(
        &brand_kit_path,
        &serde_json::to_string_pretty(&json!({
            "schema_version": PLUGIN_MANIFEST_SCHEMA_VERSION,
            "id": "acme.launch",
            "name": "Acme Launch V2",
            "version": "2.0.0",
            "palette": {
                "primary": "#AA5500"
            },
            "typography": {
                "heading": "Space Grotesk"
            },
            "voice_notes": "VOICE-V2-BOLD: punchy editorial confidence."
        }))
        .expect("serialize brand kit v2"),
    );

    let mcp_reload_resp = call_mcp_reload_plugins(daemon_port, &daemon_token, &project_dir).await;
    assert!(
        mcp_reload_resp.get("error").is_none(),
        "MCP reload_plugins must succeed: {mcp_reload_resp}"
    );

    // Turn 4 (same live ACP session, no zondad restart): observes BOTH V3 skill AND V2 Brand Kit,
    // and removed `color.accent` token is no longer reinserted!
    let echo4 = run_echo_context_turn(&client, &mut ws, &project_str, "reload-thread").await;
    assert_eq!(echo4["session_id"].as_str(), Some(session_id.as_str()));
    assert_eq!(echo4["turn_context_received"].as_bool(), Some(true));
    let text4 = echo4["turn_context_text"].as_str().expect("turn 4 text");
    assert!(text4.contains("FORMULA-V3-GAMMA"));
    assert!(!text4.contains("FORMULA-V2-BETA"));
    assert!(text4.contains("VOICE-V2-BOLD"));
    assert!(text4.contains("#AA5500"));
    assert!(text4.contains("Space Grotesk"));
    assert!(
        !text4.contains("color.accent"),
        "removed Brand Kit token `color.accent` must not be reinserted after Reload: {text4}"
    );

    // --- Toggle `hook-writer` disabled per-project: Turn 5 immediately excludes it ---
    client
        .set_skill_enabled(
            SKILL_ID_HOOK_WRITER,
            false,
            SkillStateScope::Project,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable hook-writer in project");

    let echo5 = run_echo_context_turn(&client, &mut ws, &project_str, "reload-thread").await;
    assert_eq!(echo5["session_id"].as_str(), Some(session_id.as_str()));
    assert_eq!(echo5["turn_context_received"].as_bool(), Some(true));
    let text5 = echo5["turn_context_text"].as_str().expect("turn 5 text");
    assert!(!text5.contains("FORMULA-V3-GAMMA"));
    assert!(!text5.contains(SKILL_ID_HOOK_WRITER));

    // --- Direct Core Variable override (`voice.notes`) via Transaction reflects on Turn 6 ---
    let voice_tx = Transaction::new(
        "Customize project voice notes",
        vec![ProtoCommand::SetVariable {
            variable_id: VariableId::new(BRAND_KIT_VOICE_NOTES_VARIABLE_ID).expect("var id"),
            value: VariableValue::String("VOICE-LIVE-OVERRIDE: bespoke launch phrasing.".to_string()),
            ext: None,
        }],
    )
    .expect("build voice override tx");
    client
        .dispatch_tx(&project_dir, voice_tx)
        .await
        .expect("commit voice override tx");

    let echo6 = run_echo_context_turn(&client, &mut ws, &project_str, "reload-thread").await;
    assert_eq!(echo6["session_id"].as_str(), Some(session_id.as_str()));
    assert_eq!(echo6["turn_context_received"].as_bool(), Some(true));
    let text6 = echo6["turn_context_text"].as_str().expect("turn 6 text");
    assert!(text6.contains("VOICE-LIVE-OVERRIDE: bespoke launch phrasing."));

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn control_character_only_project_skill_is_skipped_without_blocking_chat_prompts() {
    let mock_bin = ensure_mock_acp_binary();
    let mock_bin_str = mock_bin.to_string_lossy().into_owned();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("control-char-skill"),
        "Control Char Resilience",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");
    let project_str = project_dir.to_string_lossy().into_owned();

    // Seed a valid global `hook-writer` skill AND a control-character-only project override for
    // `hook-writer` + a standalone `control-only.md`: the control-only files must be rejected with
    // warnings at discovery so they neither block chat prompts nor clobber the valid global skill.
    write_file_creating_parents(
        &config_dir.join(SKILLS_DIR_NAME).join("hook-writer.md"),
        "---\nid: hook-writer\nname: Global Healthy Hook\n---\n\nHEALTHY-GLOBAL-HOOK-BODY\n",
    );
    write_file_creating_parents(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("hook-writer.md"),
        "---\nid: hook-writer\nname: Broken Control Override\n---\n\n\u{0007}\n",
    );
    write_file_creating_parents(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("control-only.md"),
        "---\nid: control-only\nname: Control Only\n---\n\n\u{0001}\n",
    );

    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    client
        .apply_brand_kit(&project_dir, BUILTIN_BRAND_KIT_STUDIO_ID, Some(&config_dir))
        .await
        .expect("apply studio-ember brand kit");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect WS");
    let _ = ws.next_message().await;

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("resilient-thread".to_string()),
            title: Some("Resilience Check".to_string()),
            program: Some(mock_bin_str),
            args: None,
        })
        .await
        .expect("start resilient thread");

    // Chat prompt MUST succeed (not 400), skip `control-only`, preserve valid global `hook-writer`,
    // and inject active Brand Kit.
    let echo = run_echo_context_turn(&client, &mut ws, &project_str, "resilient-thread").await;
    let initial = &echo["initial_context"];
    let turn_text = echo["turn_context_text"]
        .as_str()
        .expect("turn context text");

    let skill_ids: Vec<&str> = initial["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(!skill_ids.contains(&"control-only"));
    assert!(skill_ids.contains(&SKILL_ID_HOOK_WRITER));
    assert!(turn_text.contains("HEALTHY-GLOBAL-HOOK-BODY"));
    assert!(turn_text.contains("Studio Ember"));
    assert!(!turn_text.contains("control-only"));

    // Reloading with a non-default `config_dir` updates the effective config used by subsequent
    // chat turns on this project.
    let alt_config_dir = tmp.path().join("alt-cfg");
    write_file_creating_parents(
        &alt_config_dir.join(SKILLS_DIR_NAME).join("repurposer.md"),
        "---\nid: repurposer\nname: Alt Config Repurposer\n---\n\nALT-CONFIG-GLOBAL-SKILL-BODY\n",
    );
    client
        .reload_plugins(Some(&project_dir), Some(&alt_config_dir))
        .await
        .expect("reload with non-default config_dir");
    let echo_alt = run_echo_context_turn(&client, &mut ws, &project_str, "resilient-thread").await;
    assert_eq!(echo_alt["turn_context_received"].as_bool(), Some(true));
    assert!(
        echo_alt["turn_context_text"]
            .as_str()
            .expect("alt config context text")
            .contains("ALT-CONFIG-GLOBAL-SKILL-BODY")
    );

    // Corrupting unrelated `.zonda/undo_history.json` (replacing it with a directory) on an
    // already-open project must NOT block subsequent chat prompts.
    let undo_hist_path = project_dir.join(".zonda").join("undo_history.json");
    if undo_hist_path.is_file() {
        fs::remove_file(&undo_hist_path).expect("remove undo_history.json");
    }
    fs::create_dir_all(&undo_hist_path).expect("replace undo_history.json with directory");
    let echo_after_bad_hist =
        run_echo_context_turn(&client, &mut ws, &project_str, "resilient-thread").await;
    assert!(echo_after_bad_hist["turn"].as_u64().is_some());

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}
