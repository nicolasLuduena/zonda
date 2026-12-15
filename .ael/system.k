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
        ref.component("zonda_render")
        ref.component("zonda_cli")
    ]
    rejected_alternatives = {
        shared_rune_in_core = "Importing rune outside zonda-ui couples headless CLI, render, and document crates to desktop UI and winit."
        marketing_concepts_in_doc = "Modeling Brand Kits or platform presets directly in zonda-doc violates general-purpose Core boundaries."
    }
}

# --- Architectural invariants ---

ael.Invariant("strict_layer_firewall") {
    category = "safety"
    title = "Strict layer firewall"
    statement = "No crate outside zonda-ui may import rune, and zonda-doc must never import upward layers (zonda-cli, zonda-engine, zonda-render, zonda-media, zonda-proto, zonda-plugin, zonda-acp, zondad, zonda-ui, SQLite, wgpu, FFmpeg) or marketing/Brand Kit crates."
    scope = [
        ref.component("zonda_non_ui")
        ref.component("zonda_doc")
        ref.component("zonda_render")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("bounded_untrusted_parsing") {
    category = "security"
    title = "Pre-decode size and nesting-depth bounds"
    statement = "Untrusted zonda.json and projects.json inputs enforce pre-decode byte-size and JSON nesting-depth limits before deserialization and return structured errors without panicking."
    scope = [
        ref.component("zonda_doc")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("canonical_path_boundaries") {
    category = "security"
    title = "Canonical path-traversal and symlink-escape guards"
    statement = "Project creation, opening, saving, and registry I/O reject parent-directory traversal (..) and symlink escapes outside the canonical root directory."
    scope = [
        ref.component("zonda_doc")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("deterministic_project_persistence") {
    category = "consistency"
    title = "Deterministic zonda.json serialization"
    statement = "zonda.json serializes pretty-printed with stable key order and a trailing newline so loading and re-saving an unmodified Project is byte-identical, while .zonda/ internals remain gitignored."
    scope = [ref.component("zonda_doc")]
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
    statement = "Higher-layer Zonda crates (L2-L6) and heavy substrates (SQLite, wgpu, FFmpeg) forbidden inside L1 zonda-doc."
}

ael.Component("marketing_brand_kit") {
    external = True
    title = "Marketing and Brand Kit domain packs"
    statement = "Higher-level marketing, Brand Kit, and campaign-pack modules forbidden inside general-purpose zonda-doc Core."
}

ael.Component("zonda_render_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L3 zonda-render"
    statement = "zonda-engine, SQLite, zondad, zonda-acp, zonda-ui, and FFmpeg are forbidden inside pure-wgpu zonda-render (ADR-0001)."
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
    statement = "Owns Project metadata, bounded pre-decode JSON validation, path-traversal guards, and canonical zonda.json + .zonda/ persistence."
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_upward_layers")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must contain zero UI, Engine/SQLite, Render, Media, Proto, Plugin, ACP, or daemon imports."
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
        ael.Forbid(ref.component("zonda_render_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must contain zero zonda-engine/SQLite, zondad, ACP, UI, or FFmpeg imports."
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
    statement = "Provides zonda project new/open/ls, zonda import, and zonda export --png commands plus the Hybrid Project registry."
    uses = [
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Initialize, validate, load, import Smart Media, evaluate scenes, and atomically persist Project folders."
        }
        ael.Use(ref.component("zonda_render")) {
            purpose = "Render evaluated static Compositions offscreen via wgpu and export deterministic PNGs."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
    ]
}

# --- Implementation & verifier bindings ---

impl.Bind(ref.component("rune")) {
    packages = ["rune"]
}

impl.Bind(ref.component("zonda_upward_layers")) {
    packages = [
        "zonda_engine"
        "zonda_media"
        "zonda_proto"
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
        "zonda_engine"
        "rusqlite"
        "zondad"
        "zonda_acp"
        "zonda_ui"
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
        impl.file("crates/zonda/tests/acceptance_cli_and_registry.rs")
    ]
}

impl.Bind(ref.invariant("canonical_path_boundaries")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
        impl.file("crates/zonda/tests/acceptance_cli_and_registry.rs")
        impl.file("crates/zonda/tests/acceptance_import_and_export_cli.rs")
    ]
}

impl.Bind(ref.invariant("deterministic_project_persistence")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
    ]
}
