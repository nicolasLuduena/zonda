"""Reproducible SIGKILL crash-safety suite across all critical Zonda mutations."""

import copy
import http.client
import os
import random
import shutil
import signal
import struct
import time
import zlib

from fault import (
    FIXTURES_DIR,
    SECOND,
    FaultDaemon,
    HardeningFailure,
    canonical_project_state,
    expect,
    parse_trace_log,
    seed_rich_project,
    sha256_file,
    snapshot_tree_hashes,
    wait_chat_idle,
    wait_export_done,
)

CRITICAL_OPS = frozenset({
    "rename", "renameat", "renameat2",
    "link", "linkat",
    "unlink", "unlinkat",
    "fsync", "fdatasync",
})


def select_kill_points(events, seed, max_points=28):
    """Deterministically selects reproducible `(seq, op, half_write)` kill points."""
    if not events:
        return []
    if len(events) <= max_points:
        return [(seq, op, op in ("write", "pwrite")) for seq, op, _ in events]

    chosen = {}
    for seq, op, _ in events:
        if op in CRITICAL_OPS:
            chosen[seq] = (seq, op, False)

    for group_ops, hw in ((("open", "openat"), False), (("write", "pwrite"), True)):
        matching = [(seq, op) for seq, op, _ in events if op in group_ops]
        if matching:
            for idx in (0, len(matching) // 2, len(matching) - 1):
                seq, op = matching[idx]
                chosen.setdefault(seq, (seq, op, hw))

    remaining = [(seq, op) for seq, op, _ in events if seq not in chosen]
    rng = random.Random(seed)
    rng.shuffle(remaining)
    for seq, op in remaining:
        if len(chosen) >= max_points:
            break
        chosen[seq] = (seq, op, op in ("write", "pwrite"))
    return [chosen[k] for k in sorted(chosen)]


def normalize_state_for_compare(state, *, ignore_timestamps=False):
    """Normalizes dynamic timestamps/ephemeral fields when comparing BEFORE vs AFTER."""
    out = copy.deepcopy(state)
    if ignore_timestamps:
        out["project"]["created_at"] = "<ts>"
        out["project"]["updated_at"] = "<ts>"
    return out


def _verify_png_chunks(path, data):
    """Walks every PNG chunk validating length, CRC-32, IHDR first, and exact EOF after IEND."""
    expect(data.startswith(b"\x89PNG\r\n\x1a\n"), f"corrupt PNG signature at {path}")
    pos = 8
    n = len(data)
    seen_ihdr = False
    seen_iend = False
    while pos < n:
        expect(pos + 12 <= n, f"truncated PNG chunk header at offset {pos} in {path}")
        chunk_len = struct.unpack(">I", data[pos:pos + 4])[0]
        chunk_type = data[pos + 4:pos + 8]
        chunk_end = pos + 12 + chunk_len
        expect(chunk_end <= n, f"truncated PNG chunk `{chunk_type}` at offset {pos} in {path}")
        chunk_payload = data[pos + 8:pos + 8 + chunk_len]
        expected_crc = struct.unpack(">I", data[pos + 8 + chunk_len:chunk_end])[0]
        actual_crc = zlib.crc32(chunk_type + chunk_payload) & 0xFFFFFFFF
        expect(actual_crc == expected_crc, f"PNG CRC mismatch in chunk `{chunk_type}` of {path}")
        if pos == 8:
            expect(chunk_type == b"IHDR", f"PNG does not begin with IHDR in {path}")
            seen_ihdr = True
        pos = chunk_end
        if chunk_type == b"IEND":
            seen_iend = True
            expect(pos == n, f"trailing bytes ({n - pos}) after PNG IEND in {path}")
            break
    expect(seen_ihdr and seen_iend and pos == n, f"incomplete PNG structure at {path}")


def _verify_mp4_boxes(path, data):
    """Walks ISO BMFF top-level boxes through exact EOF, requiring `ftyp`, `moov`, and `mdat`."""
    pos = 0
    n = len(data)
    boxes = []
    while pos < n:
        expect(pos + 8 <= n, f"truncated MP4 box header at offset {pos} in {path}")
        size32, box_type = struct.unpack(">I4s", data[pos:pos + 8])
        if size32 == 1:
            expect(pos + 16 <= n, f"truncated 64-bit MP4 box header at offset {pos} in {path}")
            box_size = struct.unpack(">Q", data[pos + 8:pos + 16])[0]
            expect(box_size >= 16, f"invalid 64-bit MP4 box size {box_size} in {path}")
        elif size32 == 0:
            box_size = n - pos
        else:
            expect(size32 >= 8, f"invalid MP4 box size {size32} at offset {pos} in {path}")
            box_size = size32
        expect(pos + box_size <= n, f"truncated MP4 box `{box_type}` at offset {pos} in {path}")
        boxes.append(box_type)
        pos += box_size
    expect(pos == n and len(boxes) >= 3, f"incomplete MP4 box structure in {path}: {boxes}")
    expect(boxes[0] == b"ftyp", f"MP4 does not start with ftyp in {path}: {boxes}")
    expect(b"moov" in boxes and b"mdat" in boxes, f"MP4 missing moov/mdat in {path}: {boxes}")


def verify_valid_export_file(path, fmt):
    """Confirms an exported file on disk is complete and structurally valid (never partial)."""
    data = open(path, "rb").read()
    expect(len(data) > 0, f"export target {path} is 0 bytes")
    if fmt == "png":
        _verify_png_chunks(path, data)
    elif fmt == "pdf":
        expect(data.startswith(b"%PDF-") and b"startxref" in data[-1024:] and b"%%EOF" in data[-64:],
               f"partial/corrupt PDF left at {path} ({len(data)} bytes)")
    elif fmt == "mp4":
        _verify_mp4_boxes(path, data)


def run_sigkill_scenario(name, zondad_bin, preload_so, scratch, seed, setup_fn, action_fn, verify_fn,
                         extra_env=None):
    """Runs 1 trace pass + deterministic SIGKILL passes for one mutation scenario."""
    base_dir = os.path.join(scratch, f"sigkill_{name}")
    if os.path.exists(base_dir):
        shutil.rmtree(base_dir)
    os.makedirs(base_dir)

    # Pass 1: Trace all scoped mutating syscalls and capture exact BEFORE / AFTER states.
    trace_root = os.path.join(base_dir, "trace")
    proj_dir = os.path.join(trace_root, "project")
    ext_dir = os.path.join(trace_root, "external")
    arm_file = os.path.join(trace_root, "arm")
    log_path = os.path.join(trace_root, "trace.log")

    with FaultDaemon(zondad_bin, os.path.join(trace_root, "daemon"),
                     preload_so=preload_so, scope_dir=proj_dir, arm_file=arm_file,
                     log_path=log_path, extra_env=extra_env) as d:
        c = d.client()
        ctx = setup_fn(c, proj_dir, ext_dir)
        ext_before = snapshot_tree_hashes(ext_dir)
        before_state = canonical_project_state(c, proj_dir)
        d.arm()
        action_fn(c, proj_dir, ext_dir, ctx, wait_done=True)
        d.disarm()
        after_state = canonical_project_state(c, proj_dir)
        ext_after = snapshot_tree_hashes(ext_dir)
        expect(ext_before == ext_after, f"{name}: source media mutated during trace pass")

    events = parse_trace_log(log_path)
    expect(len(events) > 0, f"{name}: trace captured 0 mutating syscalls inside {proj_dir}")
    kill_points = select_kill_points(events, seed)

    before_hits = 0
    after_hits = 0
    killed_count = 0

    for seq, op, half_write in kill_points:
        run_root = os.path.join(base_dir, f"kill_{seq:04d}_{op}")
        k_proj = os.path.join(run_root, "project")
        k_ext = os.path.join(run_root, "external")
        k_arm = os.path.join(run_root, "arm")
        with FaultDaemon(zondad_bin, os.path.join(run_root, "daemon"),
                         preload_so=preload_so, scope_dir=k_proj, arm_file=k_arm,
                         kill_at=seq, half_write=half_write, extra_env=extra_env) as d:
            c = d.client(timeout=15)
            ctx = setup_fn(c, k_proj, k_ext)
            k_ext_before = snapshot_tree_hashes(k_ext)
            k_before = canonical_project_state(c, k_proj)
            d.arm()
            action_err = None
            try:
                action_fn(c, k_proj, k_ext, ctx, wait_done=True)
            except (http.client.HTTPException, ConnectionError, TimeoutError, OSError) as exc:
                action_err = exc
            # Wait briefly for SIGKILL if background worker (export/chat) was executing.
            deadline = time.monotonic() + 5.0
            while d.process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.02)
            rc = d.process.poll()
            expect(
                rc == -signal.SIGKILL,
                f"{name} kill@{seq}({op}): expected SIGKILL, got rc={rc} (action_err={action_err})",
            )
            killed_count += 1

        # Verify source media immutability BEFORE even restarting zondad.
        k_ext_after = snapshot_tree_hashes(k_ext)
        expect(k_ext_before == k_ext_after,
               f"{name} kill@{seq}({op}): external source media modified!")

        # Restart a completely clean daemon and verify exact BEFORE or AFTER state.
        with FaultDaemon(zondad_bin, os.path.join(run_root, "recover"), extra_env=extra_env) as rd:
            rc_client = rd.client()
            recovered = canonical_project_state(rc_client, k_proj)
            outcome = verify_fn(rc_client, k_proj, k_ext, ctx, k_before, after_state, recovered, seq, op)
            if outcome == "before":
                before_hits += 1
            elif outcome == "after":
                after_hits += 1
            # Verify the recovered project still accepts edits and undo cleanly.
            rc_client.ok("/v1/projects/tx", {
                "project_dir": k_proj,
                "transaction": {"label": "Post-recovery check", "commands": [
                    {"type": "set_project_title", "title": "Recovered OK"}
                ]},
            })
            rc_client.ok("/v1/projects/undo", {"project_dir": k_proj})

    expect(killed_count > 0, f"{name}: no SIGKILL fired across {len(kill_points)} kill points")
    return {
        "name": name,
        "trace_ops": len(events),
        "tested_kills": len(kill_points),
        "sigkills": killed_count,
        "before_hits": before_hits,
        "after_hits": after_hits,
    }


