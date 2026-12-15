import ael
import ael.impl
import ael.ref

# --- Architectural decisions ---

ael.Decision("downward_crate_dag") {
    title = "Fixed downward crate DAG and first-use Rune isolation (ADR-0001)"
    statement = "Zonda enforces a strict downward crate DAG where anomalyco/rune is isolated exclusively to zonda-ui and zonda-doc contains zero UI, Engine/SQLite, Render, Media, ACP, or marketing/Brand Kit concepts."
    rationale = "Compile-time and AEL layer firewalls prevent Rune leakage, circular dependencies, and marketing-domain coupling inside Core document persistence."
    governs = [
        ref.component("zonda_non_ui")
        ref.component("zonda_doc")
        ref.component("zonda_proto")
        ref.component("zonda_engine")
        ref.component("zonda_render")
        ref.component("zonda_cli")
    ]
    rejected_alternatives = {
        shared_rune_in_core = "Importing rune outside zonda-ui couples headless CLI, render, engine, proto, and document crates to desktop UI and winit."
        marketing_concepts_in_doc = "Modeling Brand Kits or platform presets directly in zonda-doc violates general-purpose Core boundaries."
    }
}

# --- Architectural invariants ---

ael.Invariant("strict_layer_firewall") {
    category = "safety"
    title = "Strict layer firewall"
    statement = "No crate outside zonda-ui may import rune; zonda-doc never imports upward layers or marketing/Brand Kit crates; zonda-proto never imports zonda-engine or heavy substrates; zonda-engine never imports render, media, UI, or ACP."
    scope = [
        ref.component("zonda_non_ui")
        ref.component("zonda_doc")
        ref.component("zonda_proto")
        ref.component("zonda_engine")
        ref.component("zonda_render")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("bounded_untrusted_parsing") {
    category = "security"
    title = "Pre-decode size and nesting-depth bounds"
    statement = "Untrusted zonda.json, projects.json, zonda-proto payloads, and undo_history.json inputs enforce pre-decode byte-size and JSON nesting-depth limits before deserialization and return structured errors without panicking."
    scope = [
        ref.component("zonda_doc")
        ref.component("zonda_proto")
        ref.component("zonda_engine")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("canonical_path_boundaries") {
    category = "security"
    title = "Canonical path-traversal and symlink-escape guards"
    statement = "Project creation, opening, saving, undo history persistence, and registry I/O reject parent-directory traversal (..) and symlink escapes outside the canonical root directory."
    scope = [
        ref.component("zonda_doc")
        ref.component("zonda_engine")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("deterministic_project_persistence") {
    category = "consistency"
    title = "Deterministic zonda.json serialization"
    statement = "zonda.json serializes pretty-printed with stable key order and a trailing newline so loading and re-saving an unmodified Project is byte-identical, while .zonda/ internals remain gitignored."
    scope = [ref.component("zonda_doc")]
}

ael.Invariant("atomic_transactions_and_undo_redo") {
    category = "consistency"
    title = "Atomic Transactions, monotonic revisions, and deterministic Undo/Redo"
    statement = "Multi-command Transactions validate all Commands and either commit all edits with a monotonic revision increment or roll back with zero partial mutation to zonda-doc, persisted zonda.json, or Undo/Redo history."
    scope = [
        ref.component("zonda_proto")
        ref.component("zonda_engine")
        ref.component("zonda_cli")
    ]
}

# --- External forbidden boundaries ---

ael.Component("rune") {
    external = True
    title = "anomalyco/rune UI framework"
    statement = "Native desktop UI framework strictly isolated to L6 zonda-ui (ADR-0001)."
}

ael.Component("zonda_upward_layers") {
    external = True
    title = "Upward Zonda layers and heavy runtime substrates"
    statement = "Higher-layer Zonda crates and heavy substrates (SQLite, wgpu, FFmpeg) forbidden inside L1 zonda-doc."
}

ael.Component("marketing_brand_kit") {
    external = True
    title = "Marketing and Brand Kit domain packs"
    statement = "Higher-level marketing, Brand Kit, and campaign-pack modules forbidden inside general-purpose zonda-doc Core."
}

ael.Component("zonda_render_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L3 zonda-render"
    statement = "SQLite, zondad, zonda-acp, zonda-ui, and FFmpeg are forbidden inside pure-wgpu zonda-render (ADR-0001)."
}

ael.Component("zonda_proto_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L4 zonda-proto"
    statement = "zonda-media, zonda-plugin, zonda-acp, zondad, zonda-ui, SQLite, wgpu, and FFmpeg are forbidden inside zonda-proto (ADR-0001)."
}

ael.Component("zonda_engine_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L2 zonda-engine"
    statement = "zonda-media, zonda-plugin, zonda-acp, zondad, zonda-ui, wgpu, and FFmpeg are forbidden inside zonda-engine (ADR-0001)."
}

# --- Internal workspace components ---

ael.Component("zonda_non_ui") {
    title = "Non-UI Zonda workspace layers"
    statement = "Logical container for all Zonda crates outside L6 zonda-ui; children inherit the rune import ban."
    forbids = [
        ael.Forbid(ref.component("rune")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "anomalyco/rune must never be imported outside L6 zonda-ui."
        }
    ]
    preserves = [ref.invariant("strict_layer_firewall")]
}

ael.Component("zonda_doc") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-doc (L1 Core document model)"
    statement = "Owns Project metadata, static Compositions, bounded pre-decode JSON validation, path-traversal guards, and canonical zonda.json + .zonda/ persistence."
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_proto")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L4 zonda-proto."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L2 zonda-engine."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_upward_layers")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must contain zero UI, SQLite, Render, Media, Plugin, ACP, or daemon imports."
        }
        ael.Forbid(ref.component("marketing_brand_kit")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "Marketing and Brand Kit concepts must never leak into zonda-doc Core."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("deterministic_project_persistence")
    ]
}

ael.Component("zonda_proto") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-proto (L4 typed protocol crate)"
    statement = "Defines typed Command, Transaction, DocumentDiff, and bounded pre-decode JSON parsers without engine internals or Rune."
    uses = [
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Reference core document types and reuse bounded JSON depth and identifier validators."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must contain zero zonda-engine internals."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_proto_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must contain zero media, plugin, ACP, daemon, UI, SQLite, wgpu, or FFmpeg imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("atomic_transactions_and_undo_redo")
    ]
}

ael.Component("zonda_engine") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-engine (L2 Command Bus and Undo/Redo engine)"
    statement = "Owns atomic Transaction execution, monotonic revision tracking, and deterministic Undo/Redo persistence."
    uses = [
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Validate, transform, and atomically persist Project documents and .zonda/ history."
        }
        ael.Use(ref.component("zonda_proto")) {
            purpose = "Execute typed Commands and Transactions and emit versioned DocumentDiffs."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must not depend upward on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must not depend on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_engine_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must contain zero UI, Render, Media, Network, Plugin, ACP, or daemon imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("atomic_transactions_and_undo_redo")
    ]
}

ael.Component("zonda_render") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-render (L3 pure-wgpu renderer)"
    statement = "Rune-free wgpu scene renderer and offscreen PNG exporter consuming evaluated scenes from zonda-doc."
    uses = [
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Consume EvaluatedScene and resolve validated project asset/export paths."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend upward on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend on L2 zonda-engine."
        }
        ael.Forbid(ref.component("zonda_proto")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend on L4 zonda-proto."
        }
        ael.Forbid(ref.component("zonda_render_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must contain zero SQLite, zondad, ACP, UI, or FFmpeg imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("canonical_path_boundaries")
    ]
}

ael.Component("zonda_cli") {
    parent = ref.component("zonda_non_ui")
    runtime = "cli_binary"
    title = "zonda CLI"
    statement = "Provides zonda project new/open/ls, zonda import, zonda export --png, zonda tx apply, and zonda undo/redo commands plus the Hybrid Project registry."
    uses = [
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Initialize, validate, load, import Smart Media, evaluate scenes, and atomically persist Project folders."
        }
        ael.Use(ref.component("zonda_proto")) {
            purpose = "Decode bounded Transaction payloads and serialize resulting DocumentDiffs."
        }
        ael.Use(ref.component("zonda_engine")) {
            purpose = "Commit atomic Transactions and replay deterministic Undo/Redo steps."
        }
        ael.Use(ref.component("zonda_render")) {
            purpose = "Render evaluated static Compositions offscreen via wgpu and export deterministic PNGs."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("atomic_transactions_and_undo_redo")
    ]
}

# --- Implementation & verifier bindings ---

impl.Bind(ref.component("rune")) {
    packages = ["rune"]
}

impl.Bind(ref.component("zonda_upward_layers")) {
    packages = [
        "zonda_media"
        "zonda_plugin"
        "zonda_acp"
        "zondad"
        "zonda_ui"
        "rusqlite"
        "wgpu"
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("marketing_brand_kit")) {
    packages = [
        "brand_kit"
        "zonda_brand_kit"
        "zonda_marketing"
        "campaign_pack"
    ]
}

impl.Bind(ref.component("zonda_render_forbidden")) {
    packages = [
        "rusqlite"
        "zondad"
        "zonda_acp"
        "zonda_ui"
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("zonda_proto_forbidden")) {
    packages = [
        "zonda_media"
        "zonda_plugin"
        "zonda_acp"
        "zondad"
        "zonda_ui"
        "rusqlite"
        "wgpu"
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("zonda_engine_forbidden")) {
    packages = [
        "zonda_media"
        "zonda_plugin"
        "zonda_acp"
        "zondad"
        "zonda_ui"
        "wgpu"
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("zonda_doc")) {
    owns = [impl.glob("crates/zonda-doc/src/**")]
    code = [
        impl.symbol("project::Project")
        impl.symbol("eval::eval_deliverable")
        impl.symbol("media::import_image_copy")
        impl.symbol("bounds::validate_json_depth")
        impl.symbol("paths::validate_no_traversal")
    ]
}

impl.Bind(ref.component("zonda_proto")) {
    owns = [impl.glob("crates/zonda-proto/src/**")]
    code = [
        impl.symbol("command::Command")
        impl.symbol("command::Transaction")
        impl.symbol("diff::DocumentDiff")
    ]
}

impl.Bind(ref.component("zonda_engine")) {
    owns = [impl.glob("crates/zonda-engine/src/**")]
    code = [
        impl.symbol("bus::CommandBus")
        impl.symbol("store::ProjectEngine")
    ]
}

impl.Bind(ref.component("zonda_render")) {
    owns = [impl.glob("crates/zonda-render/src/**")]
    code = [
        impl.symbol("renderer::SceneRenderer")
        impl.symbol("renderer::ViewportDrawParams")
        impl.symbol("renderer::DeviceKey")
        impl.symbol("offscreen::OffscreenGpu")
    ]
}

impl.Bind(ref.component("zonda_cli")) {
    owns = [impl.glob("crates/zonda/src/**")]
    code = [
        impl.symbol("registry::ProjectRegistry")
    ]
}

impl.Bind(ref.invariant("strict_layer_firewall")) {
    verified_by = [
        impl.file("crates/zonda/tests/acceptance_workspace_and_ael.rs")
    ]
}

impl.Bind(ref.invariant("bounded_untrusted_parsing")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
        impl.file("crates/zonda-proto/tests/acceptance_proto_and_bounds.rs")
        impl.file("crates/zonda-engine/tests/acceptance_command_bus_and_undo_redo.rs")
        impl.file("crates/zonda/tests/acceptance_cli_and_registry.rs")
    ]
}

impl.Bind(ref.invariant("canonical_path_boundaries")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
        impl.file("crates/zonda-engine/tests/acceptance_command_bus_and_undo_redo.rs")
        impl.file("crates/zonda/tests/acceptance_cli_and_registry.rs")
        impl.file("crates/zonda/tests/acceptance_import_and_export_cli.rs")
        impl.file("crates/zonda/tests/acceptance_tx_and_undo_redo_cli.rs")
    ]
}

impl.Bind(ref.invariant("deterministic_project_persistence")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
    ]
}

impl.Bind(ref.invariant("atomic_transactions_and_undo_redo")) {
    verified_by = [
        impl.file("crates/zonda-engine/tests/acceptance_command_bus_and_undo_redo.rs")
        impl.file("crates/zonda/tests/acceptance_tx_and_undo_redo_cli.rs")
    ]
}
