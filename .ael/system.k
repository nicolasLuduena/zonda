import ael
import ael.impl
import ael.ref

# --- Architectural decisions ---

ael.Decision("downward_crate_dag") {
    title = "Fixed downward crate DAG and first-use Rune isolation (ADR-0001)"
    statement = "Zonda enforces a strict downward crate DAG where zonda-time is L0, zonda-doc is L1 (holding pure eval(doc, t)), zonda-engine is L2, zonda-render and zonda-media are isolated L3 peers, zonda-proto and zonda-plugin are L4 (with zonda-plugin depending only on zonda-proto, zonda-doc, and zonda-time and returning proto::Commands), zonda-acp and zondad are L5 peers (with zonda-acp never importing zondad or zonda-engine), and anomalyco/rune is isolated exclusively to L6 zonda-ui."
    rationale = "Compile-time and AEL layer firewalls prevent Rune leakage, circular dependencies, SQLite/Engine coupling in render/media/plugin/acp, and marketing-domain coupling inside Core."
    governs = [
        ref.component("zonda_non_ui")
        ref.component("zonda_time")
        ref.component("zonda_doc")
        ref.component("zonda_proto")
        ref.component("zonda_plugin")
        ref.component("zonda_engine")
        ref.component("zonda_render")
        ref.component("zonda_media")
        ref.component("zonda_acp")
        ref.component("zondad")
        ref.component("zonda_cli")
        ref.component("zonda_ui")
    ]
    rejected_alternatives = {
        shared_rune_in_core = "Importing rune outside zonda-ui couples headless CLI, daemon, render, media, engine, proto, and document crates to desktop UI and winit."
        marketing_concepts_in_doc = "Modeling Brand Kits or platform presets directly in zonda-doc violates general-purpose Core boundaries."
        eval_in_engine = "Placing eval(doc, t) in zonda-engine forces zonda-render and zonda-media to depend on SQLite and transaction machinery."
    }
}

ael.Decision("daemon_lifecycle_and_security") {
    title = "Loopback HTTP + WebSocket daemon, 0600 discovery, and localhost security (ADR-0002)"
    statement = "zondad runs as a single instance per user bound strictly to loopback with a 0600 runtime discovery token, Host/Origin validation, canonical path-traversal guards, and monotonic WebSocket diff streaming with HTTP snapshot resync."
    rationale = "Protects local creative workspaces and future ACP sessions against drive-by browser and DNS-rebinding attacks while giving UI and CLI clients deterministic state sync."
    governs = [
        ref.component("zondad")
        ref.component("zonda_cli")
        ref.component("zonda_ui")
    ]
    rejected_alternatives = {
        sse_only = "Server-Sent Events lack full-duplex framing for future bidirectional ACP and cancellation streams."
        manual_daemon_start = "Requiring users to start zondad manually degrades local CLI and desktop UX."
    }
}

# --- Architectural invariants ---

ael.Invariant("strict_layer_firewall") {
    category = "safety"
    title = "Strict layer firewall"
    statement = "No crate outside zonda-ui may import rune; zonda-time has zero workspace dependencies; zonda-doc imports only zonda-time; zonda-proto never imports zonda-engine, zonda-plugin, or heavy substrates; zonda-plugin imports only zonda-proto, zonda-doc, and zonda-time (never zonda-engine, zonda-acp, or rune); zonda-engine never imports render, media, plugin, UI, or ACP; zonda-render and zonda-media are isolated L3 peers with zero zonda-engine, zonda-plugin, SQLite, or ACP imports; zonda-acp imports only zonda-proto (and optionally zonda-plugin) with zero zondad, zonda-engine, zonda-doc, render, media, or rune imports; zondad never imports rune or zonda_cli."
    scope = [
        ref.component("zonda_non_ui")
        ref.component("zonda_time")
        ref.component("zonda_doc")
        ref.component("zonda_proto")
        ref.component("zonda_plugin")
        ref.component("zonda_engine")
        ref.component("zonda_render")
        ref.component("zonda_media")
        ref.component("zonda_acp")
        ref.component("zondad")
        ref.component("zonda_cli")
        ref.component("zonda_ui")
    ]
}

ael.Invariant("bounded_untrusted_parsing") {
    category = "security"
    title = "Pre-decode size and nesting-depth bounds"
    statement = "Untrusted zonda.json, projects.json, daemon.json, plugin manifests, zonda-proto payloads, ACP stdio JSON-RPC frames, .zonda/chats/ transcripts, HTTP/WS JSON bodies, .ftl locale catalogs, undo_history.json, and media inputs enforce pre-decode bounds and validation before deserialization or allocation and return structured errors or warnings without panicking."
    scope = [
        ref.component("zonda_doc")
        ref.component("zonda_proto")
        ref.component("zonda_plugin")
        ref.component("zonda_engine")
        ref.component("zonda_media")
        ref.component("zonda_acp")
        ref.component("zondad")
        ref.component("zonda_cli")
        ref.component("zonda_ui")
    ]
}

ael.Invariant("canonical_path_boundaries") {
    category = "security"
    title = "Canonical path-traversal and symlink-escape guards"
    statement = "Project creation, opening, saving, attached Copy Doc (docs/*.md) access, plugin discovery/reload, undo history persistence, .zonda/chats/ thread persistence, daemon routes, Smart Media Import, export, locale catalog loading, and registry I/O reject parent-directory traversal (..) and symlink escapes outside canonical roots."
    scope = [
        ref.component("zonda_doc")
        ref.component("zonda_plugin")
        ref.component("zonda_engine")
        ref.component("zonda_render")
        ref.component("zonda_media")
        ref.component("zonda_acp")
        ref.component("zondad")
        ref.component("zonda_cli")
        ref.component("zonda_ui")
    ]
}

ael.Invariant("deterministic_project_persistence") {
    category = "consistency"
    title = "Deterministic zonda.json serialization"
    statement = "zonda.json serializes pretty-printed with stable key order and a trailing newline so loading and re-saving an unmodified Project is byte-identical, while .zonda/ internals remain gitignored."
    scope = [ref.component("zonda_doc")]
}

ael.Invariant("exact_rational_time") {
    category = "consistency"
    title = "Exact integer/rational time without floating-point drift"
    statement = "All timed Timeline, Track, Clip, eval(doc, t), and timeline edit Command/Transaction calculations use exact zonda-time integer ticks and reduced rationals with zero floating-point drift."
    scope = [
        ref.component("zonda_time")
        ref.component("zonda_doc")
        ref.component("zonda_proto")
        ref.component("zonda_engine")
    ]
}

