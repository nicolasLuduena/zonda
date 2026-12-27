"""Hardware detection, canonical hardware_id generation, and CI / emulated-GPU guards."""

from __future__ import annotations

import hashlib
import os
import pathlib
import platform
import re
import subprocess
from typing import Any

EMULATED_GPU_MARKERS = (
    "llvmpipe",
    "lavapipe",
    "softpipe",
    "swiftshader",
    "swrast",
    "virtual",
    "virgl",
    "virtio",
    "vmware",
    "bochs",
    "qemu",
)

HARDWARE_ID_RE = re.compile(r"^[a-z0-9][a-z0-9._-]{0,127}\Z")

CI_BOOL_ENV_VARS = (
    "GITHUB_ACTIONS",
    "CI",
    "GITLAB_CI",
    "BUILDKITE",
    "CIRCLECI",
    "TRAVIS",
    "TF_BUILD",
)

CI_TRUTHY_VALUES = ("1", "true", "yes")


def validate_hardware_id(hw_id: Any) -> str:
    """Validate a hardware_id string strictly so it can never traverse paths."""
    if not isinstance(hw_id, str) or not HARDWARE_ID_RE.match(hw_id) or ".." in hw_id:
        raise ValueError(f"invalid hardware_id: {hw_id!r}")
    return hw_id


def _slug(text: str, max_len: int = 28) -> str:
    s = re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")
    if len(s) > max_len:
        s = s[:max_len].rstrip("-")
    return s or "unknown"


def parse_cpuinfo(text: str) -> str:
    for line in text.splitlines():
        if line.lower().startswith("model name"):
            parts = line.split(":", 1)
            if len(parts) == 2 and parts[1].strip():
                return re.sub(r"\s+", " ", parts[1].strip())
    return "unknown-cpu"


def parse_meminfo_gb(text: str) -> float:
    for line in text.splitlines():
        if line.startswith("MemTotal:"):
            parts = line.split()
            if len(parts) >= 2 and parts[1].isdigit():
                kb = int(parts[1])
                return round(kb / (1024.0 * 1024.0), 1)
    return 0.0


def parse_vulkaninfo_summary(text: str) -> list[dict[str, str]]:
    """Parse GPU entries from `vulkaninfo --summary` output."""
    gpus: list[dict[str, str]] = []
    cur: dict[str, str] | None = None
    in_devices = False
    for raw in text.splitlines():
        line = raw.strip()
        if line == "Devices:":
            in_devices = True
            continue
        if not in_devices:
            continue
        if re.match(r"^GPU\d+:$", line):
            if cur:
                gpus.append(cur)
            cur = {}
            continue
        if cur is not None and "=" in line:
            k, v = line.split("=", 1)
            cur[k.strip()] = v.strip()
    if cur:
        gpus.append(cur)
    out: list[dict[str, str]] = []
    for g in gpus:
        name = g.get("deviceName", "")
        if not name:
            continue
        out.append(
            {
                "name": name,
                "driver": g.get("driverName", "unknown"),
                "driver_info": g.get("driverInfo", ""),
                "device_type": g.get("deviceType", "UNKNOWN"),
                "vendor_id": g.get("vendorID", ""),
                "device_id": g.get("deviceID", ""),
            }
        )
    return out


def is_gpu_emulated(gpu: dict[str, str]) -> bool:
    dtype = gpu.get("device_type", "").upper()
    if "CPU" in dtype or "VIRTUAL" in dtype:
        return True
    hay = f"{gpu.get('name', '')} {gpu.get('driver', '')} {gpu.get('driver_info', '')}".lower()
    return any(marker in hay for marker in EMULATED_GPU_MARKERS)


def pick_primary_gpu(gpus: list[dict[str, str]]) -> dict[str, str]:
    if not gpus:
        return {
            "name": "unknown-gpu",
            "driver": "unknown",
            "driver_info": "",
            "device_type": "UNKNOWN",
            "vendor_id": "",
            "device_id": "",
        }
    for pref in ("DISCRETE_GPU", "INTEGRATED_GPU"):
        for g in gpus:
            if pref in g.get("device_type", "").upper() and not is_gpu_emulated(g):
                return g
    for g in gpus:
        if not is_gpu_emulated(g):
            return g
    return gpus[0]


