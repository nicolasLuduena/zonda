"""Child helper executed inside `unshare -r -m` to test a kernel read-only bind mount (UID 0 safe)."""

import os
import subprocess
import sys

from fault import FaultDaemon, canonical_project_state, expect, snapshot_tree_hashes
from fs_limits_suite import _exercise_all_mutations_expect_failure, _seed_fs_limit_project


def main():
    zondad_bin, mock_acp_bin, base = sys.argv[1], sys.argv[2], sys.argv[3]
    proj = os.path.join(base, "project")
    ext = os.path.join(base, "external")
    extra_env = {"ZONDA_MOCK_ACP_BIN": mock_acp_bin}

    with FaultDaemon(zondad_bin, os.path.join(base, "daemon"), extra_env=extra_env) as d:
        c = d.client()
        ctx = _seed_fs_limit_project(c, proj, ext, mock_acp_bin)
        os.makedirs(os.path.join(proj, "exports"), exist_ok=True)
        before_state = canonical_project_state(c, proj)
        before_files = snapshot_tree_hashes(proj)
        before_ext = snapshot_tree_hashes(ext)

        # Kernel-enforced read-only bind mount (effective even when running as UID 0).
        subprocess.check_call(["mount", "--bind", proj, proj])
        try:
            subprocess.check_call(["mount", "-o", "remount,ro,bind", proj])
            _exercise_all_mutations_expect_failure(c, proj, ext, ctx, "readonly_mount", mock_acp_bin)
        finally:
            subprocess.run(["umount", proj], check=False)

        after_files = snapshot_tree_hashes(proj)
        after_ext = snapshot_tree_hashes(ext)
        expect(before_files == after_files,
               f"readonly_mount: project files changed! diff={set(before_files.items()) ^ set(after_files.items())}")
        expect(before_ext == after_ext, "readonly_mount: external source media changed!")
        expect(canonical_project_state(c, proj) == before_state, "readonly_mount: logical state changed!")


if __name__ == "__main__":
    main()