ael.Invariant("non_destructive_smart_media") {
    category = "safety"
    title = "Non-destructive Smart Media Import"
    statement = "Source media files on disk are never mutated; small or AI-generated assets copy into assets/, large assets try OS CoW reflink on the same FS, and fallback stores a canonical path reference (never hardlink or symlink)."
    scope = [
        ref.component("zonda_doc")
        ref.component("zonda_media")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("atomic_transactions_and_undo_redo") {
    category = "consistency"
    title = "Atomic Transactions, monotonic revisions, and deterministic Undo/Redo"
    statement = "Multi-command Transactions validate all Commands and either commit all edits with a monotonic revision increment or roll back with zero partial mutation to zonda-doc, persisted zonda.json, or Undo/Redo history."
    scope = [
        ref.component("zonda_proto")
        ref.component("zonda_engine")
        ref.component("zondad")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("localhost_daemon_security") {
    category = "security"
    title = "Loopback-only zondad with 0600 bearer auth and Host/Origin defense"
    statement = "zondad binds strictly to loopback, publishes a 0600 per-user discovery file in a 0700 directory with a fresh >= 256-bit random bearer token (never logged), enforces constant-time bearer auth plus Host and Origin validation on every HTTP and WebSocket request, and streams monotonic revision diffs with full-state HTTP resync on gaps."
    scope = [
        ref.component("zondad")
        ref.component("zonda_cli")
        ref.component("zonda_ui")
    ]
}

ael.Invariant("sqlite_time_travel_snapshots") {
    category = "consistency"
    title = "Bounded SQLite Time Travel Snapshots with atomic undoable restore and zero Git internals"
    statement = "Compressed Time Travel Snapshots persist zonda.json and attached docs/*.md Copy Docs in .zonda/history.db strictly inside zonda-engine with zero Git dependencies, bounded decompression and row sizes, and atomic undoable restore without mutating assets/ or source media."
    scope = [
        ref.component("zonda_engine")
        ref.component("zonda_cli")
    ]
}

ael.Invariant("generic_bcp47_i18n") {
    category = "consistency"
    title = "Generic BCP-47 Fluent localization without hardcoded language enums"
    statement = "All user-facing desktop UI strings load from Fluent (.ftl) catalogs keyed by arbitrary BCP-47 LanguageIdentifiers with fallback to en and zero hardcoded two-language enums."
    scope = [ref.component("zonda_ui")]
}

# --- External forbidden boundaries ---

ael.Component("rune") {
    external = True
    title = "anomalyco/rune UI framework"
    statement = "Native desktop UI framework strictly isolated to L6 zonda-ui (ADR-0001)."
}

ael.Component("git_internals") {
    external = True
    title = "Git crates and VCS internals"
    statement = "Git libraries (git2, gix, libgit2_sys) are forbidden across Zonda; Time Travel Snapshots use SQLite in .zonda/history.db."
}

ael.Component("whisper_cpp_native") {
    external = True
    title = "In-process C++/GGML Whisper bindings"
    statement = "In-process whisper-rs / GGML bindings are forbidden across Zonda; local Whisper runs as a declarative external-process Media Tool plugin (ADR-0003)."
}

ael.Component("zonda_upward_layers") {
    external = True
    title = "Upward Zonda layers and heavy runtime substrates"
    statement = "Higher-layer Zonda crates and heavy substrates (SQLite, wgpu, FFmpeg) forbidden inside L0 zonda-time and L1 zonda-doc."
}

ael.Component("marketing_brand_kit") {
    external = True
    title = "Marketing and Brand Kit domain packs"
    statement = "Higher-level marketing, Brand Kit, and campaign-pack modules forbidden inside general-purpose zonda-doc Core."
}

ael.Component("zonda_render_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L3 zonda-render"
    statement = "SQLite, zonda-acp, zonda-ui, and FFmpeg are forbidden inside pure-wgpu zonda-render (ADR-0001)."
}

ael.Component("zonda_proto_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L4 zonda-proto"
    statement = "zonda-acp, zonda-ui, SQLite, wgpu, and FFmpeg are forbidden inside zonda-proto (ADR-0001)."
}

ael.Component("zonda_plugin_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L4 zonda-plugin"
    statement = "zonda-acp, zonda-ui, SQLite, wgpu, and FFmpeg are forbidden inside declarative zonda-plugin (ADR-0001)."
}

ael.Component("zonda_engine_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L2 zonda-engine"
    statement = "zonda-acp, zonda-ui, wgpu, and FFmpeg are forbidden inside zonda-engine (ADR-0001)."
}

ael.Component("zonda_media_forbidden") {
    external = True
    title = "Substrates and upward layers forbidden inside L3 zonda-media"
    statement = "SQLite and wgpu are forbidden inside zonda-media (ADR-0001, ADR-0004)."
}

ael.Component("zonda_acp_forbidden") {
    external = True
    title = "Heavy substrates forbidden inside L5 zonda-acp"
    statement = "SQLite, wgpu, and FFmpeg are forbidden inside L5 zonda-acp (ADR-0001)."
}

# --- Internal workspace components ---

ael.Component("zonda_non_ui") {
    title = "Non-UI Zonda workspace layers"
    statement = "Logical container for all Zonda crates outside L6 zonda-ui; children inherit the rune, zonda-ui, and Git-crate import bans."
    forbids = [
        ael.Forbid(ref.component("rune")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "anomalyco/rune must never be imported outside L6 zonda-ui."
        }
        ael.Forbid(ref.component("git_internals")) {
            per = [ref.invariant("sqlite_time_travel_snapshots")]
            reason = "Zonda Time Travel Snapshots must use SQLite in .zonda/history.db with zero Git crate dependencies."
        }
        ael.Forbid(ref.component("zonda_ui")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "No non-UI crate may depend upward on L6 zonda-ui."
        }
        ael.Forbid(ref.component("whisper_cpp_native")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "ADR-0003 forbids in-process whisper-rs/GGML C++ dependencies; Whisper runs as an external-process Media Tool plugin."
        }
    ]
    preserves = [ref.invariant("strict_layer_firewall")]
}

ael.Component("zonda_time") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-time (L0 exact rational/integer time)"
    statement = "Exact integer ticks (705_600_000/s), reduced Rational arithmetic, FrameRate conversions (24/30/60/120 fps), and half-open TimeRange operations with zero workspace dependencies."
    forbids = [
        ael.Forbid(ref.component("zonda_doc")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_proto")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_plugin")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_media")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_acp")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must have zero workspace dependencies."
        }
        ael.Forbid(ref.component("zonda_upward_layers")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L0 zonda-time must not depend on any upward crate or runtime substrate."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("exact_rational_time")
    ]
}

ael.Component("zonda_doc") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-doc (L1 Core document model)"
    statement = "Owns Project metadata, static and timed Compositions (Timeline/Track/Clip), pure eval(doc, t), bounded pre-decode JSON validation, path-traversal guards, and canonical zonda.json + .zonda/ persistence."
    uses = [
        ael.Use(ref.component("zonda_time")) {
            purpose = "Represent Timeline, Track, Clip, and eval(doc, t) timestamps in exact rational/integer ticks."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_acp")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L5 zonda-acp."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L5 zondad."
        }
        ael.Forbid(ref.component("zonda_proto")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L4 zonda-proto."
        }
        ael.Forbid(ref.component("zonda_plugin")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L4 zonda-plugin."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L2 zonda-engine."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_media")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L1 zonda-doc must not depend upward on L3 zonda-media."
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
        ref.invariant("exact_rational_time")
        ref.invariant("non_destructive_smart_media")
    ]
}

ael.Component("zonda_proto") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-proto (L4 typed protocol crate)"
    statement = "Defines typed Command, Transaction, DocumentDiff, and bounded pre-decode JSON parsers without engine internals or Rune."
    uses = [
        ael.Use(ref.component("zonda_time")) {
            purpose = "Parameterize timeline edit Commands and DiffOps exclusively with exact Ticks and TimeRange values."
        }
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Reference core document types and reuse bounded JSON depth and identifier validators."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_acp")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend upward on L5 zonda-acp."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend upward on L5 zondad."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must contain zero zonda-engine internals."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_media")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend on L3 zonda-media."
        }
        ael.Forbid(ref.component("zonda_plugin")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must not depend on L4 zonda-plugin."
        }
        ael.Forbid(ref.component("zonda_proto_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-proto must contain zero ACP, UI, SQLite, wgpu, or FFmpeg imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("exact_rational_time")
        ref.invariant("atomic_transactions_and_undo_redo")
    ]
}

ael.Component("zonda_plugin") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-plugin (L4 declarative Plugin registry, Platform Presets, and Brand Kits)"
    statement = "Discovers built-in, global, and project-local declarative plugin manifests with strict pre-decode bounds and canonical path-traversal guards, ships starter Platform Presets (9:16, 4:5, 1:1, 16:9) and Brand Kits, and returns typed proto::Commands without mutating zonda-doc."
    uses = [
        ael.Use(ref.component("zonda_time")) {
            purpose = "Represent Platform Preset export default frame rates with exact FrameRate values."
        }
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Reuse bounded file reading, JSON depth checks, identifier/path validators, and read-only Project.ext inspection."
        }
        ael.Use(ref.component("zonda_proto")) {
            purpose = "Emit typed Command and Transaction payloads for zondad to dispatch through zonda-engine."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-plugin must not depend on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_acp")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-plugin must not depend upward on L5 zonda-acp."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-plugin must not depend upward on L5 zondad."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-plugin must never import zonda-engine (ADR-0001)."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-plugin must not depend on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_media")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-plugin must not depend on L3 zonda-media."
        }
        ael.Forbid(ref.component("zonda_plugin_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L4 zonda-plugin must contain zero ACP, UI, SQLite, wgpu, or FFmpeg imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
    ]
}

ael.Component("zonda_engine") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-engine (L2 Command Bus, Undo/Redo, and SQLite Time Travel Snapshots)"
    statement = "Owns atomic Transaction execution, monotonic revision tracking, deterministic Undo/Redo persistence, and compressed SQLite Time Travel Snapshots in .zonda/history.db."
    uses = [
        ael.Use(ref.component("zonda_time")) {
            purpose = "Validate and execute exact integer/rational timeline edit Transactions without floating-point drift."
        }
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
        ael.Forbid(ref.component("zonda_acp")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must not depend upward on L5 zonda-acp."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must not depend upward on L5 zondad."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must not depend on L3 zonda-render."
        }
        ael.Forbid(ref.component("zonda_media")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must not depend on L3 zonda-media."
        }
        ael.Forbid(ref.component("zonda_plugin")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must not depend upward on L4 zonda-plugin."
        }
        ael.Forbid(ref.component("zonda_engine_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L2 zonda-engine must contain zero UI, Render, Media, Network, Plugin, or ACP imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("exact_rational_time")
        ref.invariant("atomic_transactions_and_undo_redo")
        ref.invariant("sqlite_time_travel_snapshots")
    ]
}

ael.Component("zonda_render") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-render (L3 pure-wgpu renderer)"
    statement = "Rune-free wgpu scene renderer, planar YUV420P -> BT.709 WGSL pipeline, and offscreen PNG/JPG/WebP/PDF exporter consuming evaluated scenes/frames from zonda-doc."
    uses = [
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Consume EvaluatedScene/EvaluatedFrame and resolve validated project asset/export paths."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend upward on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_media")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must remain isolated from L3 zonda-media and FFmpeg (ADR-0001, ADR-0004)."
        }
        ael.Forbid(ref.component("zonda_acp")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend upward on L5 zonda-acp."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend upward on L5 zondad."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend on L2 zonda-engine."
        }
        ael.Forbid(ref.component("zonda_proto")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend on L4 zonda-proto."
        }
        ael.Forbid(ref.component("zonda_plugin")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must not depend upward on L4 zonda-plugin."
        }
        ael.Forbid(ref.component("zonda_render_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-render must contain zero SQLite, ACP, UI, or FFmpeg imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("canonical_path_boundaries")
    ]
}