def _match_before_or_after(k_before, after_state, recovered, seq, op, name, *,
                           ignore_timestamps=False, extra_check=None):
    expect(recovered["project"]["created_at"] == k_before["project"]["created_at"],
           f"{name} kill@{seq}({op}): created_at unexpectedly changed!")
    nb = normalize_state_for_compare(k_before, ignore_timestamps=ignore_timestamps)
    na = normalize_state_for_compare(after_state, ignore_timestamps=ignore_timestamps)
    nr = normalize_state_for_compare(recovered, ignore_timestamps=ignore_timestamps)
    if extra_check:
        extra_check(nr)
    if nr == nb:
        return "before"
    if nr == na:
        return "after"
    # Diff the first mismatched key for clear diagnosis.
    diffs = []
    for k in sorted(set(nb) | set(na) | set(nr)):
        if nr.get(k) != nb.get(k) and nr.get(k) != na.get(k):
            diffs.append(f"key `{k}` matches neither before nor after")
        elif (nr.get(k) == nb.get(k)) != (nr == nb):
            diffs.append(f"mixed state on key `{k}` (before={nr.get(k) == nb.get(k)}, after={nr.get(k) == na.get(k)})")
    raise HardeningFailure(
        f"{name} kill@{seq}({op}): project opened IN BETWEEN before and after: {'; '.join(diffs) or 'state mismatch'}"
    )


