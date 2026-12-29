"""Child helper executed inside `unshare -r -m` to test genuine kernel-enforced full tmpfs."""

import os
import subprocess
import sys

from fault import FaultDaemon, canonical_project_state, expect, snapshot_tree_hashes
from fs_limits_suite import _exercise_all_mutations_expect_failure, _seed_fs_limit_project


def fill_filesystem(mount_dir):
    """Fills a small tmpfs completely down to 0 free bytes using unbuffered OS writes."""
    filler = os.path.join(mount_dir, ".disk_filler")
    fd = os.open(filler, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o600)
    try:
        for chunk_size in (65536, 4096, 512, 64, 1):
            block = b"\0" * chunk_size
            while True:
                try:
                    os.write(fd, block)
                except OSError:
                    break
    finally:
        os.close(fd)
    return filler


def main():
    zondad_bin, mock_acp_bin, base = sys.argv[1], sys.argv[2], sys.argv[3]
    mnt = os.path.join(base, "mnt")
    os.makedirs(mnt, exist_ok=True)
    subprocess.check_call(["mount", "-t", "tmpfs", "-o", "size=2M", "tmpfs", mnt])
    try:
        proj = os.path.join(mnt, "project")
        ext = os.path.join(base, "external")
        extra_env = {"ZONDA_MOCK_ACP_BIN": mock_acp_bin}
        with FaultDaemon(zondad_bin, os.path.join(base, "daemon"), extra_env=extra_env) as d:
            c = d.client()
            ctx = _seed_fs_limit_project(c, proj, ext, mock_acp_bin)
            before_state = canonical_project_state(c, proj)
            before_files = snapshot_tree_hashes(proj)
            before_ext = snapshot_tree_hashes(ext)

            filler = fill_filesystem(mnt)
            try:
                _exercise_all_mutations_expect_failure(c, proj, ext, ctx, "enospc_tmpfs", mock_acp_bin)
                # Also verify existing project files stayed byte-for-byte intact while disk is full.
                during_files = snapshot_tree_hashes(proj, ignore_temp=True)
                # Note: bsqlite rollback journal may remain until space is freed and a writer settles;
                # every authoritative file must remain byte-for-byte identical.
                for rel, digest in before_files.items():
                    expect(during_files.get(rel) == digest,
                           f"enospc_tmpfs: existing file `{rel}` changed while disk full!")
            finally:
                if os.path.exists(filler):
                    os.unlink(filler)

            after_ext = snapshot_tree_hashes(ext)
            expect(before_ext == after_ext, "enospc_tmpfs: external source media changed!")
            expect(canonical_project_state(c, proj) == before_state,
                   "enospc_tmpfs: project state changed after full-disk failures!")
            # Confirm normal edits resume cleanly once disk space is freed!
            c.ok("/v1/projects/tx", {
                "project_dir": proj,
                "transaction": {"label": "After free", "commands": [
                    {"type": "set_project_title", "title": "Recovered After Full Disk"}
                ]},
            })
            c.ok("/v1/projects/snapshots/create", {"project_dir": proj, "label": "After free"})
    finally:
        subprocess.run(["umount", mnt], check=False)


if __name__ == "__main__":
    main()