ael.Component("zonda_media") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-media (L3 Smart Media Import, async FFmpeg decode, and H.264 MP4 encode)"
    statement = "Isolates ffmpeg-next 9.1 planar YUV420P async/session decoding, H.264 MP4 encoding behind VideoFrameEncoder traits with ExportJobProgress tracking, recycled triple-buffer FrameHandoff, coalesced seek mailbox, and non-destructive Smart Media Import."
    uses = [
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Construct validated SmartMedia records and reuse canonical path/hash helpers."
        }
        ael.Use(ref.component("zonda_time")) {
            purpose = "Convert container/codec PTS and seek targets using exact rational/integer Ticks."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must not depend upward on the zonda CLI crate."
        }
        ael.Forbid(ref.component("zonda_acp")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must not depend upward on L5 zonda-acp."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must not depend upward on L5 zondad."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must not depend on L2 zonda-engine."
        }
        ael.Forbid(ref.component("zonda_proto")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must not depend on L4 zonda-proto."
        }
        ael.Forbid(ref.component("zonda_plugin")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must not depend upward on L4 zonda-plugin."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must remain isolated from L3 zonda-render and wgpu (ADR-0001)."
        }
        ael.Forbid(ref.component("zonda_media_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L3 zonda-media must contain zero SQLite, ACP, UI, or wgpu imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("non_destructive_smart_media")
    ]
}

ael.Component("zonda_acp") {
    parent = ref.component("zonda_non_ui")
    runtime = "in_process_rust_crate"
    title = "zonda-acp (L5 Agent Client Protocol transport and chat persistence)"
    statement = "Stdio JSON-RPC 2.0 ACP client, configurable agent harness profiles (claude-code, gemini-cli, codex, mock), deterministic zonda-mock-acp test binary, and canonical bounded .zonda/chats/ persistence."
    uses = [
        ael.Use(ref.component("zonda_proto")) {
            purpose = "Share default protocol JSON size/depth bounds and keep the seam ready for Transaction dispatch via AgentHost."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_time")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp depends only on zonda-proto and future zonda-plugin (ADR-0001)."
        }
        ael.Forbid(ref.component("zonda_doc")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp depends only on zonda-proto and future zonda-plugin (ADR-0001)."
        }
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp must never import L2 zonda-engine (ADR-0001)."
        }
        ael.Forbid(ref.component("zonda_render")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp must never import L3 zonda-render (ADR-0001)."
        }
        ael.Forbid(ref.component("zonda_media")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp must never import L3 zonda-media (ADR-0001)."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp must never import L5 zondad to prevent dependency cycles (ADR-0001)."
        }
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp must not depend on the zonda CLI binary crate."
        }
        ael.Forbid(ref.component("zonda_acp_forbidden")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zonda-acp must contain zero UI, SQLite, wgpu, or FFmpeg imports."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
    ]
}

ael.Component("zondad") {
    parent = ref.component("zonda_non_ui")
    runtime = "local_daemon_binary"
    title = "zondad (L5 local control-plane daemon)"
    statement = "Loopback-only HTTP + WebSocket daemon enforcing 0600 bearer auth, Host/Origin defense, per-user locking, Hybrid Project registry, Transaction/Undo/Redo dispatch, monotonic revision diffs, ACP chat streaming + .zonda/chats/ persistence, and authenticated client + mirror helpers."
    uses = [
        ael.Use(ref.component("zonda_time")) {
            purpose = "Pass exact Ticks offsets when constructing caption Clip Transactions."
        }
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Validate paths, parse bounded JSON, save transcript assets, and initialize/load Project folders."
        }
        ael.Use(ref.component("zonda_proto")) {
            purpose = "Validate typed Transactions and stream versioned DocumentDiffs."
        }
        ael.Use(ref.component("zonda_engine")) {
            purpose = "Commit atomic Transactions and replay deterministic Undo/Redo history."
        }
        ael.Use(ref.component("zonda_media")) {
            purpose = "Extract read-only 16kHz mono PCM16 WAV audio to temp cache files for external Media Tool plugins and decode timed video frames for render_frame visual QA."
        }
        ael.Use(ref.component("zonda_render")) {
            purpose = "Render static Deliverable pages and exact zonda-time frames offscreen to PNG inside .zonda/cache/qa/ for the render_frame visual QA MCP tool."
        }
        ael.Use(ref.component("zonda_plugin")) {
            purpose = "Discover built-in/global/project-local plugins and Media Tools at startup and on explicit Reload, and generate proto::Transactions."
        }
        ael.Use(ref.component("zonda_acp")) {
            purpose = "Manage per-thread ACP agent subprocesses, stream AgentEvents over WebSocket, and persist .zonda/chats/ threads."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L5 zondad must not depend on the zonda CLI binary crate."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("atomic_transactions_and_undo_redo")
        ref.invariant("localhost_daemon_security")
        ref.invariant("sqlite_time_travel_snapshots")
    ]
}

ael.Component("zonda_cli") {
    parent = ref.component("zonda_non_ui")
    runtime = "cli_binary"
    title = "zonda CLI"
    statement = "Authenticated client of zondad providing zonda project new/open/ls, zonda tx apply, zonda undo/redo, zonda daemon status/stop, zonda snapshot create/ls/restore, plus zonda import, zonda export, and zonda render-frame --t."
    uses = [
        ael.Use(ref.component("zonda_time")) {
            purpose = "Construct exact Ticks from CLI --t arguments."
        }
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Validate paths, evaluate scenes/frames, and persist Project folders."
        }
        ael.Use(ref.component("zonda_proto")) {
            purpose = "Decode bounded Transaction payloads and format DocumentDiff outputs."
        }
        ael.Use(ref.component("zonda_engine")) {
            purpose = "Create, list, and atomically restore SQLite Time Travel Snapshots in .zonda/history.db."
        }
        ael.Use(ref.component("zonda_render")) {
            purpose = "Render evaluated static and timed Compositions offscreen via wgpu and export deterministic PNG/JPG/WebP/PDF."
        }
        ael.Use(ref.component("zonda_media")) {
            purpose = "Run Smart Media Import, decode planar YUV420P video frames at exact timestamps, and encode video-only H.264 MP4 exports."
        }
        ael.Use(ref.component("zondad")) {
            purpose = "Auto-spawn and communicate with zondad over authenticated loopback HTTP."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("non_destructive_smart_media")
        ref.invariant("atomic_transactions_and_undo_redo")
        ref.invariant("localhost_daemon_security")
        ref.invariant("sqlite_time_travel_snapshots")
    ]
}

ael.Component("zonda_ui") {
    runtime = "desktop_ui_binary"
    title = "zonda-ui (L6 native 120Hz anomalyco/rune shell)"
    statement = "Sole workspace consumer of anomalyco/rune, implementing the Direction C Tactile Precision Studio shell, generic BCP-47 Fluent (.ftl) i18n loader, Projects Switcher, and authenticated loopback zondad auto-spawn + read-only mirror."
    uses = [
        ael.Use(ref.component("rune")) {
            purpose = "Render the native 120Hz desktop shell and headless tooling snapshots."
        }
        ael.Use(ref.component("zonda_doc")) {
            purpose = "Hold a read-only Project mirror, evaluate static Compositions at t = 0, and reuse bounded JSON/path validators."
        }
        ael.Use(ref.component("zonda_proto")) {
            purpose = "Decode versioned DocumentDiff streams from zondad over WebSocket and dispatch typed Transactions."
        }
        ael.Use(ref.component("zonda_render")) {
            purpose = "Embed pure-wgpu SceneRenderer inside Rune El::effect via ViewportDrawParams without leaking Rune into zonda-render."
        }
        ael.Use(ref.component("zonda_media")) {
            purpose = "Link async FFmpeg planar YUV420P triple-buffer decoder in-process for 120Hz video playback via opaque wakeup callbacks without leaking Rune into zonda-media."
        }
        ael.Use(ref.component("zonda_time")) {
            purpose = "Track exact integer/rational playhead Ticks and FrameRate conversions for 120Hz video playback and tabular timecode telemetry."
        }
    ]
    forbids = [
        ael.Forbid(ref.component("zonda_engine")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L6 zonda-ui must never import L2 zonda-engine; all document mutations flow through zondad."
        }
        ael.Forbid(ref.component("zondad")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L6 zonda-ui communicates with zondad over authenticated loopback HTTP+WebSocket and never links zondad/zonda-engine."
        }
        ael.Forbid(ref.component("zonda_cli")) {
            per = [ref.decision("downward_crate_dag"), ref.invariant("strict_layer_firewall")]
            reason = "L6 zonda-ui must not depend on the zonda CLI binary crate."
        }
    ]
    preserves = [
        ref.invariant("strict_layer_firewall")
        ref.invariant("bounded_untrusted_parsing")
        ref.invariant("canonical_path_boundaries")
        ref.invariant("localhost_daemon_security")
        ref.invariant("generic_bcp47_i18n")
    ]
}