def run_sigkill_suite(zondad_bin, mock_acp_bin, preload_so, scratch, seed=246):
    results = []

    # 1. Edit commit (clip split + title change)
    def setup_edit(c, proj, ext):
        return seed_rich_project(c, proj, ext)

    def act_edit(c, proj, ext, ctx, wait_done=True):
        split_at = ctx["clip_dur"] // 2
        c.ok("/v1/projects/tx", {
            "project_dir": proj,
            "transaction": {
                "label": "Split clip and retitle",
                "commands": [
                    {"type": "split_clip", "composition_id": "comp-timed", "track_id": "t0",
                     "clip_id": "c0", "split_at": split_at, "new_clip_id": "c1", "new_clip_name": "Right"},
                    {"type": "set_project_title", "title": "Edited Title"},
                ],
            },
        })

    def ver_strict(c, proj, ext, ctx, before, after, rec, seq, op, name="edit_commit"):
        return _match_before_or_after(before, after, rec, seq, op, name, ignore_timestamps=True)

    results.append(run_sigkill_scenario(
        "edit_commit", zondad_bin, preload_so, scratch, seed + 1,
        setup_edit, act_edit,
        lambda *a: ver_strict(*a, name="edit_commit"),
    ))

    # 2. Copy Doc edit (update existing Copy Doc + create new Copy Doc + delete unattached Copy Doc)
    def setup_copy_doc(c, proj, ext):
        ctx = seed_rich_project(c, proj, ext)
        c.ok("/v1/projects/tx", {
            "project_dir": proj,
            "transaction": {"label": "Add temp note", "commands": [
                {"type": "upsert_copy_doc", "path": "docs/obsolete.md", "content": "old note\n"}
            ]},
        })
        return ctx

    def act_copy_doc(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/projects/tx", {
            "project_dir": proj,
            "transaction": {
                "label": "Update, create and delete Copy Docs",
                "commands": [
                    {"type": "update_copy_doc", "deliverable_id": "deliv-png", "copy_doc_id": "cd-1",
                     "content": "# Brief\nUpdated copy after edit.\n"},
                    {"type": "create_copy_doc", "deliverable_id": "deliv-png",
                     "copy_doc": {"id": "cd-2", "title": "CTA", "path": "docs/cta.md"},
                     "content": "# CTA\nBuy now.\n"},
                    {"type": "delete_copy_doc", "path": "docs/obsolete.md"},
                ],
            },
        })

    results.append(run_sigkill_scenario(
        "copy_doc_edit", zondad_bin, preload_so, scratch, seed + 2,
        setup_copy_doc, act_copy_doc,
        lambda *a: ver_strict(*a, name="copy_doc_edit"),
    ))

    # 3a. Snapshot create (first snapshot: atomic genesis + insert)
    def act_snap_create(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/projects/snapshots/create", {"project_dir": proj, "label": "Checkpoint 1"})

    results.append(run_sigkill_scenario(
        "snapshot_create", zondad_bin, preload_so, scratch, seed + 3,
        setup_edit, act_snap_create,
        lambda *a: ver_strict(*a, name="snapshot_create"),
    ))

    # 3b. Snapshot create on existing history.db (exercises hot rollback-journal recovery on restart)
    def setup_snap_append(c, proj, ext):
        ctx = seed_rich_project(c, proj, ext)
        c.ok("/v1/projects/snapshots/create", {"project_dir": proj, "label": "Existing Base"})
        return ctx

    def act_snap_append(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/projects/snapshots/create", {"project_dir": proj, "label": "Checkpoint 2"})

    results.append(run_sigkill_scenario(
        "snapshot_create_append", zondad_bin, preload_so, scratch, seed + 13,
        setup_snap_append, act_snap_append,
        lambda *a: ver_strict(*a, name="snapshot_create_append"),
    ))

    # 4. Snapshot restore (restoring both zonda.json AND Copy Docs)
    def setup_snap_restore(c, proj, ext):
        ctx = seed_rich_project(c, proj, ext)
        snap = c.ok("/v1/projects/snapshots/create", {"project_dir": proj, "label": "Clean Base"})["snapshot"]
        c.ok("/v1/projects/tx", {
            "project_dir": proj,
            "transaction": {
                "label": "Diverge before restore",
                "commands": [
                    {"type": "set_project_title", "title": "Diverged"},
                    {"type": "update_copy_doc", "deliverable_id": "deliv-png", "copy_doc_id": "cd-1",
                     "content": "# Brief\nDiverged text.\n"},
                    {"type": "upsert_copy_doc", "path": "docs/extra.md", "content": "extra\n"},
                ],
            },
        })
        ctx["snapshot_id"] = snap["snapshot_id"]
        return ctx

    def act_snap_restore(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/projects/snapshots/restore", {"project_dir": proj, "snapshot_id": ctx["snapshot_id"]})

    def ver_snap_restore(c, proj, ext, ctx, before, after, rec, seq, op):
        # Note: restore takes an automatic "Before restore" snapshot in history.db right before committing
        # the restore transaction, so `snapshot_ids` may already include the auto-checkpoint if killed
        # between keep_before_restore and commit while the document itself is still BEFORE.
        nb = {k: before[k] for k in ("project", "revision", "can_undo", "can_redo", "copy_docs")}
        na = {k: after[k] for k in ("project", "revision", "can_undo", "can_redo", "copy_docs")}
        nr = {k: rec[k] for k in ("project", "revision", "can_undo", "can_redo", "copy_docs")}
        nb["project"] = {**nb["project"], "created_at": "<ts>", "updated_at": "<ts>"}
        na["project"] = {**na["project"], "created_at": "<ts>", "updated_at": "<ts>"}
        nr["project"] = {**nr["project"], "created_at": "<ts>", "updated_at": "<ts>"}
        if nr == nb:
            return "before"
        if nr == na:
            return "after"
        raise HardeningFailure(f"snapshot_restore kill@{seq}({op}): recovered state is neither BEFORE nor AFTER")

    results.append(run_sigkill_scenario(
        "snapshot_restore", zondad_bin, preload_so, scratch, seed + 4,
        setup_snap_restore, act_snap_restore, ver_snap_restore,
    ))

    # 5. Chat reply (running/saving turn with real mock ACP binary)
    def setup_chat(c, proj, ext):
        ctx = seed_rich_project(c, proj, ext)
        thread = c.ok("/v1/chats/start", {
            "project_dir": proj, "profile": "mock", "program": os.path.abspath(mock_acp_bin),
        })["thread"]
        ctx["thread_id"] = thread["id"]
        return ctx

    def act_chat(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/chats/prompt", {
            "project_dir": proj,
            "thread_id": ctx["thread_id"],
            "prompt": "Summarize this project briefly.",
        })
        if wait_done:
            wait_chat_idle(c, proj, ctx["thread_id"])

    def ver_chat(c, proj, ext, ctx, before, after, rec, seq, op):
        expect(rec["unreadable_chats"] == [], f"chat_reply kill@{seq}({op}): corrupted chat file: {rec['unreadable_chats']}")
        got = c.ok("/v1/chats/get", {"project_dir": proj, "thread_id": ctx["thread_id"]})["thread"]
        turns = got.get("turns", [])
        expect(len(turns) in (0, 1), f"chat_reply kill@{seq}({op}): unexpected turn count {len(turns)}")
        # Project document itself must remain valid and equal to BEFORE (read-only prompt).
        nb = normalize_state_for_compare(before, ignore_timestamps=True)
        nr = normalize_state_for_compare(rec, ignore_timestamps=True)
        expect(nr["project"] == nb["project"] and nr["revision"] == nb["revision"] and nr["copy_docs"] == nb["copy_docs"],
               f"chat_reply kill@{seq}({op}): project state corrupted")
        if len(turns) == 0:
            return "before"
        status = turns[0]["status"]
        expect(status in ("completed", "failed"),
               f"chat_reply kill@{seq}({op}): turn stuck in status `{status}` after restart")
        return "after" if status == "completed" else "before"

    results.append(run_sigkill_scenario(
        "chat_reply", zondad_bin, preload_so, scratch, seed + 5,
        setup_chat, act_chat, ver_chat,
        extra_env={"ZONDA_MOCK_ACP_BIN": os.path.abspath(mock_acp_bin)},
    ))

    # 6. Media import
    def setup_import(c, proj, ext):
        ctx = seed_rich_project(c, proj, ext)
        extra_mp4 = os.path.join(ext, "import_me.mp4")
        shutil.copy2(os.path.join(FIXTURES_DIR, "media_quads.mp4"), extra_mp4)
        ctx["import_src"] = extra_mp4
        return ctx

    def act_import(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/projects/media/import", {
            "project_dir": proj, "source_path": ctx["import_src"], "media_id": "media-imported",
        })

    results.append(run_sigkill_scenario(
        "media_import", zondad_bin, preload_so, scratch, seed + 6,
        setup_import, act_import,
        lambda *a: ver_strict(*a, name="media_import"),
    ))

    # 7. Media relink (relinking a missing external video + missing copied font)
    def setup_relink(c, proj, ext):
        ctx = seed_rich_project(c, proj, ext)
        orig_dir = os.path.join(ext, "orig")
        moved_dir = os.path.join(ext, "moved")
        os.makedirs(orig_dir, exist_ok=True)
        os.makedirs(moved_dir, exist_ok=True)
        orig_vid = os.path.join(orig_dir, "reel_ext.mp4")
        shutil.copy2(os.path.join(FIXTURES_DIR, "media_rot90.mp4"), orig_vid)
        # Import then relink to external PathReference, then move it so it becomes missing.
        c.ok("/v1/projects/media/import", {"project_dir": proj, "source_path": orig_vid, "media_id": "media-ext"})
        c.ok("/v1/projects/media/relink", {
            "project_dir": proj, "media_id": "media-ext", "candidate_path": orig_vid,
        })
        moved_vid = os.path.join(moved_dir, "reel_moved.mp4")
        shutil.move(orig_vid, moved_vid)
        # Also import a font from orig/ and move+rename it to moved/ so relink copies it back into assets/.
        font_orig = os.path.join(orig_dir, "block_orig.ttf")
        font_moved = os.path.join(moved_dir, "block_moved.ttf")
        shutil.copy2(os.path.join(FIXTURES_DIR, "fonts", "zonda-fixture-block.ttf"), font_orig)
        font_imp = c.ok("/v1/projects/media/import", {
            "project_dir": proj, "source_path": font_orig, "media_id": "media-font",
        })["media"]
        os.unlink(os.path.join(proj, font_imp["asset_path"]))
        shutil.move(font_orig, font_moved)
        ctx["search_dir"] = moved_dir
        return ctx

    def act_relink(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/projects/media/relink", {
            "project_dir": proj, "search_dir": ctx["search_dir"], "require_checksum_match": True,
        })

    def ver_relink(c, proj, ext, ctx, before, after, rec, seq, op):
        # Paths inside k_ext differ per kill_XXXX folder, so replace temp run folder prefix in asset_path.
        def norm_paths(st, ext_root):
            s = normalize_state_for_compare(st, ignore_timestamps=True)
            for m in s["project"].get("media", {}).values():
                if isinstance(m.get("asset_path"), str) and m["asset_path"].startswith(ext_root):
                    m["asset_path"] = "<EXT>" + m["asset_path"][len(ext_root):]
            for mm in s.get("missing_media", []):
                if isinstance(mm.get("expected_path"), str) and mm["expected_path"].startswith(ext_root):
                    mm["expected_path"] = "<EXT>" + mm["expected_path"][len(ext_root):]
            return s

        trace_ext = os.path.join(os.path.dirname(os.path.dirname(ext)), "trace", "external")
        nb = norm_paths(before, ext)
        na = norm_paths(after, trace_ext)
        nr = norm_paths(rec, ext)
        if nr == nb:
            return "before"
        if nr == na:
            return "after"
        raise HardeningFailure(f"media_relink kill@{seq}({op}): recovered state is neither BEFORE nor AFTER")

    results.append(run_sigkill_scenario(
        "media_relink", zondad_bin, preload_so, scratch, seed + 7,
        setup_relink, act_relink, ver_relink,
    ))

    # 8. Project consolidate (materializing external PathReference into assets/)
    def setup_consolidate(c, proj, ext):
        ctx = seed_rich_project(c, proj, ext)
        ext_vid = os.path.join(ext, "external_source.mp4")
        shutil.copy2(os.path.join(FIXTURES_DIR, "v1_yuv444p_clip.mp4"), ext_vid)
        c.ok("/v1/projects/media/import", {"project_dir": proj, "source_path": ext_vid, "media_id": "media-ext"})
        c.ok("/v1/projects/media/relink", {
            "project_dir": proj, "media_id": "media-ext", "candidate_path": ext_vid,
        })
        ctx["ext_vid"] = ext_vid
        return ctx

    def act_consolidate(c, proj, ext, ctx, wait_done=True):
        c.ok("/v1/projects/media/consolidate", {"project_dir": proj})

    results.append(run_sigkill_scenario(
        "project_consolidate", zondad_bin, preload_so, scratch, seed + 8,
        setup_consolidate, act_consolidate,
        lambda *a: ver_relink(*a),
    ))

    # 9a, 9b, 9c. Export (PNG, PDF, MP4) — no partial export at target path, project untouched!
    for idx, (fmt, deliv_id, out_name) in enumerate((
        ("png", "deliv-png", "poster.png"),
        ("pdf", "deliv-pdf", "deck.pdf"),
        ("mp4", "deliv-mp4", "reel.mp4"),
    )):
        def _make_act(did, f, name):
            def act(c, proj, ext, ctx, wait_done=True):
                job = c.ok("/v1/exports/start", {
                    "project_dir": proj, "deliverable_id": did, "format": f, "output_name": name,
                })["job"]
                if wait_done:
                    fin = wait_export_done(c, proj, job["job_id"])
                    expect(fin["progress"]["state"] == "completed", f"trace export {f} failed: {fin}")
            return act

        def _make_ver(f, name):
            def ver(c, proj, ext, ctx, before, after, rec, seq, op):
                expect(rec == before, f"export_{f} kill@{seq}({op}): project state changed during export")
                target = os.path.join(proj, "exports", name)
                if os.path.exists(target):
                    verify_valid_export_file(target, f)
                    return "after"
                return "before"
            return ver

        results.append(run_sigkill_scenario(
            f"export_{fmt}", zondad_bin, preload_so, scratch, seed + 9 + idx,
            setup_edit, _make_act(deliv_id, fmt, out_name), _make_ver(fmt, out_name),
        ))

    return results
