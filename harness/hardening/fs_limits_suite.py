"""Full-disk (ENOSPC) and read-only filesystem durability suites."""

import os
import shutil
import subprocess
import sys

from fault import (
    FIXTURES_DIR,
    SECOND,
    FaultDaemon,
    HardeningFailure,
    canonical_project_state,
    expect,
    parse_trace_log,
    seed_rich_project,
    snapshot_tree_hashes,
    wait_export_done,
)


def _assert_error_reply(label, status, text):
    expect(status >= 400, f"{label}: expected failure status, got {status}: {text[:300]}")
    expect(len(text.strip()) > 0, f"{label}: empty error body")
    expect("error" in text.lower(), f"{label}: unclear error reply: {text[:300]}")


def _exercise_all_mutations_expect_failure(c, proj, ext, ctx, mode_label, mock_acp_bin):
    """Attempts every critical mutation and verifies clear failure + zero corruption."""
    # 1. Edit commit
    st, txt = c.post_text("/v1/projects/tx", {
        "project_dir": proj,
        "transaction": {"label": "Edit", "commands": [{"type": "set_project_title", "title": "Should Fail"}]},
    })
    _assert_error_reply(f"{mode_label}/edit_commit", st, txt)

    # 2. Copy Doc edit
    st, txt = c.post_text("/v1/projects/tx", {
        "project_dir": proj,
        "transaction": {"label": "Copy Doc", "commands": [
            {"type": "update_copy_doc", "deliverable_id": "deliv-png", "copy_doc_id": "cd-1", "content": "Modified\n"}
        ]},
    })
    _assert_error_reply(f"{mode_label}/copy_doc_edit", st, txt)

    # 3. Snapshot create
    st, txt = c.post_text("/v1/projects/snapshots/create", {"project_dir": proj, "label": "Should Fail"})
    _assert_error_reply(f"{mode_label}/snapshot_create", st, txt)

    # 4. Snapshot restore
    st, txt = c.post_text("/v1/projects/snapshots/restore", {
        "project_dir": proj, "snapshot_id": ctx["snapshot_id"],
    })
    _assert_error_reply(f"{mode_label}/snapshot_restore", st, txt)

    # 5a. Chat start
    st, txt = c.post_text("/v1/chats/start", {
        "project_dir": proj, "profile": "mock", "program": os.path.abspath(mock_acp_bin),
    })
    _assert_error_reply(f"{mode_label}/chat_start", st, txt)

    # 5b. Chat reply on existing thread
    st, txt = c.post_text("/v1/chats/prompt", {
        "project_dir": proj, "thread_id": ctx["thread_id"], "prompt": "Should fail on read-only/full disk",
    })
    _assert_error_reply(f"{mode_label}/chat_prompt", st, txt)

    # 6. Media import
    st, txt = c.post_text("/v1/projects/media/import", {
        "project_dir": proj, "source_path": ctx["import_src"], "media_id": "media-new",
    })
    _assert_error_reply(f"{mode_label}/media_import", st, txt)

    # 7. Media relink
    st, txt = c.post_text("/v1/projects/media/relink", {
        "project_dir": proj, "media_id": "media-ext", "candidate_path": ctx["ext_vid"],
    })
    _assert_error_reply(f"{mode_label}/media_relink", st, txt)

    # 8. Project consolidate
    st, txt = c.post_text("/v1/projects/media/consolidate", {"project_dir": proj})
    _assert_error_reply(f"{mode_label}/consolidate", st, txt)

    # 9. Exports (PNG, PDF, MP4) — must fail either synchronously or in worker with NO partial target file.
    for fmt, did, out_name in (
        ("png", "deliv-png", "ro_poster.png"),
        ("pdf", "deliv-pdf", "ro_deck.pdf"),
        ("mp4", "deliv-mp4", "ro_reel.mp4"),
    ):
        st, txt = c.post_text("/v1/exports/start", {
            "project_dir": proj, "deliverable_id": did, "format": fmt, "output_name": out_name,
        })
        if st == 200:
            import json
            job_id = json.loads(txt)["job"]["job_id"]
            fin = wait_export_done(c, proj, job_id)
            expect(fin["progress"]["state"] == "failed" and fin["progress"].get("error"),
                   f"{mode_label}/export_{fmt}: expected failed export with error, got {fin}")
        else:
            _assert_error_reply(f"{mode_label}/export_{fmt}", st, txt)
        target = os.path.join(proj, "exports", out_name)
        expect(not os.path.exists(target), f"{mode_label}/export_{fmt}: partial export left at {target}")