# --- Implementation & verifier bindings ---

impl.Bind(ref.component("rune")) {
    packages = ["rune" "rune_kit_core"]
}

impl.Bind(ref.component("git_internals")) {
    packages = [
        "git2"
        "gix"
        "gix_odb"
        "libgit2_sys"
    ]
}

impl.Bind(ref.component("whisper_cpp_native")) {
    packages = [
        "whisper_rs"
        "whisper_rs_sys"
        "ggml_sys"
    ]
}

impl.Bind(ref.component("zonda_upward_layers")) {
    packages = [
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
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("zonda_proto_forbidden")) {
    packages = [
        "rusqlite"
        "wgpu"
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("zonda_plugin_forbidden")) {
    packages = [
        "rusqlite"
        "wgpu"
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("zonda_engine_forbidden")) {
    packages = [
        "wgpu"
        "ffmpeg_next"
    ]
}

impl.Bind(ref.component("zonda_media_forbidden")) {
    packages = [
        "rusqlite"
        "wgpu"
    ]
}

impl.Bind(ref.component("zonda_acp_forbidden")) {
    packages = [
        "rusqlite"
        "wgpu"
        "ffmpeg_next"
    ]
}
impl.Bind(ref.component("zonda_time")) {
    owns = [impl.glob("crates/zonda-time/src/**")]
    code = [
        impl.symbol("ticks::Ticks")
        impl.symbol("ticks::FrameRate")
        impl.symbol("ticks::TimeRange")
        impl.symbol("rational::Rational")
    ]
}

impl.Bind(ref.component("zonda_doc")) {
    owns = [impl.glob("crates/zonda-doc/src/**")]
    code = [
        impl.symbol("project::Project")
        impl.symbol("copy_doc::CopyDoc")
        impl.symbol("copy_doc::validate_copy_doc_path")
        impl.symbol("copy_doc::validate_copy_doc_rel_path")
        impl.symbol("copy_doc::resolve_copy_doc_path")
        impl.symbol("copy_doc::write_copy_doc_atomic")
        impl.symbol("copy_doc::sync_copy_docs_to_disk")
        impl.symbol("eval::eval")
        impl.symbol("eval::eval_audio_plan")
        impl.symbol("eval::eval_deliverable")
        impl.symbol("eval::eval_deliverable_at")
        impl.symbol("audio::AudioTrack")
        impl.symbol("audio::AudioClip")
        impl.symbol("media::import_image_copy")
        impl.symbol("media::inspect_missing_media")
        impl.symbol("media::MissingMedia")
        impl.symbol("media::probe_image_file")
        impl.symbol("media::ensure_project_export_parent_dirs")
        impl.symbol("media::resolve_smart_media_path")
        impl.symbol("bounds::validate_json_depth")
        impl.symbol("paths::validate_no_traversal")
        impl.symbol("variables::Variable")
        impl.symbol("variables::VariableId")
        impl.symbol("variables::VariableValue")
        impl.symbol("variables::LayerVariableBinding")
        impl.symbol("transcript::TranscriptDocument")
        impl.symbol("transcript::save_transcript_asset")
        impl.symbol("caption::CaptionStyle")
        impl.symbol("caption::CaptionAnimationMode")
        impl.symbol("caption::CaptionScaleCurve")
        impl.symbol("caption::EvaluatedCaptionLayer")
        impl.symbol("caption::EvaluatedCaptionWord")
        impl.symbol("caption::AppliedCaptionStylesExt")
        impl.symbol("caption::read_caption_styles_ext")
        impl.symbol("caption::write_caption_styles_ext")
        impl.symbol("shader::ShaderKind")
        impl.symbol("shader::ShaderSource")
        impl.symbol("shader::ShaderAsset")
        impl.symbol("shader::ShaderFilterBinding")
        impl.symbol("shader::ClipTransitionBinding")
        impl.symbol("shader::AppliedShaderEffectsExt")
        impl.symbol("shader::EvaluatedShaderPass")
        impl.symbol("shader::EvaluatedFilteredLayer")
        impl.symbol("shader::EvaluatedTransitionLayer")
        impl.symbol("shader::read_shader_effects_ext")
        impl.symbol("shader::write_shader_effects_ext")
        impl.symbol("shader::resolve_project_shader_path")
    ]
}

impl.Bind(ref.component("zonda_proto")) {
    owns = [impl.glob("crates/zonda-proto/src/**")]
    code = [
        impl.symbol("command::Command")
        impl.symbol("command::RippleDeleteTarget")
        impl.symbol("command::Transaction")
        impl.symbol("diff::DocumentDiff")
        impl.symbol("diff::TrackClipsTransition")
        impl.symbol("diff::AudioTrackClipsTransition")
    ]
}

impl.Bind(ref.component("zonda_plugin")) {
    owns = [impl.glob("crates/zonda-plugin/src/**")]
    code = [
        impl.symbol("registry::PluginRegistry")
        impl.symbol("manifest::PluginManifest")
        impl.symbol("manifest::PlatformPreset")
        impl.symbol("manifest::read_applied_platform_preset")
        impl.symbol("brand_kit::BrandKitManifest")
        impl.symbol("brand_kit::AppliedBrandKitMetadata")
        impl.symbol("brand_kit::read_applied_brand_kit")
        impl.symbol("media_tool::MediaToolManifest")
        impl.symbol("media_tool::parse_whisper_output_bytes")
        impl.symbol("media_tool::build_transcript_caption_transaction")
        impl.symbol("social_copy::SocialCopyManifest")
        impl.symbol("social_copy::PlatformCopyGuide")
        impl.symbol("social_copy::CopyTemplate")
        impl.symbol("social_copy::CopyGuideEvaluation")
        impl.symbol("builtin::builtin_brand_kit_manifests")
        impl.symbol("skill::MarkdownSkill")
        impl.symbol("skill::ResolvedSkill")
        impl.symbol("skill::SkillSource")
        impl.symbol("skill::SkillStateScope")
        impl.symbol("skill::GlobalSkillsState")
        impl.symbol("skill::ProjectSkillsExt")
        impl.symbol("skill::read_project_skills_ext")
        impl.symbol("skill::build_set_project_skill_enabled_transaction")
        impl.symbol("builtin::builtin_platform_presets_manifest")
        impl.symbol("builtin::builtin_social_copy_manifest")
        impl.symbol("builtin::builtin_caption_styles_manifest")
        impl.symbol("builtin::builtin_starter_skills")
        impl.symbol("builtin::builtin_whisper_media_tool_manifest")
        impl.symbol("caption_style::CaptionStylePackManifest")
        impl.symbol("caption_style::CaptionStylePreset")
        impl.symbol("caption_style::ApplyCaptionStyleOptions")
        impl.symbol("caption_style::read_applied_caption_styles")
        impl.symbol("builtin::builtin_shader_pack_manifest")
        impl.symbol("shader_pack::ShaderPackManifest")
        impl.symbol("shader_pack::ShaderPackEntry")
        impl.symbol("shader_pack::ApplyShaderFilterOptions")
        impl.symbol("shader_pack::ApplyClipTransitionOptions")
        impl.symbol("wgsl_validate::validate_wgsl_shader_source")
    ]
}

impl.Bind(ref.component("zonda_engine")) {
    owns = [impl.glob("crates/zonda-engine/src/**")]
    code = [
        impl.symbol("bus::CommandBus")
        impl.symbol("snapshots::SnapshotKind")
        impl.symbol("snapshots::SnapshotMetadata")
        impl.symbol("snapshots::SnapshotStore")
        impl.symbol("store::ProjectEngine")
    ]
}

impl.Bind(ref.component("zonda_render")) {
    owns = [impl.glob("crates/zonda-render/src/**")]
    code = [
        impl.symbol("renderer::SceneRenderer")
        impl.symbol("renderer::ViewportDrawParams")
        impl.symbol("renderer::GuideRect")
        impl.symbol("renderer::GuideOverlayConfig")
        impl.symbol("renderer::DeviceKey")
        impl.symbol("renderer::Yuv420pPlaneData")
        impl.symbol("wgsl_runtime::validate_runtime_wgsl")
        impl.symbol("offscreen::OffscreenGpu")
    ]
}

impl.Bind(ref.component("zonda_media")) {
    owns = [impl.glob("crates/zonda-media/src/**")]
    code = [
        impl.symbol("audio::extract_audio_to_wav")
        impl.symbol("import::smart_media_import")
        impl.symbol("relink::relink_smart_media")
        impl.symbol("relink::relink_missing_media_from_dir")
        impl.symbol("relink::consolidate_project_media")
        impl.symbol("audio::probe_audio")
        impl.symbol("audio::decode_audio_pcm_48k_stereo")
        impl.symbol("audio::decode_audio_pcm_range_48k_stereo")
        impl.symbol("audio::mix_pcm_clips")
        impl.symbol("audio::mix_audio_plan")
        impl.symbol("decode::AsyncVideoDecoder")
        impl.symbol("decode::VideoDecoderSession")
        impl.symbol("decode::probe_video")
        impl.symbol("decode::decode_frame_at")
        impl.symbol("encode::AudioEncodeConfig")
        impl.symbol("encode::VideoFrameEncoder")
        impl.symbol("encode::ExportJobProgress")
        impl.symbol("encode::open_project_h264_mp4_encoder")
        impl.symbol("handoff::FrameHandoff")
    ]
}

impl.Bind(ref.component("zonda_acp")) {
    owns = [impl.glob("crates/zonda-acp/src/**")]
    code = [
        impl.symbol("client::AcpSession")
        impl.symbol("host::AgentHost")
        impl.symbol("host::MCP_TOOL_RENDER_FRAME")
        impl.symbol("host::RenderFrameRequest")
        impl.symbol("host::RenderFrameResult")
        impl.symbol("host::RenderFrameTarget")
        impl.symbol("host::build_zonda_mcp_server_config")
        impl.symbol("host::zonda_mcp_tool_descriptors")
        impl.symbol("profile::AgentProfile")
        impl.symbol("protocol::AgentEvent")
        impl.symbol("store::ChatStore")
        impl.symbol("store::validate_thread_id")
    ]
}

impl.Bind(ref.component("zondad")) {
    owns = [impl.glob("crates/zondad/src/**")]
    code = [
        impl.symbol("chat::ChatManager")
        impl.symbol("commands::CommandRegistry")
        impl.symbol("export::ExportJobManager")
        impl.symbol("export::TimedMp4ExportOutcome")
        impl.symbol("export::TimedMp4ExportRequest")
        impl.symbol("export::run_timed_mp4_export")
        impl.symbol("media_tool::run_media_tool_subprocess")
        impl.symbol("discovery::DiscoveryInfo")
        impl.symbol("mcp::DaemonAgentHost")
        impl.symbol("mcp::MCP_ENDPOINT_PATH")
        impl.symbol("security::RequestAuth")
        impl.symbol("security::SecurityState")
        impl.symbol("server::start_daemon")
        impl.symbol("client::DaemonClient")
        impl.symbol("mirror::DocumentMirror")
        impl.symbol("registry::ProjectRegistry")
    ]
}

impl.Bind(ref.component("zonda_cli")) {
    owns = [impl.glob("crates/zonda/src/**")]
    code = [
        impl.symbol("registry::CliError")
    ]
}

impl.Bind(ref.component("zonda_ui")) {
    # The brace keeps the simulated workspace copy (which omits scripts/) free of
    # bind/broken-anchor while still owning scripts/ftl-set.py in the real repo.
    owns = [
        impl.glob("{crates/zonda-ui/src/**,scripts/ftl-set.py}")
    ]
    code = [
        impl.symbol("brand_presets::BrandKitItem")
        impl.symbol("brand_presets::BrandPresetsCatalog")
        impl.symbol("brand_presets::BrandPresetsViewModel")
        impl.symbol("brand_presets::PlatformPresetItem")
        impl.symbol("brand_presets::PluginPackSource")
        impl.symbol("brand_presets::active_brand_kit_id")
        impl.symbol("brand_presets::active_platform_preset_id")
        impl.symbol("brand_presets::brand_kit_element_key")
        impl.symbol("brand_presets::platform_preset_element_key")
        impl.symbol("brand_presets::resolve_active_composition_id")
        impl.symbol("brand_presets::sanitize_key_segment")
        impl.symbol("brand_presets::validate_pack_id")
        impl.symbol("brand_presets::view_brand_presets_panel")
        impl.symbol("canvas_transform::ActiveLayerDrag")
        impl.symbol("canvas_transform::CanvasManipulationState")
        impl.symbol("canvas_transform::CanvasViewportTransform")
        impl.symbol("canvas_transform::DragCommitOutcome")
        impl.symbol("canvas_transform::DragMode")
        impl.symbol("canvas_transform::LayerBounds")
        impl.symbol("canvas_transform::ScaleHandle")
        impl.symbol("canvas_transform::SelectedLayerOverlay")
        impl.symbol("canvas_transform::ViewportEffectSiteMetrics")
        impl.symbol("canvas_transform::apply_preview_transform_to_scene")
        impl.symbol("canvas_transform::build_transform_layer_transaction")
        impl.symbol("canvas_transform::compute_layer_bounds")
        impl.symbol("canvas_transform::compute_selected_layer_overlay")
        impl.symbol("canvas_transform::hit_test_layer_at_canvas_point")
        impl.symbol("canvas_transform::hit_test_scale_handle")
        impl.symbol("canvas_transform::layer_natural_size")
        impl.symbol("copy_doc_editor::CopyDocEditorState")
        impl.symbol("copy_doc_editor::CopyGuideItem")
        impl.symbol("copy_doc_editor::CopyLimitStatusUi")
        impl.symbol("copy_doc_editor::CopyTemplateItem")
        impl.symbol("copy_doc_editor::CopyTemplateKindUi")
        impl.symbol("copy_doc_editor::LiveCopyGuideMetrics")
        impl.symbol("copy_doc_editor::SocialCopyCatalog")
        impl.symbol("copy_doc_editor::copy_doc_guide_chip_key")
        impl.symbol("copy_doc_editor::copy_doc_template_btn_key")
        impl.symbol("copy_doc_editor::count_graphemes")
        impl.symbol("copy_doc_editor::count_hashtags")
        impl.symbol("copy_doc_editor::detect_cta")
        impl.symbol("copy_doc_editor::evaluate_copy_guide_live")
        impl.symbol("copy_doc_editor::localized_guide_name")
        impl.symbol("copy_doc_editor::localized_template_name")
        impl.symbol("copy_doc_editor::measure_hook_graphemes")
        impl.symbol("copy_doc_editor::resolve_active_deliverable_id")
        impl.symbol("export::ExportDrawerCallbacks")
        impl.symbol("export::ExportDrawerState")
        impl.symbol("export::ExportDrawerViewModel")
        impl.symbol("export::ExportProfile")
        impl.symbol("export::ExportTargetKind")
        impl.symbol("export::RevealStatus")
        impl.symbol("export::deliverable_check_key")
        impl.symbol("export::deliverable_item_key")
        impl.symbol("export::display_export_path")
        impl.symbol("export::export_job_state_key")
        impl.symbol("export::profiles_for_composition")
        impl.symbol("export::progress_percent")
        impl.symbol("export::validate_reveal_export_path")
        impl.symbol("export::view_export_drawer")
        impl.symbol("export::view_export_trigger_button")
        impl.symbol("i18n::I18nCatalog")
        impl.symbol("layers::ActiveCompositionLayerTree")
        impl.symbol("layers::CompositionLayerHierarchy")
        impl.symbol("layers::LayerNodeKind")
        impl.symbol("layers::LayerPageGroup")
        impl.symbol("layers::LayerReorderDirection")
        impl.symbol("layers::LayerTreeActionError")
        impl.symbol("layers::LayerTreeEntry")
        impl.symbol("layers::LayersPanelState")
        impl.symbol("layers::TimedClipNode")
        impl.symbol("layers::TimedTrackGroup")
        impl.symbol("layers::build_active_composition_layer_tree")
        impl.symbol("layers::build_reorder_layer_to_index_transaction")
        impl.symbol("layers::build_reorder_layer_transaction")
        impl.symbol("layers::build_toggle_layer_lock_transaction")
        impl.symbol("layers::build_toggle_layer_visibility_transaction")
        impl.symbol("layers::layer_item_key")
        impl.symbol("layers::layer_lock_key")
        impl.symbol("layers::layer_move_down_key")
        impl.symbol("layers::layer_move_up_key")
        impl.symbol("layers::layer_name_key")
        impl.symbol("layers::layer_page_group_key")
        impl.symbol("layers::layer_page_header_key")
        impl.symbol("layers::layer_page_toggle_key")
        impl.symbol("layers::layer_visibility_key")
        impl.symbol("layers::localize_layer_tree_action_error")
        impl.symbol("layout::WorkspaceLayout")
        impl.symbol("layout::WorkspaceMode")
        impl.symbol("media::MediaInputError")
        impl.symbol("media::MediaStorageBadge")
        impl.symbol("media::SmartMediaListItem")
        impl.symbol("media::SmartMediaPanelState")
        impl.symbol("media::count_linked_media")
        impl.symbol("media::display_media_path")
        impl.symbol("media::format_media_size")
        impl.symbol("media::list_project_smart_media")
        impl.symbol("media::media_item_element_key")
        impl.symbol("media::media_kind_label_key")
        impl.symbol("media::media_missing_badge_key")
        impl.symbol("media::media_storage_badge_key")
        impl.symbol("media::missing_media_reason_key")
        impl.symbol("media::validate_media_input_path")
        impl.symbol("theme::DirectionCTheme")
        impl.symbol("daemon::DaemonConnection")
        impl.symbol("daemon::ReadOnlyMirror")
        impl.symbol("deliverables::CreatedDeliverableTx")
        impl.symbol("deliverables::DeliverableActionError")
        impl.symbol("deliverables::DeliverableCompositionKind")
        impl.symbol("deliverables::DeliverableListItem")
        impl.symbol("deliverables::DeliverablesPanelState")
        impl.symbol("deliverables::build_create_deliverable_transaction")
        impl.symbol("deliverables::build_rename_deliverable_transaction")
        impl.symbol("deliverables::list_project_deliverables")
        impl.symbol("deliverables::localize_deliverable_action_error")
        impl.symbol("deliverables::resolve_active_deliverable_id")
        impl.symbol("deliverables::resolve_active_deliverable_item")
        impl.symbol("deliverables::resolve_deliverable_id_for_composition")
        impl.symbol("palette::PaletteState")
        impl.symbol("palette::build_palette_items")
        impl.symbol("palette::build_palette_items_with_snapshots")
        impl.symbol("palette::filter_palette_items")
        impl.symbol("time_travel::SnapshotFilter")
        impl.symbol("time_travel::SnapshotRowView")
        impl.symbol("time_travel::TimeTravelState")
        impl.symbol("time_travel::build_snapshot_summary")
        impl.symbol("time_travel::checkpoint_label_error_key")
        impl.symbol("time_travel::display_snapshot_timestamp")
        impl.symbol("time_travel::format_snapshot_size")
        impl.symbol("time_travel::format_snapshot_timestamp")
        impl.symbol("time_travel::validate_checkpoint_label")
        impl.symbol("time_travel::validate_snapshot_id")
        impl.symbol("playback::VideoPlaybackController")
        impl.symbol("playback::VideoUploadTelemetry")
        impl.symbol("playback::ViewRebuildCounter")
        impl.symbol("playback::WakeupSlot")
        impl.symbol("playback::format_timecode")
        impl.symbol("playback::resolve_active_timed_composition")
        impl.symbol("timeline::SelectedTimelineClip")
        impl.symbol("timeline::TimelineLaneKind")
        impl.symbol("timeline::TimelineSnapshot")
        impl.symbol("timeline::build_timeline_snapshot")
        impl.symbol("timeline::build_split_clip_transaction")
        impl.symbol("timeline::build_trim_clip_in_transaction")
        impl.symbol("timeline::build_trim_clip_out_transaction")
        impl.symbol("timeline::build_move_clip_transaction")
        impl.symbol("timeline::build_ripple_delete_clip_transaction")
        impl.symbol("timeline_cache::CachedFilmstrip")
        impl.symbol("timeline_cache::CachedWaveform")
        impl.symbol("timeline_cache::ClipVisualKind")
        impl.symbol("timeline_cache::CompositionCachePlan")
        impl.symbol("timeline_cache::TimelineCacheContentKey")
        impl.symbol("timeline_cache::TimelineCacheJob")
        impl.symbol("timeline_cache::TimelineCacheResult")
        impl.symbol("timeline_cache::TimelineCacheWorker")
        impl.symbol("timeline_cache::TimelineCacheWorkerStats")
        impl.symbol("timeline_cache::WaveformPeakCache")
        impl.symbol("timeline_cache::collect_composition_cache_plan")
        impl.symbol("timeline_cache::load_or_generate_video_filmstrip")
        impl.symbol("timeline_cache::load_or_generate_waveform_peaks")
        impl.symbol("timeline_cache::warm_timeline_media_cache")
        impl.symbol("safe_zones::NormalizedSafeRect")
        impl.symbol("safe_zones::ResolvedSafeZonePreset")
        impl.symbol("safe_zones::SafeZoneError")
        impl.symbol("safe_zones::SafeZoneRects")
        impl.symbol("safe_zones::SafeZoneSource")
        impl.symbol("safe_zones::ScaledSafeZoneOverlay")
        impl.symbol("safe_zones::build_guide_overlay_config")
        impl.symbol("safe_zones::compute_scaled_safe_zones")
        impl.symbol("safe_zones::format_safe_zone_indicator_label")
        impl.symbol("safe_zones::infer_preset_from_dimensions")
        impl.symbol("safe_zones::parse_applied_preset_metadata")
        impl.symbol("safe_zones::preset_ext_key")
        impl.symbol("safe_zones::resolve_composition_safe_zones")
        impl.symbol("viewport::ViewportCompositor")
        impl.symbol("viewport::build_viewport_draw_params")
        impl.symbol("viewport::build_viewport_draw_params_with_zoom")
        impl.symbol("viewport::fit_canvas_rect_in_slot")
        impl.symbol("viewport::fit_canvas_rect_in_slot_with_zoom")
        impl.symbol("chat::ChatAgentProfile")
        impl.symbol("chat::ChatPaneState")
        impl.symbol("chat::ChatPreviewWorker")
        impl.symbol("chat::extract_render_frame_previews")
        impl.symbol("chat::resolve_safe_preview_path")
        impl.symbol("skills::SkillItem")
        impl.symbol("skills::SkillLocalizedMeta")
        impl.symbol("skills::SkillProvenance")
        impl.symbol("skills::SkillToggleScope")
        impl.symbol("skills::SkillsCatalog")
        impl.symbol("skills::SkillsPanelState")
        impl.symbol("skills::allocate_unique_skill_key_segments")
        impl.symbol("skills::localize_skill_error_reason")
        impl.symbol("skills::sanitize_skill_key_segment")
        impl.symbol("skills::skill_item_element_key")
        impl.symbol("skills::skill_source_badge_element_key")
        impl.symbol("skills::skill_toggle_element_key")
        impl.symbol("skills::validate_skill_id")
        impl.symbol("transcript::ActiveTranscriptView")
        impl.symbol("transcript::AvailableTranscriptOption")
        impl.symbol("transcript::MAX_VISIBLE_TRANSCRIPT_WORDS")
        impl.symbol("transcript::TranscriptActionError")
        impl.symbol("transcript::TranscriptPanelState")
        impl.symbol("transcript::TranscriptWordRow")
        impl.symbol("transcript::WordSpanSelection")
        impl.symbol("transcript::build_transcript_cut_transaction")
        impl.symbol("transcript::format_transcript_timestamp")
        impl.symbol("transcript::format_transcript_tree_marker")
        impl.symbol("transcript::localize_transcript_action_error")
        impl.symbol("transcript::resolve_active_transcript_view")
        impl.symbol("transcript::transcript_selector_key")
        impl.symbol("transcript::transcript_word_key")
        impl.symbol("transcript::word_seek_target_tick")
        impl.symbol("shell::run_shell")
    ]
}

impl.Bind(ref.invariant("strict_layer_firewall")) {
    verified_by = [
        impl.file("crates/zonda/tests/acceptance_workspace_and_ael.rs")
        impl.file("crates/zonda-doc/tests/acceptance_variables_and_bindings.rs")
        impl.file("crates/zonda-doc/tests/acceptance_wgsl_shader_effects.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_social_copy_helpers.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_caption_style_pack.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_wgsl_shader_packs.rs")
        impl.file("crates/zonda-render/tests/acceptance_animated_captions_and_goldens.rs")
        impl.file("crates/zonda-render/tests/acceptance_wgsl_filters_and_transitions.rs")
        impl.file("crates/zonda-acp/tests/acceptance_agent_host_and_mcp_config.rs")
        impl.file("crates/zonda-acp/tests/acceptance_render_frame_host_contract.rs")
        impl.file("crates/zonda-ui/tests/acceptance_canvas_viewport_and_slide_strip.rs")
        impl.file("crates/zonda-ui/tests/acceptance_video_playback_120hz.rs")
        impl.file("crates/zonda-ui/tests/acceptance_timeline_ui.rs")
        impl.file("crates/zonda-ui/tests/acceptance_brand_presets_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_time_travel_drawer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_safe_zone_overlay.rs")
        impl.file("crates/zonda-ui/tests/acceptance_export_drawer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_canvas_layer_manipulation.rs")
        impl.file("crates/zonda-ui/tests/acceptance_deliverables_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_acp_chat_pane.rs")
        impl.file("crates/zonda-ui/tests/acceptance_layers_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_copy_doc_editor.rs")
        impl.file("crates/zonda-ui/tests/acceptance_smart_media_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_skills_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_transcript_viewer.rs")
        impl.file("crates/zondad/tests/acceptance_campaign_pack_e2e.rs")
        impl.file("crates/zonda-ui/tests/acceptance_campaign_pack_ui_e2e.rs")
    ]
}

impl.Bind(ref.invariant("bounded_untrusted_parsing")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
        impl.file("crates/zonda-doc/tests/acceptance_variables_and_bindings.rs")
        impl.file("crates/zonda-doc/tests/acceptance_wgsl_shader_effects.rs")
        impl.file("crates/zonda-proto/tests/acceptance_proto_and_bounds.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_brand_kit.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_plugin_registry_and_presets.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_social_copy_helpers.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_caption_style_pack.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_wgsl_shader_packs.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_media_tool_whisper.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_starter_skills.rs")
        impl.file("crates/zonda-engine/tests/acceptance_command_bus_and_undo_redo.rs")
        impl.file("crates/zonda-engine/tests/acceptance_time_travel_snapshots.rs")
        impl.file("crates/zonda-media/tests/acceptance_smart_media_and_decode.rs")
        impl.file("crates/zonda-media/tests/acceptance_audio_mix_and_aac_mp4.rs")
        impl.file("crates/zonda-acp/tests/acceptance_acp_client_and_chat_store.rs")
        impl.file("crates/zonda-acp/tests/acceptance_agent_host_and_mcp_config.rs")
        impl.file("crates/zondad/tests/acceptance_daemon_security.rs")
        impl.file("crates/zondad/tests/acceptance_brand_kit_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry_brand_presets.rs")
        impl.file("crates/zondad/tests/acceptance_plugin_reload_and_presets.rs")
        impl.file("crates/zondad/tests/acceptance_social_copy_helpers.rs")
        impl.file("crates/zondad/tests/acceptance_caption_style_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_wgsl_shader_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_whisper_media_tool.rs")
        impl.file("crates/zondad/tests/acceptance_skills_reload_and_toggle.rs")
        impl.file("crates/zondad/tests/acceptance_acp_ws_and_persistence.rs")
        impl.file("crates/zondad/tests/acceptance_mcp_server_and_turn_snapshots.rs")
        impl.file("crates/zondad/tests/acceptance_render_frame_mcp.rs")
        impl.file("crates/zonda/tests/acceptance_cli_and_registry.rs")
        impl.file("crates/zonda/tests/acceptance_snapshot_cli.rs")
        impl.file("crates/zonda-ui/tests/acceptance_i18n_and_theme.rs")
        impl.file("crates/zonda-ui/tests/acceptance_brand_presets_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_safe_zone_overlay.rs")
        impl.file("crates/zondad/tests/acceptance_export_jobs_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_export_drawer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_acp_chat_pane.rs")
        impl.file("crates/zonda-ui/tests/acceptance_copy_doc_editor.rs")
        impl.file("crates/zondad/tests/acceptance_media_import_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_smart_media_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_skills_sidebar.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry_skills_reload.rs")
    ]
}

impl.Bind(ref.invariant("canonical_path_boundaries")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
        impl.file("crates/zonda-doc/tests/acceptance_timed_composition_and_eval.rs")
        impl.file("crates/zonda-doc/tests/acceptance_copy_docs.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_brand_kit.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_plugin_registry_and_presets.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_social_copy_helpers.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_caption_style_pack.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_wgsl_shader_packs.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_media_tool_whisper.rs")
        impl.file("crates/zonda-plugin/tests/acceptance_starter_skills.rs")
        impl.file("crates/zonda-engine/tests/acceptance_command_bus_and_undo_redo.rs")
        impl.file("crates/zonda-engine/tests/acceptance_time_travel_snapshots.rs")
        impl.file("crates/zonda-engine/tests/acceptance_copy_docs_and_snapshots.rs")
        impl.file("crates/zonda-acp/tests/acceptance_acp_client_and_chat_store.rs")
        impl.file("crates/zonda-acp/tests/acceptance_agent_host_and_mcp_config.rs")
        impl.file("crates/zondad/tests/acceptance_daemon_security.rs")
        impl.file("crates/zondad/tests/acceptance_brand_kit_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry.rs")
        impl.file("crates/zondad/tests/acceptance_plugin_reload_and_presets.rs")
        impl.file("crates/zondad/tests/acceptance_social_copy_helpers.rs")
        impl.file("crates/zondad/tests/acceptance_caption_style_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_wgsl_shader_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_whisper_media_tool.rs")
        impl.file("crates/zondad/tests/acceptance_skills_reload_and_toggle.rs")
        impl.file("crates/zondad/tests/acceptance_acp_ws_and_persistence.rs")
        impl.file("crates/zondad/tests/acceptance_mcp_server_and_turn_snapshots.rs")
        impl.file("crates/zondad/tests/acceptance_render_frame_mcp.rs")
        impl.file("crates/zondad/tests/acceptance_copy_doc_ws_sync.rs")
        impl.file("crates/zondad/tests/acceptance_media_relink_consolidate_ws.rs")
        impl.file("crates/zonda/tests/acceptance_cli_and_registry.rs")
        impl.file("crates/zonda/tests/acceptance_import_and_export_cli.rs")
        impl.file("crates/zonda/tests/acceptance_mp4_export_cli.rs")
        impl.file("crates/zonda/tests/acceptance_mp4_audio_export_cli.rs")
        impl.file("crates/zonda-doc/tests/acceptance_missing_media.rs")
        impl.file("crates/zonda-media/tests/acceptance_relink_and_consolidate.rs")
        impl.file("crates/zondad/tests/acceptance_media_relink_consolidate_ws.rs")
        impl.file("crates/zonda/tests/acceptance_media_relink_consolidate_cli.rs")
        impl.file("crates/zonda/tests/acceptance_render_frame_cli.rs")
        impl.file("crates/zonda/tests/acceptance_wgsl_render_frame_cli.rs")
        impl.file("crates/zonda/tests/acceptance_snapshot_cli.rs")
        impl.file("crates/zonda/tests/acceptance_tx_and_undo_redo_cli.rs")
        impl.file("crates/zonda-media/tests/acceptance_h264_mp4_encode.rs")
        impl.file("crates/zonda-doc/tests/acceptance_missing_media.rs")
        impl.file("crates/zonda-media/tests/acceptance_relink_and_consolidate.rs")
        impl.file("crates/zondad/tests/acceptance_media_relink_consolidate_ws.rs")
        impl.file("crates/zonda/tests/acceptance_media_relink_consolidate_cli.rs")
        impl.file("crates/zonda-ui/tests/acceptance_i18n_and_theme.rs")
        impl.file("crates/zonda-ui/tests/acceptance_daemon_and_switcher.rs")
        impl.file("crates/zonda-ui/tests/acceptance_timeline_ui.rs")
        impl.file("crates/zonda-ui/tests/acceptance_brand_presets_sidebar.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry_brand_presets.rs")
        impl.file("crates/zondad/tests/acceptance_export_jobs_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_export_drawer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_acp_chat_pane.rs")
        impl.file("crates/zonda-ui/tests/acceptance_copy_doc_editor.rs")
        impl.file("crates/zondad/tests/acceptance_media_import_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_smart_media_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_skills_sidebar.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry_skills_reload.rs")
    ]
}

impl.Bind(ref.invariant("deterministic_project_persistence")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_project_persistence.rs")
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
        impl.file("crates/zonda-doc/tests/acceptance_timed_composition_and_eval.rs")
        impl.file("crates/zonda-doc/tests/acceptance_variables_and_bindings.rs")
        impl.file("crates/zonda-doc/tests/acceptance_wgsl_shader_effects.rs")
        impl.file("crates/zonda-doc/tests/acceptance_copy_docs.rs")
    ]
}

