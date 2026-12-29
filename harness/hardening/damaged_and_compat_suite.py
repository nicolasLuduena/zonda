"""Damaged/truncated file recovery and forward-compatibility (`ext` & future features) suites."""

import hashlib
import json
import os
import shutil

from fault import (
    FIXTURES_DIR,
    FaultDaemon,
    canonical_project_state,
    expect,
    seed_rich_project,
    sha256_file,
    wait_export_done,
)


def _assert_rejected_cleanly(label, status, text, *expected_substrings):
    expect(status >= 400, f"{label}: expected error status, got {status}: {text[:300]}")
    low = text.lower()
    expect("error" in low and len(text.strip()) > 0, f"{label}: missing clear error message: {text[:300]}")
    if expected_substrings:
        expect(any(s.lower() in low for s in expected_substrings),
               f"{label}: expected one of {expected_substrings} in error: {text[:300]}")


def run_damaged_files_suite(zondad_bin, mock_acp_bin, scratch):
    """Tests truncated/corrupt zonda.json, undo_history.json, history.db, chats, and media."""
    base = os.path.join(scratch, "damaged")
    if os.path.exists(base):
        shutil.rmtree(base)
    os.makedirs(base)
    extra_env = {"ZONDA_MOCK_ACP_BIN": os.path.abspath(mock_acp_bin)}
    checks = 0

    with FaultDaemon(zondad_bin, os.path.join(base, "daemon"), extra_env=extra_env) as d:
        c = d.client()

        # 1. Truncated / damaged zonda.json
        p_doc = os.path.join(base, "damaged_doc")
        seed_rich_project(c, p_doc, os.path.join(base, "ext_doc"))
        doc_path = os.path.join(p_doc, "zonda.json")
        orig_doc = open(doc_path, "rb").read()
        for case, payload, hints in (
            ("truncated", orig_doc[:len(orig_doc) // 2], ("malformed", "eof")),
            ("zero_bytes", b"", ("malformed", "eof")),
            ("invalid_utf8", b"{\xff\xfe\xfd", ("utf-8", "utf8")),
            ("garbage", b"not json at all!!!", ("malformed", "expected")),
            ("future_schema", json.dumps({
                "schema_version": 99, "title": "Future",
                "created_at": "2026-12-29T00:00:00Z", "updated_at": "2026-12-29T00:00:00Z", "ext": {},
            }).encode(), ("schema_version", "unsupported")),
        ):
            open(doc_path, "wb").write(payload)
            st, txt = c.post_text("/v1/projects/open", {"path": p_doc})
            _assert_rejected_cleanly(f"zonda.json/{case}", st, txt, *hints)
            expect(open(doc_path, "rb").read() == payload,
                   f"zonda.json/{case}: damaged file was overwritten!")
            checks += 1
        # Way forward: restoring valid zonda.json lets the project open cleanly again.
        open(doc_path, "wb").write(orig_doc)
        c.ok("/v1/projects/snapshot", {"project_dir": p_doc})

        # 2. Truncated / damaged .zonda/undo_history.json
        p_hist = os.path.join(base, "damaged_hist")
        seed_rich_project(c, p_hist, os.path.join(base, "ext_hist"))
        hist_path = os.path.join(p_hist, ".zonda", "undo_history.json")
        doc_before = open(os.path.join(p_hist, "zonda.json"), "rb").read()
        orig_hist = open(hist_path, "rb").read()
        for case, payload, hints in (
            ("truncated", orig_hist[:len(orig_hist) // 2], ("undo history", "malformed", "eof")),
            ("zero_bytes", b"", ("undo history", "malformed", "eof")),
            ("invalid_utf8", b"{\xff\xfe", ("utf-8", "utf8", "undo history")),
            ("garbage", b"corrupt-history-bytes", ("undo history", "malformed")),
            ("future_schema", b'{"schema_version":99,"revision":0,"undo_stack":[],"redo_stack":[]}\n',
             ("schema_version", "unsupported")),
        ):
            open(hist_path, "wb").write(payload)
            st, txt = c.post_text("/v1/projects/snapshot", {"project_dir": p_hist})
            _assert_rejected_cleanly(f"undo_history.json/{case}", st, txt, *hints)
            expect(open(hist_path, "rb").read() == payload,
                   f"undo_history.json/{case}: damaged history was overwritten!")
            expect(open(os.path.join(p_hist, "zonda.json"), "rb").read() == doc_before,
                   f"undo_history.json/{case}: zonda.json was mutated!")
            checks += 1
        # Way forward: moving aside the gitignored undo_history.json recovers the project cleanly.
        os.unlink(hist_path)
        recovered = c.ok("/v1/projects/snapshot", {"project_dir": p_hist})
        expect(recovered["revision"] == 0, "undo_history recovery: expected fresh revision 0")

        # 2b. Truncated / damaged .zonda/commit.journal.json
        p_jrn = os.path.join(base, "damaged_journal")
        seed_rich_project(c, p_jrn, os.path.join(base, "ext_jrn"))
        jrn_path = os.path.join(p_jrn, ".zonda", "commit.journal.json")
        jrn_doc_before = open(os.path.join(p_jrn, "zonda.json"), "rb").read()
        for case, payload in (
            ("truncated", b'{"schema_version":1,"project_json":"{'),
            ("zero_bytes", b""),
            ("invalid_utf8", b'{\xff\xfe\xfd'),
            ("garbage", b"corrupt-commit-journal"),
        ):
            open(jrn_path, "wb").write(payload)
            st, txt = c.post_text("/v1/projects/open", {"path": p_jrn})
            _assert_rejected_cleanly(f"commit.journal.json/{case}", st, txt, "commit.journal.json", "history")
            expect(open(jrn_path, "rb").read() == payload,
                   f"commit.journal.json/{case}: damaged journal was overwritten!")
            expect(open(os.path.join(p_jrn, "zonda.json"), "rb").read() == jrn_doc_before,
                   f"commit.journal.json/{case}: zonda.json was mutated!")
            checks += 1
        # Way forward: moving aside the damaged commit.journal.json lets the project reopen cleanly.
        os.unlink(jrn_path)
        c.ok("/v1/projects/open", {"path": p_jrn})

        # 3. Truncated / damaged .zonda/history.db
        p_db = os.path.join(base, "damaged_db")
        seed_rich_project(c, p_db, os.path.join(base, "ext_db"))
        c.ok("/v1/projects/snapshots/create", {"project_dir": p_db, "label": "S1"})
        db_path = os.path.join(p_db, ".zonda", "history.db")
        orig_db = open(db_path, "rb").read()
        for case, payload, hints in (
            ("truncated_half", orig_db[:len(orig_db) // 2], ("snapshot", "malformed", "corrupt")),
            ("truncated_50b", orig_db[:50], ("snapshot", "malformed", "corrupt")),
            ("garbage_header", b"not-a-sqlite-database" * 16, ("not a database", "snapshot")),
        ):
            open(db_path, "wb").write(payload)
            st_l, txt_l = c.post_text("/v1/projects/snapshots/list", {"project_dir": p_db})
            _assert_rejected_cleanly(f"history.db/{case}/list", st_l, txt_l, *hints)
            st_c, txt_c = c.post_text("/v1/projects/snapshots/create", {"project_dir": p_db, "label": "S2"})
            _assert_rejected_cleanly(f"history.db/{case}/create", st_c, txt_c, *hints)
            expect(open(db_path, "rb").read() == payload,
                   f"history.db/{case}: damaged history.db was silently overwritten!")
            # Project itself must remain openable and editable even while history.db is damaged!
            c.ok("/v1/projects/snapshot", {"project_dir": p_db})
            checks += 1
        # Way forward: moving aside damaged history.db lets fresh snapshots succeed cleanly.
        os.unlink(db_path)
        c.ok("/v1/projects/snapshots/create", {"project_dir": p_db, "label": "Fresh After Recovery"})

        # 4. Truncated / damaged chat files & .index.json
        p_chat = os.path.join(base, "damaged_chat")
        seed_rich_project(c, p_chat, os.path.join(base, "ext_chat"))
        good_id = c.ok("/v1/chats/start", {
            "project_dir": p_chat, "profile": "mock", "program": os.path.abspath(mock_acp_bin),
        })["thread"]["id"]
        bad_id = c.ok("/v1/chats/start", {
            "project_dir": p_chat, "profile": "mock", "program": os.path.abspath(mock_acp_bin),
        })["thread"]["id"]
        bad_chat_path = os.path.join(p_chat, ".zonda", "chats", f"{bad_id}.json")
        idx_path = os.path.join(p_chat, ".zonda", "chats", ".index.json")
        bad_chat_orig = open(bad_chat_path, "rb").read()
        for case, payload in (
            ("truncated", bad_chat_orig[:28]),
            ("invalid_utf8", b'{"schema_version":1,\xff\xfe'),
        ):
            open(bad_chat_path, "wb").write(payload)
            open(idx_path, "wb").write(b"{broken-index")
            listed = c.ok("/v1/chats/list", {"project_dir": p_chat})
            expect([t["id"] for t in listed["threads"]] == [good_id],
                   f"chat/{case}: healthy chat hidden by damaged sibling: {listed}")
            unreadable_ids = [u["id"] for u in listed.get("unreadable", [])]
            expect(unreadable_ids == [bad_id], f"chat/{case}: damaged chat not reported unreadable: {listed}")
            st_g, txt_g = c.post_text("/v1/chats/get", {"project_dir": p_chat, "thread_id": bad_id})
            _assert_rejected_cleanly(f"chat/{case}/get", st_g, txt_g)
            expect(open(bad_chat_path, "rb").read() == payload,
                   f"chat/{case}: damaged chat file was silently overwritten!")
            checks += 1

        # 5. Truncated / damaged media files (both on import AND when an existing asset is damaged on disk)
        p_media = os.path.join(base, "damaged_media")
        ext_media = os.path.join(base, "ext_media")
        seed_rich_project(c, p_media, ext_media)
        bad_png = os.path.join(ext_media, "trunc.png")
        open(bad_png, "wb").write(open(os.path.join(FIXTURES_DIR, "a2_sample_quad.png"), "rb").read()[:24])
        bad_mp4 = os.path.join(ext_media, "trunc.mp4")
        open(bad_mp4, "wb").write(open(os.path.join(FIXTURES_DIR, "v1_bt709_quads.mp4"), "rb").read()[:64])
        bad_wav = os.path.join(ext_media, "garbage.wav")
        open(bad_wav, "wb").write(b"RIFF\x10\x00\x00\x00WAVEjunk")
        for label, path in (("png", bad_png), ("mp4", bad_mp4), ("wav", bad_wav)):
            st_i, txt_i = c.post_text("/v1/projects/media/import", {"project_dir": p_media, "source_path": path})
            _assert_rejected_cleanly(f"media/import_{label}", st_i, txt_i)
            checks += 1

        # Corrupt an already-imported PNG asset on disk -> export fails cleanly with no partial output;
        # relinking to a healthy file is the way forward and succeeds!
        snap = c.ok("/v1/projects/snapshot", {"project_dir": p_media})
        img_rel = snap["project"]["media"]["media-img"]["asset_path"]
        img_abs = os.path.join(p_media, img_rel)
        corrupt_bytes = b"\x89PNG\r\n\x1a\ncorrupt-payload"
        open(img_abs, "wb").write(corrupt_bytes)
        job = c.ok("/v1/exports/start", {
            "project_dir": p_media, "deliverable_id": "deliv-png", "format": "png", "output_name": "bad.png",
        })["job"]
        fin = wait_export_done(c, p_media, job["job_id"])
        expect(fin["progress"]["state"] == "failed" and fin["progress"].get("error"),
               f"corrupt asset export should fail cleanly: {fin}")
        expect(not os.path.exists(os.path.join(p_media, "exports", "bad.png")),
               "corrupt asset export left a partial PNG file!")
        expect(open(img_abs, "rb").read() == corrupt_bytes,
               "corrupt asset file was overwritten unexpectedly")
        # Way forward: relink to a healthy source file, consolidate into assets/, and export succeeds!
        healthy_png = os.path.join(ext_media, "quad.png")
        c.ok("/v1/projects/media/relink", {
            "project_dir": p_media, "media_id": "media-img", "candidate_path": healthy_png,
        })
        c.ok("/v1/projects/media/consolidate", {"project_dir": p_media, "media_ids": ["media-img"]})
        job2 = c.ok("/v1/exports/start", {
            "project_dir": p_media, "deliverable_id": "deliv-png", "format": "png", "output_name": "ok.png",
        })["job"]
        fin2 = wait_export_done(c, p_media, job2["job_id"])
        expect(fin2["progress"]["state"] == "completed", f"relinked healthy export failed: {fin2}")
        checks += 1

    return {"damaged_checks": checks}


def run_forward_compat_suite(zondad_bin, scratch):
    """Verifies unknown `ext` records and unsupported future/legacy features survive edits unchanged."""
    base = os.path.join(scratch, "forward_compat")
    if os.path.exists(base):
        shutil.rmtree(base)
    os.makedirs(base)
    proj = os.path.join(base, "project")
    ext_dir = os.path.join(base, "external")

    inline_wgsl = "fn fs_filter(c: vec4<f32>) -> vec4<f32> {\n    return c * 0.5;\n}\n"
    inline_wgsl_sha = hashlib.sha256(inline_wgsl.encode("utf-8")).hexdigest()
    future_project_ext = {
        "com.future.color_pipeline": {
            "schema_version": 3,
            "working_space": "acescg",
            "luts": [{"id": "lut-1", "gain": 1.25, "enabled": True, "notes": "español 🚀"}],
            "fallback": None,
        },
        "zonda.future_3d_stage": {
            "cameras": [{"id": "cam-1", "fov": 50.0, "ortho": False}],
            "nested": [[1, 2], {"k": "v"}],
        },
        "zonda.brand_kit": {
            "brand_kit_id": "acme",
            "name": "Acme",
            "version": "2.0.0",
            "palette": {"primary": {"r": 0.0, "g": 0.5, "b": 1.0, "a": 1.0}},
        },
        "zonda.shader_effects": {
            "schema_version": 1,
            "shaders": {
                "sh-inline": {
                    "id": "sh-inline",
                    "kind": "filter",
                    "name": "Future Grade",
                    "sha256": inline_wgsl_sha,
                    "source": {"storage": "inline", "wgsl": inline_wgsl},
                },
            },
            "layer_filters": {
                "comp-static": {"p1": {"l1": [{"id": "f1", "shader_id": "sh-inline", "enabled": True}]}},
            },
        },
    }
    future_var_ext = {
        "com.future.tokens": {"token_set": "brand-v3", "locked_by": "design-system", "flags": [True, False]},
    }
    future_raw_diff_entry = {
        "label": "Future Zonda 2.0 op",
        "forward_ops": [{
            "op": "future_3d_camera_orbit",
            "camera_id": "cam-1",
            "yaw_deg": 42.5,
        }],
        "previous_updated_at": "2026-12-29T09:59:00Z",
        "next_updated_at": "2026-12-29T10:00:00Z",
    }

    with FaultDaemon(zondad_bin, os.path.join(base, "d1")) as d1:
        c = d1.client()
        ctx = seed_rich_project(c, proj, ext_dir)
        # Inject unknown project ext, variable with unknown ext, and unmodeled DiffOp.Raw in undo_history.json.
        doc_path = os.path.join(proj, "zonda.json")
        doc = json.load(open(doc_path, "r", encoding="utf-8"))
        doc["ext"].update(future_project_ext)
        doc.setdefault("variables", {})["brand.tagline"] = {
            "id": "brand.tagline",
            "name": "Tagline",
            "value": {"type": "string", "value": "Initial"},
            "ext": future_var_ext,
        }
        with open(doc_path, "w", encoding="utf-8") as f:
            json.dump(doc, f, indent=2)
            f.write("\n")

        hist_path = os.path.join(proj, ".zonda", "undo_history.json")
        hist = json.load(open(hist_path, "r", encoding="utf-8"))
        hist["undo_stack"].insert(0, future_raw_diff_entry)
        with open(hist_path, "w", encoding="utf-8") as f:
            json.dump(hist, f, indent=2)
            f.write("\n")

    # Restart daemon cleanly and perform a wide set of edits elsewhere!
    with FaultDaemon(zondad_bin, os.path.join(base, "d2")) as d2:
        c = d2.client()
        snap0 = c.ok("/v1/projects/snapshot", {"project_dir": proj})
        for ns, expected_val in future_project_ext.items():
            expect(snap0["project"]["ext"].get(ns) == expected_val, f"forward_compat: lost ext `{ns}` on load")
        expect(snap0["project"]["variables"]["brand.tagline"]["ext"] == future_var_ext,
               "forward_compat: lost variable ext on load")

        # 1. Edit title + split clip + update Copy Doc + update variable value (without touching ext)
        split_at = ctx["clip_dur"] // 2
        c.ok("/v1/projects/tx", {
            "project_dir": proj,
            "transaction": {
                "label": "Edit elsewhere",
                "commands": [
                    {"type": "set_project_title", "title": "Edited Elsewhere"},
                    {"type": "split_clip", "composition_id": "comp-timed", "track_id": "t0",
                     "clip_id": "c0", "split_at": split_at, "new_clip_id": "c1", "new_clip_name": "Part 2"},
                    {"type": "update_copy_doc", "deliverable_id": "deliv-png", "copy_doc_id": "cd-1",
                     "content": "# Brief\nEdited elsewhere while preserving ext.\n"},
                    {"type": "set_variable", "variable_id": "brand.tagline",
                     "value": {"type": "string", "value": "Updated Value"}},
                ],
            },
        })
        # 2. Snapshot create, another edit, undo, redo, snapshot restore
        s = c.ok("/v1/projects/snapshots/create", {"project_dir": proj, "label": "With Future Ext"})["snapshot"]
        c.ok("/v1/projects/tx", {
            "project_dir": proj,
            "transaction": {"label": "Temp title", "commands": [{"type": "set_project_title", "title": "Temp"}]},
        })
        c.ok("/v1/projects/undo", {"project_dir": proj})
        snap_after_undo = c.ok("/v1/projects/snapshot", {"project_dir": proj})
        for ns, expected_val in future_project_ext.items():
            expect(snap_after_undo["project"]["ext"].get(ns) == expected_val,
                   f"forward_compat: ext `{ns}` changed after undo")
        expect(snap_after_undo["project"]["variables"]["brand.tagline"]["ext"] == future_var_ext,
               "forward_compat: variable ext changed after undo")

        c.ok("/v1/projects/redo", {"project_dir": proj})
        snap_after_redo = c.ok("/v1/projects/snapshot", {"project_dir": proj})
        for ns, expected_val in future_project_ext.items():
            expect(snap_after_redo["project"]["ext"].get(ns) == expected_val,
                   f"forward_compat: ext `{ns}` changed after redo")
        expect(snap_after_redo["project"]["variables"]["brand.tagline"]["ext"] == future_var_ext,
               "forward_compat: variable ext changed after redo")

        c.ok("/v1/projects/snapshots/restore", {"project_dir": proj, "snapshot_id": s["snapshot_id"]})
        # 3. Export PNG (inline shader must be skipped safely without crashing or mutating zonda.json)
        job = c.ok("/v1/exports/start", {
            "project_dir": proj, "deliverable_id": "deliv-png", "format": "png", "output_name": "compat.png",
        })["job"]
        fin = wait_export_done(c, proj, job["job_id"])
        expect(fin["progress"]["state"] == "completed", f"forward_compat export failed: {fin}")

    # Restart a third daemon and verify EVERY unknown ext & future record survived byte-equivalent on disk!
    with FaultDaemon(zondad_bin, os.path.join(base, "d3")) as d3:
        c = d3.client()
        final_snap = c.ok("/v1/projects/snapshot", {"project_dir": proj})
        disk_doc = json.load(open(os.path.join(proj, "zonda.json"), "r", encoding="utf-8"))
        disk_hist = json.load(open(os.path.join(proj, ".zonda", "undo_history.json"), "r", encoding="utf-8"))

        expect(final_snap["project"]["title"] == "Edited Elsewhere", "edit elsewhere did not persist")
        expect(final_snap["project"]["variables"]["brand.tagline"]["value"]["value"] == "Updated Value",
               "variable edit did not persist")
        for ns, expected_val in future_project_ext.items():
            expect(final_snap["project"]["ext"].get(ns) == expected_val,
                   f"forward_compat: ext `{ns}` changed in daemon snapshot")
            expect(disk_doc["ext"].get(ns) == expected_val,
                   f"forward_compat: ext `{ns}` changed on disk")
        expect(disk_doc["variables"]["brand.tagline"]["ext"] == future_var_ext,
               "forward_compat: variable ext changed on disk")
        expect("deliv-pdf" in disk_doc["deliverables"] and disk_doc["deliverables"]["deliv-pdf"]["format"] == "pdf",
               "forward_compat: PDF deliverable lost")
        expect(any(e.get("label") == "Future Zonda 2.0 op" and e["forward_ops"] == future_raw_diff_entry["forward_ops"]
                   for e in disk_hist["undo_stack"]),
               "forward_compat: unmodeled DiffOp.Raw entry lost from undo_history.json")

    return {"ext_namespaces_preserved": len(future_project_ext), "var_ext_preserved": True, "raw_diff_preserved": True}