def _seed_fs_limit_project(c, proj, ext, mock_acp_bin):
    ctx = seed_rich_project(c, proj, ext)
    # Create an existing snapshot + an existing chat + an external PathReference for consolidate/relink.
    snap = c.ok("/v1/projects/snapshots/create", {"project_dir": proj, "label": "Baseline"})["snapshot"]
    ctx["snapshot_id"] = snap["snapshot_id"]
    ext_vid = os.path.join(ext, "ext_source.mp4")
    shutil.copy2(os.path.join(FIXTURES_DIR, "v1_yuv444p_clip.mp4"), ext_vid)
    c.ok("/v1/projects/media/import", {"project_dir": proj, "source_path": ext_vid, "media_id": "media-ext"})
    c.ok("/v1/projects/media/relink", {"project_dir": proj, "media_id": "media-ext", "candidate_path": ext_vid})
    ctx["ext_vid"] = ext_vid
    import_src = os.path.join(ext, "extra_import.mp4")
    shutil.copy2(os.path.join(FIXTURES_DIR, "media_quads.mp4"), import_src)
    ctx["import_src"] = import_src
    chat = c.ok("/v1/chats/start", {
        "project_dir": proj, "profile": "mock", "program": os.path.abspath(mock_acp_bin),
    })["thread"]
    ctx["thread_id"] = chat["id"]
    # Diverge slightly so snapshot restore would actually mutate files if allowed.
    c.ok("/v1/projects/tx", {
        "project_dir": proj,
        "transaction": {"label": "Diverge", "commands": [{"type": "set_project_title", "title": "After Baseline"}]},
    })
    return ctx


def _chmod_tree(root, dir_mode, file_mode):
    if dir_mode & 0o200:
        # Making writable: top-down.
        for dirpath, dirnames, filenames in os.walk(root):
            os.chmod(dirpath, dir_mode)
            for fn in filenames:
                p = os.path.join(dirpath, fn)
                if not os.path.islink(p):
                    os.chmod(p, file_mode)
    else:
        # Making read-only: bottom-up so child permissions can still be changed.
        for dirpath, dirnames, filenames in os.walk(root, topdown=False):
            for fn in filenames:
                p = os.path.join(dirpath, fn)
                if not os.path.islink(p):
                    os.chmod(p, file_mode)
            os.chmod(dirpath, dir_mode)


def run_readonly_suite(zondad_bin, mock_acp_bin, scratch):
    """Tests all critical mutations against a read-only mount (UID 0 safe) or `chmod 0555/0444`."""
    base = os.path.join(scratch, "readonly")
    if os.path.exists(base):
        _chmod_tree(base, 0o755, 0o644)
        shutil.rmtree(base)
    os.makedirs(base)

    # Prefer a kernel read-only bind mount via `unshare -r -m` (enforced even under UID 0).
    if can_mount_small_tmpfs():
        helper = os.path.join(os.path.dirname(__file__), "ro_worker.py")
        res = subprocess.run(
            ["unshare", "-r", "-m", sys.executable, "-B", helper,
             os.path.abspath(zondad_bin), os.path.abspath(mock_acp_bin), os.path.abspath(base)],
            capture_output=True, text=True, timeout=120,
        )
        expect(res.returncode == 0, f"readonly_mount failed:\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")
        return {"mode": "readonly_mount", "actions_verified": 12, "kernel_ro_mount": True}

    expect(os.geteuid() != 0,
           "readonly suite cannot rely on chmod 0555/0444 under UID 0 without unprivileged user namespaces")
    proj = os.path.join(base, "project")
    ext = os.path.join(base, "external")
    extra_env = {"ZONDA_MOCK_ACP_BIN": os.path.abspath(mock_acp_bin)}

    with FaultDaemon(zondad_bin, os.path.join(base, "daemon"), extra_env=extra_env) as d:
        c = d.client()
        ctx = _seed_fs_limit_project(c, proj, ext, mock_acp_bin)
        os.makedirs(os.path.join(proj, "exports"), exist_ok=True)
        before_state = canonical_project_state(c, proj)
        before_files = snapshot_tree_hashes(proj)
        before_ext = snapshot_tree_hashes(ext)

        _chmod_tree(proj, 0o555, 0o444)
        try:
            _exercise_all_mutations_expect_failure(c, proj, ext, ctx, "readonly", mock_acp_bin)
        finally:
            _chmod_tree(proj, 0o755, 0o644)

        after_files = snapshot_tree_hashes(proj)
        after_ext = snapshot_tree_hashes(ext)
        expect(before_files == after_files,
               f"readonly: project files changed! before={sorted(before_files)} after={sorted(after_files)}")
        expect(before_ext == after_ext, "readonly: external source media changed!")
        expect(canonical_project_state(c, proj) == before_state, "readonly: logical project state changed!")

    return {"mode": "readonly_chmod", "actions_verified": 12, "files_intact": len(before_files)}