impl.Bind(ref.invariant("exact_rational_time")) {
    verified_by = [
        impl.file("crates/zonda-time/tests/acceptance_exact_time.rs")
        impl.file("crates/zonda-doc/tests/acceptance_timed_composition_and_eval.rs")
        impl.file("crates/zonda-doc/tests/acceptance_animated_captions_eval.rs")
        impl.file("crates/zonda-doc/tests/acceptance_overlay_and_mp4_model.rs")
        impl.file("crates/zonda-doc/tests/acceptance_audio_tracks_and_eval.rs")
        impl.file("crates/zonda-proto/tests/acceptance_timeline_edit_proto.rs")
        impl.file("crates/zonda-engine/tests/acceptance_timeline_edit_transactions.rs")
        impl.file("crates/zonda/tests/acceptance_timeline_edit_render_cli.rs")
        impl.file("crates/zonda-engine/tests/acceptance_smart_media_transactions.rs")
        impl.file("crates/zondad/tests/acceptance_media_relink_consolidate_ws.rs")
        impl.file("crates/zonda/tests/acceptance_media_relink_consolidate_cli.rs")
    ]
}

impl.Bind(ref.invariant("non_destructive_smart_media")) {
    verified_by = [
        impl.file("crates/zonda-doc/tests/acceptance_static_composition_and_import.rs")
        impl.file("crates/zonda-media/tests/acceptance_smart_media_and_decode.rs")
        impl.file("crates/zonda-media/tests/acceptance_audio_mix_and_aac_mp4.rs")
        impl.file("crates/zondad/tests/acceptance_render_frame_mcp.rs")
        impl.file("crates/zonda/tests/acceptance_render_frame_cli.rs")
        impl.file("crates/zonda/tests/acceptance_wgsl_render_frame_cli.rs")
        impl.file("crates/zonda/tests/acceptance_mp4_export_cli.rs")
        impl.file("crates/zonda/tests/acceptance_mp4_audio_export_cli.rs")
        impl.file("crates/zonda-doc/tests/acceptance_missing_media.rs")
        impl.file("crates/zonda-media/tests/acceptance_relink_and_consolidate.rs")
        impl.file("crates/zondad/tests/acceptance_media_relink_consolidate_ws.rs")
        impl.file("crates/zonda/tests/acceptance_media_relink_consolidate_cli.rs")
        impl.file("crates/zondad/tests/acceptance_media_import_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_smart_media_sidebar.rs")
        impl.file("crates/zondad/tests/acceptance_campaign_pack_e2e.rs")
        impl.file("crates/zonda-ui/tests/acceptance_campaign_pack_ui_e2e.rs")
    ]
}