def build_hardware_id(arch: str, cpu_model: str, primary_gpu: dict[str, str]) -> str:
    """Stable identifier for matching baselines on the same physical hardware.

    Deliberately excludes hostname, kernel patch level, and Mesa minor patch so
    routine OS updates on the same machine keep comparing against its baseline,
    while any change to CPU, GPU, or GPU driver creates a distinct hardware_id.
    """
    canonical = "|".join(
        [
            arch.strip().lower(),
            re.sub(r"\s+", " ", cpu_model.strip().lower()),
            re.sub(r"\s+", " ", primary_gpu.get("name", "").strip().lower()),
            primary_gpu.get("driver", "").strip().lower(),
            primary_gpu.get("vendor_id", "").strip().lower(),
            primary_gpu.get("device_id", "").strip().lower(),
        ]
    )
    digest = hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:8]
    cpu_slug = _slug(cpu_model, 24)
    gpu_slug = _slug(primary_gpu.get("name", "unknown-gpu"), 24)
    return f"{_slug(arch, 12)}-{cpu_slug}-{gpu_slug}-{digest}"


def _run_text(cmd: list[str], timeout: float = 5.0) -> str:
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
        return r.stdout if r.returncode == 0 else ""
    except (OSError, subprocess.SubprocessError):
        return ""


def detect_hardware() -> dict[str, Any]:
    arch = platform.machine() or "unknown"
    cpu_text = ""
    try:
        cpu_text = pathlib.Path("/proc/cpuinfo").read_text(errors="replace")
    except OSError:
        pass
    cpu_model = parse_cpuinfo(cpu_text)

    mem_text = ""
    try:
        mem_text = pathlib.Path("/proc/meminfo").read_text(errors="replace")
    except OSError:
        pass
    ram_gb = parse_meminfo_gb(mem_text)

    vk_out = _run_text(["vulkaninfo", "--summary"], timeout=8.0)
    gpus = parse_vulkaninfo_summary(vk_out)
    if not gpus:
        # Fallback to lspci VGA/3D/Display controllers when vulkaninfo is absent.
        lspci = _run_text(["lspci"], timeout=5.0)
        for line in lspci.splitlines():
            if re.search(r"(VGA|3D|Display)", line, re.IGNORECASE):
                desc = line.split(":", 2)[-1].strip()
                gpus.append(
                    {
                        "name": desc,
                        "driver": "unknown",
                        "driver_info": "",
                        "device_type": "UNKNOWN",
                        "vendor_id": "",
                        "device_id": "",
                    }
                )

    primary_gpu = pick_primary_gpu(gpus)
    emulated = is_gpu_emulated(primary_gpu) if gpus else True
    sway_ver = _run_text(["sway", "--version"]).strip()

    hw_id = build_hardware_id(arch, cpu_model, primary_gpu)
    return {
        "hardware_id": hw_id,
        "arch": arch,
        "os": platform.system(),
        "kernel": platform.release(),
        "cpu_model": cpu_model,
        "cpu_cores_logical": os.cpu_count() or 0,
        "ram_gb": ram_gb,
        "primary_gpu": primary_gpu,
        "gpus": gpus,
        "gpu_emulated": emulated,
        "compositor": sway_ver or "unknown",
    }


def _norm_str(val: Any) -> str:
    return re.sub(r"\s+", " ", val.strip().lower()) if isinstance(val, str) else ""


def same_hardware(hw_a: Any, hw_b: Any) -> bool:
    """True only when both hardware records have matching valid hardware_id, CPU, GPU, and emulation state."""
    if not isinstance(hw_a, dict) or not isinstance(hw_b, dict):
        return False
    id_a = hw_a.get("hardware_id")
    id_b = hw_b.get("hardware_id")
    if not isinstance(id_a, str) or not isinstance(id_b, str):
        return False
    try:
        validate_hardware_id(id_a)
        validate_hardware_id(id_b)
    except ValueError:
        return False
    if id_a != id_b:
        return False

    if _norm_str(hw_a.get("arch")) != _norm_str(hw_b.get("arch")):
        return False
    if _norm_str(hw_a.get("cpu_model")) != _norm_str(hw_b.get("cpu_model")):
        return False
    em_a = hw_a.get("gpu_emulated")
    em_b = hw_b.get("gpu_emulated")
    if not isinstance(em_a, bool) or not isinstance(em_b, bool) or em_a != em_b:
        return False

    gpu_a = hw_a.get("primary_gpu")
    gpu_b = hw_b.get("primary_gpu")
    if not isinstance(gpu_a, dict) or not isinstance(gpu_b, dict):
        return False
    for key in ("name", "driver", "vendor_id", "device_id"):
        if _norm_str(gpu_a.get(key)) != _norm_str(gpu_b.get(key)):
            return False
    return True


def detect_ci_environment(env: dict[str, str] | None = None) -> str | None:
    """Return CI provider reason if running in CI, else None."""
    e = os.environ if env is None else env
    for var in CI_BOOL_ENV_VARS:
        raw = e.get(var)
        if isinstance(raw, str) and raw.strip().lower() in CI_TRUTHY_VALUES:
            return f"{var}={raw.strip()}"
    jenkins = e.get("JENKINS_URL")
    if isinstance(jenkins, str) and jenkins.strip():
        return "JENKINS_URL is set"
    return None