def run_enospc_preload_suite(zondad_bin, mock_acp_bin, preload_so, scratch):
    """Tests immediate AND mid-write ENOSPC via deterministic LD_PRELOAD fault injection."""
    base = os.path.join(scratch, "enospc_preload")
    if os.path.exists(base):
        shutil.rmtree(base)
    os.makedirs(base)
    proj = os.path.join(base, "project")
    ext = os.path.join(base, "external")
    arm = os.path.join(base, "arm")
    extra_env = {"ZONDA_MOCK_ACP_BIN": os.path.abspath(mock_acp_bin)}

    # Mode A: Immediate ENOSPC at first mutating syscall (completely full disk).
    with FaultDaemon(zondad_bin, os.path.join(base, "daemon"), preload_so=preload_so,
                     scope_dir=proj, arm_file=arm, enospc_at=1, half_write=True, extra_env=extra_env) as d:
        c = d.client()
        ctx = _seed_fs_limit_project(c, proj, ext, mock_acp_bin)
        before_state = canonical_project_state(c, proj)
        before_files = snapshot_tree_hashes(proj)
        before_ext = snapshot_tree_hashes(ext)

        d.arm()
        _exercise_all_mutations_expect_failure(c, proj, ext, ctx, "enospc_preload", mock_acp_bin)
        d.disarm()

        after_files = snapshot_tree_hashes(proj)
        after_ext = snapshot_tree_hashes(ext)
        expect(before_files == after_files,
               f"enospc_preload: project files changed! diff={set(before_files.items()) ^ set(after_files.items())}")
        expect(before_ext == after_ext, "enospc_preload: external source media changed!")
        expect(canonical_project_state(c, proj) == before_state, "enospc_preload: logical state changed!")

    # Mode B: Mid-write ENOSPC on journal write, post-journal Copy Doc/zonda.json/undo_history writes,
    # and MP4 export! First trace the multi-file tx to target exact post-journal syscall steps.
    tx_body = {
        "label": "Mid ENOSPC multi-file",
        "commands": [
            {"type": "set_project_title", "title": "After Mid ENOSPC"},
            {"type": "update_copy_doc", "deliverable_id": "deliv-png", "copy_doc_id": "cd-1",
             "content": "# Brief\nUpdated in multi-file commit.\n"},
        ],
    }
    trace_sub = os.path.join(base, "tx_trace")
    t_proj = os.path.join(trace_sub, "project")
    t_ext = os.path.join(trace_sub, "external")
    t_arm = os.path.join(trace_sub, "arm")
    t_log = os.path.join(trace_sub, "trace.log")
    with FaultDaemon(zondad_bin, os.path.join(trace_sub, "daemon"), preload_so=preload_so,
                     scope_dir=t_proj, arm_file=t_arm, log_path=t_log, extra_env=extra_env) as td:
        tc = td.client()
        _seed_fs_limit_project(tc, t_proj, t_ext, mock_acp_bin)
        td.arm()
        tc.ok("/v1/projects/tx", {"project_dir": t_proj, "transaction": tx_body})
        td.disarm()
        tx_after_ref = canonical_project_state(tc, t_proj)

    trace_events = parse_trace_log(t_log)
    # Pick exact steps hitting: journal write, Copy Doc write, zonda.json write, and undo_history.json write.
    post_journal_steps = []
    for tag, match_sub in (
        ("tx_journal_enospc", "commit.journal.json"),
        ("tx_copydoc_enospc", "brief.md"),
        ("tx_project_enospc", "zonda.json"),
        ("tx_history_enospc", "undo_history.json"),
    ):
        found = next((seq for seq, op, p in trace_events if op == "write" and match_sub in os.path.basename(p)), None)
        expect(found is not None, f"enospc_preload: trace did not capture write for {match_sub}")
        post_journal_steps.append((tag, found))

    for label, step in post_journal_steps:
        sub = os.path.join(base, label)
        s_proj = os.path.join(sub, "project")
        s_ext = os.path.join(sub, "external")
        s_arm = os.path.join(sub, "arm")
        with FaultDaemon(zondad_bin, os.path.join(sub, "daemon"), preload_so=preload_so,
                         scope_dir=s_proj, arm_file=s_arm, enospc_at=step, half_write=True,
                         extra_env=extra_env) as d:
            c = d.client()
            _seed_fs_limit_project(c, s_proj, s_ext, mock_acp_bin)
            before_state = canonical_project_state(c, s_proj)
            before_ext = snapshot_tree_hashes(s_ext)
            d.arm()
            st, txt = c.post_text("/v1/projects/tx", {"project_dir": s_proj, "transaction": tx_body})
            _assert_error_reply(label, st, txt)
            d.disarm()
            expect(snapshot_tree_hashes(s_ext) == before_ext, f"{label}: source media modified!")

        # Once space is freed and a clean daemon opens the project, it must converge to exact BEFORE or exact AFTER
        # (never split-brain between Copy Docs, zonda.json, and undo_history.json!).
        with FaultDaemon(zondad_bin, os.path.join(sub, "recover"), extra_env=extra_env) as rd:
            rec = canonical_project_state(rd.client(), s_proj)
            def _norm(st, ext_root):
                import copy
                out = copy.deepcopy(st)
                out["project"]["created_at"] = "<ts>"
                out["project"]["updated_at"] = "<ts>"
                for m in out["project"].get("media", {}).values():
                    if isinstance(m.get("asset_path"), str) and m["asset_path"].startswith(ext_root):
                        m["asset_path"] = "<EXT>" + m["asset_path"][len(ext_root):]
                out["chat_ids"] = ["<chat>"]
                return out
            expect(_norm(rec, s_ext) == _norm(before_state, s_ext) or _norm(rec, s_ext) == _norm(tx_after_ref, t_ext),
                   f"{label} (step {step}): split-brain state after ENOSPC recovery!")

    # Also test mid-write ENOSPC during MP4 export by tracing a successful MP4 export first
    # and targeting an actual write syscall to the staged `.zonda-export-*.tmp.mp4` file.
    mp4_trace_sub = os.path.join(base, "mp4_trace")
    mt_proj = os.path.join(mp4_trace_sub, "project")
    mt_ext = os.path.join(mp4_trace_sub, "external")
    mt_arm = os.path.join(mp4_trace_sub, "arm")
    mt_log = os.path.join(mp4_trace_sub, "trace.log")
    with FaultDaemon(zondad_bin, os.path.join(mp4_trace_sub, "daemon"), preload_so=preload_so,
                     scope_dir=mt_proj, arm_file=mt_arm, log_path=mt_log, extra_env=extra_env) as mtd:
        mtc = mtd.client()
        _seed_fs_limit_project(mtc, mt_proj, mt_ext, mock_acp_bin)
        mtd.arm()
        job = mtc.ok("/v1/exports/start", {
            "project_dir": mt_proj, "deliverable_id": "deliv-mp4",
            "format": "mp4", "output_name": "mid_full.mp4",
        })["job"]
        fin = wait_export_done(mtc, mt_proj, job["job_id"])
        expect(fin["progress"]["state"] == "completed", f"mp4_trace export failed: {fin}")
        mtd.disarm()

    mp4_events = parse_trace_log(mt_log)
    mp4_write_step = next(
        (seq for seq, op, p in mp4_events if op in ("write", "pwrite") and ".tmp.mp4" in os.path.basename(p)),
        None,
    )
    expect(mp4_write_step is not None, f"enospc_preload: trace did not capture staged MP4 write: {mp4_events}")

    sub = os.path.join(base, "export_mp4_mid_enospc")
    s_proj = os.path.join(sub, "project")
    s_ext = os.path.join(sub, "external")
    s_arm = os.path.join(sub, "arm")
    s_log = os.path.join(sub, "fault.log")
    with FaultDaemon(zondad_bin, os.path.join(sub, "daemon"), preload_so=preload_so,
                     scope_dir=s_proj, arm_file=s_arm, log_path=s_log, enospc_at=mp4_write_step,
                     half_write=True, extra_env=extra_env) as d:
        c = d.client()
        _seed_fs_limit_project(c, s_proj, s_ext, mock_acp_bin)
        _ = canonical_project_state(c, s_proj)
        before_files = snapshot_tree_hashes(s_proj)
        before_ext = snapshot_tree_hashes(s_ext)
        d.arm()
        st, txt = c.post_text("/v1/exports/start", {
            "project_dir": s_proj, "deliverable_id": "deliv-mp4",
            "format": "mp4", "output_name": "mid_full.mp4",
        })
        if st == 200:
            import json
            fin = wait_export_done(c, s_proj, json.loads(txt)["job"]["job_id"])
            expect(fin["progress"]["state"] == "failed", f"export_mp4_mid_enospc: expected failed export, got {fin}")
        else:
            _assert_error_reply("export_mp4_mid_enospc", st, txt)
        expect(not os.path.exists(os.path.join(s_proj, "exports", "mid_full.mp4")),
               "export_mp4_mid_enospc: partial MP4 left on disk!")
        d.disarm()
        fired_events = parse_trace_log(s_log)
        expect(any(seq == mp4_write_step and op in ("write", "pwrite") and ".tmp.mp4" in os.path.basename(p)
                   for seq, op, p in fired_events),
               f"export_mp4_mid_enospc: ENOSPC did not reach staged MP4 write step {mp4_write_step}: {fired_events}")
        expect(snapshot_tree_hashes(s_proj) == before_files,
               "export_mp4_mid_enospc: existing files not intact after mid-write ENOSPC!")
        expect(snapshot_tree_hashes(s_ext) == before_ext, "export_mp4_mid_enospc: source media modified!")

    return {"mode": "enospc_preload", "actions_verified": 17, "files_intact": len(before_files)}