impl.Bind(ref.invariant("atomic_transactions_and_undo_redo")) {
    verified_by = [
        impl.file("crates/zonda-engine/tests/acceptance_command_bus_and_undo_redo.rs")
        impl.file("crates/zonda-engine/tests/acceptance_time_travel_snapshots.rs")
        impl.file("crates/zonda-engine/tests/acceptance_variables_transactions_and_undo.rs")
        impl.file("crates/zonda-engine/tests/acceptance_copy_docs_and_snapshots.rs")
        impl.file("crates/zonda-engine/tests/acceptance_timeline_edit_transactions.rs")
        impl.file("crates/zondad/tests/acceptance_brand_kit_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_social_copy_helpers.rs")
        impl.file("crates/zondad/tests/acceptance_daemon_lifecycle_and_sync.rs")
        impl.file("crates/zondad/tests/acceptance_variables_mirror_sync.rs")
        impl.file("crates/zondad/tests/acceptance_timeline_edit_mirror_sync.rs")
        impl.file("crates/zondad/tests/acceptance_mcp_server_and_turn_snapshots.rs")
        impl.file("crates/zondad/tests/acceptance_copy_doc_ws_sync.rs")
        impl.file("crates/zondad/tests/acceptance_skills_reload_and_toggle.rs")
        impl.file("crates/zonda/tests/acceptance_snapshot_cli.rs")
        impl.file("crates/zonda/tests/acceptance_tx_and_undo_redo_cli.rs")
        impl.file("crates/zonda/tests/acceptance_daemon_cli.rs")
        impl.file("crates/zonda/tests/acceptance_variables_export_cli.rs")
        impl.file("crates/zonda/tests/acceptance_timeline_edit_render_cli.rs")
        impl.file("crates/zonda-engine/tests/acceptance_smart_media_transactions.rs")
        impl.file("crates/zondad/tests/acceptance_media_relink_consolidate_ws.rs")
        impl.file("crates/zonda/tests/acceptance_media_relink_consolidate_cli.rs")
        impl.file("crates/zonda-ui/tests/acceptance_canvas_layer_manipulation.rs")
        impl.file("crates/zonda-ui/tests/acceptance_layers_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_copy_doc_editor.rs")
        impl.file("crates/zondad/tests/acceptance_media_import_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_transcript_viewer.rs")
    ]
}

impl.Bind(ref.invariant("localhost_daemon_security")) {
    verified_by = [
        impl.file("crates/zondad/tests/acceptance_brand_kit_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_social_copy_helpers.rs")
        impl.file("crates/zondad/tests/acceptance_daemon_lifecycle_and_sync.rs")
        impl.file("crates/zondad/tests/acceptance_daemon_security.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry_brand_presets.rs")
        impl.file("crates/zondad/tests/acceptance_acp_ws_and_persistence.rs")
        impl.file("crates/zondad/tests/acceptance_mcp_server_and_turn_snapshots.rs")
        impl.file("crates/zondad/tests/acceptance_render_frame_mcp.rs")
        impl.file("crates/zondad/tests/acceptance_copy_doc_ws_sync.rs")
        impl.file("crates/zondad/tests/acceptance_skills_reload_and_toggle.rs")
        impl.file("crates/zondad/tests/acceptance_media_relink_consolidate_ws.rs")
        impl.file("crates/zonda/tests/acceptance_daemon_cli.rs")
        impl.file("crates/zonda-ui/tests/acceptance_daemon_and_switcher.rs")
        impl.file("crates/zonda-ui/tests/acceptance_headless_shell.rs")
        impl.file("crates/zonda-ui/tests/acceptance_command_palette.rs")
        impl.file("crates/zonda-ui/tests/acceptance_headless_command_palette.rs")
        impl.file("crates/zonda-ui/tests/acceptance_canvas_viewport_and_slide_strip.rs")
        impl.file("crates/zonda-ui/tests/acceptance_video_playback_120hz.rs")
        impl.file("crates/zonda-ui/tests/acceptance_timeline_ui.rs")
        impl.file("crates/zonda-ui/tests/acceptance_brand_presets_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_time_travel_drawer.rs")
        impl.file("crates/zondad/tests/acceptance_time_travel_command_registry.rs")
        impl.file("crates/zonda-ui/tests/acceptance_safe_zone_overlay.rs")
        impl.file("crates/zondad/tests/acceptance_export_jobs_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_export_drawer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_canvas_layer_manipulation.rs")
        impl.file("crates/zonda-ui/tests/acceptance_deliverables_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_acp_chat_pane.rs")
        impl.file("crates/zonda-ui/tests/acceptance_layers_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_copy_doc_editor.rs")
        impl.file("crates/zondad/tests/acceptance_media_import_ws.rs")
        impl.file("crates/zonda-ui/tests/acceptance_smart_media_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_skills_sidebar.rs")
        impl.file("crates/zondad/tests/acceptance_command_registry_skills_reload.rs")
        impl.file("crates/zonda-ui/tests/acceptance_transcript_viewer.rs")
        impl.file("crates/zondad/tests/acceptance_campaign_pack_e2e.rs")
        impl.file("crates/zonda-ui/tests/acceptance_campaign_pack_ui_e2e.rs")
    ]
}