def can_mount_small_tmpfs():
    """Returns True when unprivileged `unshare -r -m mount -t tmpfs` is allowed on this host."""
    if not shutil.which("unshare"):
        return False
    probe = subprocess.run(
        ["unshare", "-r", "-m", "sh", "-c",
         'd=$(mktemp -d) && mount -t tmpfs -o size=64k tmpfs "$d" && umount "$d" && rmdir "$d"'],
        capture_output=True, text=True,
    )
    return probe.returncode == 0


def run_enospc_tmpfs_suite(zondad_bin, mock_acp_bin, scratch):
    """Runs all mutations on a genuine kernel-enforced size-limited full tmpfs via `unshare -r -m`."""
    if not can_mount_small_tmpfs():
        return {"mode": "enospc_tmpfs", "skipped": "unprivileged user namespaces unavailable"}

    base = os.path.join(scratch, "enospc_tmpfs")
    if os.path.exists(base):
        shutil.rmtree(base)
    os.makedirs(base)

    # Re-exec a tiny helper inside `unshare -r -m` so the tmpfs mount stays isolated to the child namespace.
    helper = os.path.join(os.path.dirname(__file__), "tmpfs_worker.py")
    res = subprocess.run(
        ["unshare", "-r", "-m", sys.executable, "-B", helper,
         os.path.abspath(zondad_bin), os.path.abspath(mock_acp_bin), os.path.abspath(base)],
        capture_output=True, text=True, timeout=120,
    )
    expect(res.returncode == 0, f"enospc_tmpfs failed:\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")
    return {"mode": "enospc_tmpfs", "actions_verified": 11, "kernel_tmpfs": True}