impl.Bind(ref.invariant("generic_bcp47_i18n")) {
    verified_by = [
        impl.file("crates/zonda-ui/tests/acceptance_i18n_and_theme.rs")
        impl.file("crates/zonda-ui/tests/acceptance_headless_shell.rs")
        impl.file("crates/zonda-ui/tests/acceptance_workspace_layout.rs")
        impl.file("crates/zonda-ui/tests/acceptance_command_palette.rs")
        impl.file("crates/zonda-ui/tests/acceptance_headless_command_palette.rs")
        impl.file("crates/zonda-ui/tests/acceptance_canvas_viewport_and_slide_strip.rs")
        impl.file("crates/zonda-ui/tests/acceptance_video_playback_120hz.rs")
        impl.file("crates/zonda-ui/tests/acceptance_timeline_ui.rs")
        impl.file("crates/zonda-ui/tests/acceptance_brand_presets_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_time_travel_drawer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_safe_zone_overlay.rs")
        impl.file("crates/zonda-ui/tests/acceptance_export_drawer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_canvas_layer_manipulation.rs")
        impl.file("crates/zonda-ui/tests/acceptance_deliverables_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_acp_chat_pane.rs")
        impl.file("crates/zonda-ui/tests/acceptance_layers_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_copy_doc_editor.rs")
        impl.file("crates/zonda-ui/tests/acceptance_smart_media_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_skills_sidebar.rs")
        impl.file("crates/zonda-ui/tests/acceptance_transcript_viewer.rs")
        impl.file("crates/zonda-ui/tests/acceptance_campaign_pack_ui_e2e.rs")
    ]
}

impl.Bind(ref.invariant("sqlite_time_travel_snapshots")) {
    verified_by = [
        impl.file("crates/zonda-engine/tests/acceptance_time_travel_snapshots.rs")
        impl.file("crates/zonda-engine/tests/acceptance_copy_docs_and_snapshots.rs")
        impl.file("crates/zondad/tests/acceptance_brand_kit_reload_and_apply.rs")
        impl.file("crates/zondad/tests/acceptance_mcp_server_and_turn_snapshots.rs")
        impl.file("crates/zonda/tests/acceptance_snapshot_cli.rs")
        impl.file("crates/zonda-ui/tests/acceptance_time_travel_drawer.rs")
        impl.file("crates/zondad/tests/acceptance_campaign_pack_e2e.rs")
        impl.file("crates/zonda-ui/tests/acceptance_campaign_pack_ui_e2e.rs")
    ]
}
