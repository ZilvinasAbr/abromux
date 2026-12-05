#!/usr/bin/env python3
"""abromux performance suite: measure, record every run, compare with history.

    scripts/perf.py run              build, measure, record, compare (~1.5 min)
    scripts/perf.py run --headless   only the parts that need no window (~10 s)
    scripts/perf.py run --full       longer idle windows and more startup runs
    scripts/perf.py run --load       also a heavy session: 100 workspaces, 115 terminals,
                                     16 panes printing at once, 16 background terminals printing
    scripts/perf.py run --load-only  just that part
    scripts/perf.py run --persistence cmux-like   the old way (shells end with the app), to compare
    scripts/perf.py compare [ID]     compare a recorded run (default: latest)
    scripts/perf.py history [METRIC] recent runs, or one metric over time
    scripts/perf.py report [--md]    HTML (or Markdown) report with charts
    scripts/perf.py install-hook     run the headless suite before every push

Every run is appended to a JSON-lines history shared by all worktrees of this
repo (<git common dir>/abromux-perf/history.jsonl, or $ABROMUX_PERF_HISTORY) with
its commit, branch, dirty state and machine. A run is compared only with runs
from the same machine: per metric, against the median of the last N (default
10). It's a regression when it's worse by more than both the metric's
threshold and 3x the baseline's spread (MAD), so normal noise doesn't flag.
Runs made while the machine is busy (load > cores/2) are recorded but kept
out of baselines.

With a GitLab running (dev/gitlab/up.sh, or $ABROMUX_PERF_GITLAB set to a merge
request's /diffs URL), it also times the GitLab tab: opening a big diff until
it's drawn, and frames while scrolling it. Otherwise those are skipped.

The app part launches abromux in its own socket/session/config, keeps it in
front (macOS throttles covered windows) and quits it. Then it relaunches it
with a bare zsh to time UI actions over the socket. Leave the Mac alone
while it runs. Python 3 stdlib only.
"""

import argparse
import datetime as dt
import hashlib
import json
import os
import random
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# name: (unit, better, relative threshold, absolute noise floor, description)
METRICS = {
    "binary_size_mb":       ("MB",   "lower",  0.03, 0.2,  "release binary size"),
    "vt_ascii_mbps":        ("MB/s", "higher", 0.08, 0,    "headless VT parse, plain ASCII"),
    "vt_color_mbps":        ("MB/s", "higher", 0.08, 0,    "headless VT parse, truecolor SGR"),
    "vt_unicode_mbps":      ("MB/s", "higher", 0.08, 0,    "headless VT parse, CJK + emoji"),
    "kitty_parse_ms":       ("ms",   "lower",  0.10, 0.2,  "headless kitty 1920x1200 frame: parse"),
    "kitty_snapshot_ms":    ("ms",   "lower",  0.30, 0.05, "headless kitty frame: frame snapshot"),
    "kitty_convert_ms":     ("ms",   "lower",  0.10, 0.2,  "headless kitty frame: pixels to BGRA"),
    "startup_socket_ms":    ("ms",   "lower",  0.15, 20,   "launch -> control socket answers"),
    "startup_prompt_ms":    ("ms",   "lower",  0.15, 50,   "launch -> shell prompt on screen"),
    "idle_footprint_mb":    ("MB",   "lower",  0.10, 2,    "footprint, idle, 1 terminal"),
    "per_terminal_mb":      ("MB",   "lower",  0.25, 0.3,  "footprint per extra terminal"),
    "idle_cpu_pct":         ("%",    "lower",  0.50, 0.5,  "idle CPU, 1 terminal"),
    "idle_cpu_11_pct":      ("%",    "lower",  0.50, 0.5,  "idle CPU, 11 terminals"),
    "idle_wakeups_s":       ("/s",   "lower",  0.30, 1.0,  "idle wakeups/s, 1 terminal"),
    "idle_wakeups_11_s":    ("/s",   "lower",  0.30, 1.0,  "idle wakeups/s, 11 terminals"),
    "idle_child_ms_s":      ("ms/s", "lower",  0.50, 0.5,  "idle child subprocess CPU ms/s"),
    "app_ascii_mbps":       ("MB/s", "higher", 0.10, 0,    "in-app throughput, plain ASCII"),
    "app_color_mbps":       ("MB/s", "higher", 0.10, 0,    "in-app throughput, truecolor SGR"),
    "app_unicode_mbps":     ("MB/s", "higher", 0.10, 0,    "in-app throughput, CJK + emoji"),
    "throughput_cpu_s":     ("s",    "lower",  0.15, 0.2,  "app CPU time for the throughput run"),
    "footprint_after_mb":   ("MB",   "lower",  0.10, 3,    "footprint after throughput"),
    "throughput_frame_p99_ms": ("ms", "lower", 0.30, 2,    "p99 frame draw during throughput"),
    "throughput_late_pct":  ("%",    "lower",  0.50, 5,    "frames late by over half a vsync during throughput"),
    "new_tab_login_ms":     ("ms",   "lower",  0.20, 50,   "new tab -> prompt drawn, your login shell"),
    "rpc_ping_ms":          ("ms",   "lower",  0.50, 0.3,  "control socket round trip"),
    "new_tab_ms":           ("ms",   "lower",  0.20, 10,   "new tab -> prompt drawn, bare zsh"),
    "new_tab_draw_ms":      ("ms",   "lower",  0.30, 0.5,  "draw of the frame showing a new tab"),
    "new_split_ms":         ("ms",   "lower",  0.20, 10,   "split right -> prompt drawn, bare zsh"),
    "new_split_draw_ms":    ("ms",   "lower",  0.30, 0.5,  "draw of the frame showing a new split"),
    "new_workspace_ms":     ("ms",   "lower",  0.20, 10,   "new workspace -> prompt drawn, bare zsh"),
    "close_tab_ms":         ("ms",   "lower",  0.30, 4,    "close a tab -> drawn"),
    "switch_workspace_ms":  ("ms",   "lower",  0.30, 4,    "switch to another of 12 workspaces -> drawn"),
    "switch_workspace_draw_ms": ("ms", "lower", 0.30, 0.5, "draw of the frame after a workspace switch"),
    "focus_tab_ms":         ("ms",   "lower",  0.30, 4,    "focus the other tab in a pane -> drawn"),
    "focus_pane_ms":        ("ms",   "lower",  0.30, 4,    "focus the other pane of a split -> drawn"),
    "echo_ms":              ("ms",   "lower",  0.30, 4,    "keystroke -> shell's echo drawn"),
    "echo_draw_ms":         ("ms",   "lower",  0.30, 0.5,  "draw of the frame showing the echo"),
    "scroll_ms":            ("ms",   "lower",  0.30, 4,    "scroll wheel through scrollback -> drawn"),
    "scroll_draw_ms":       ("ms",   "lower",  0.30, 0.5,  "draw of the frame after a scroll"),
    "dense_echo_draw_ms":   ("ms",   "lower",  0.30, 0.5,  "draw of an echo on a full truecolor screen"),
    "dense_scroll_draw_ms": ("ms",   "lower",  0.30, 0.5,  "draw of a scroll through full truecolor scrollback"),
    # The same frames' main-thread CPU time: no waiting for a drawable or for
    # other processes, so it's the steady number for the app's own cost.
    "new_tab_cpu_ms":       ("ms",   "lower",  0.25, 0.2,  "main-thread CPU of the new-tab frame"),
    "switch_workspace_cpu_ms": ("ms", "lower", 0.25, 0.2,  "main-thread CPU of the workspace-switch frame"),
    "echo_cpu_ms":          ("ms",   "lower",  0.25, 0.2,  "main-thread CPU of the echo frame"),
    "scroll_cpu_ms":        ("ms",   "lower",  0.25, 0.2,  "main-thread CPU of the scroll frame"),
    "dense_echo_cpu_ms":    ("ms",   "lower",  0.25, 0.2,  "main-thread CPU of an echo frame, full truecolor screen"),
    "dense_scroll_cpu_ms":  ("ms",   "lower",  0.25, 0.2,  "main-thread CPU of a scroll frame, full truecolor scrollback"),
    "kitty_shm_fps":        ("fps",  "higher", 0.20, 0,    "in-app kitty 1920x1200 frames/s, shared memory"),
    "kitty_fps":            ("fps",  "higher", 0.10, 0,    "in-app kitty 1920x1200 frames/s, base64 via pty"),
    "kitty_frame_p99_ms":   ("ms",   "lower",  0.30, 5,    "p99 frame draw while streaming kitty frames"),
    "kitty_footprint_mb":   ("MB",   "lower",  0.25, 10,   "footprint growth after shared-memory kitty frames"),
    "browser_open_ms":      ("ms",   "lower",  0.25, 30,   "browser split -> local page loaded"),
    # Only with a GitLab to measure against (dev/gitlab/up.sh, or $ABROMUX_PERF_GITLAB).
    "gitlab_open_ms":       ("ms",   "lower",  0.30, 50,   "GitLab tab on a 3000-line diff -> changes drawn"),
    "gitlab_scroll_draw_ms": ("ms",  "lower",  0.30, 1,    "p90 frame draw scrolling that diff"),
    "gitlab_scroll_cpu_ms": ("ms",   "lower",  0.25, 0.3,  "p90 main-thread CPU of a frame scrolling that diff"),
    # What `abromux hold` adds on top of the app (not with --persistence cmux-like).
    "holder_idle_mb":       ("MB",   "lower",  0.10, 2,    "holder footprint, idle, 1 terminal"),
    "holder_per_terminal_mb": ("MB", "lower",  0.25, 0.3,  "holder footprint per extra terminal"),
    "holder_idle_cpu_11_pct": ("%",  "lower",  0.50, 0.5,  "holder idle CPU, 11 terminals"),
    "holder_throughput_cpu_s": ("s", "lower",  0.15, 0.2,  "holder CPU time for the throughput run"),
    # Only with --load: a session of LOAD_WORKSPACES workspaces (115 terminals).
    "load_restore_socket_ms": ("ms", "lower",  0.20, 50,   "load: launch with the big session -> app answers"),
    "load_restore_prompt_ms": ("ms", "lower",  0.20, 100,  "load: launch -> all 16 visible panes at a prompt"),
    "load_restore_all_ms":  ("ms",   "lower",  0.20, 200,  "load: launch -> all 115 terminals at a prompt"),
    "load_footprint_mb":    ("MB",   "lower",  0.10, 5,    "load: footprint, idle, 115 terminals"),
    "load_holder_mb":       ("MB",   "lower",  0.10, 5,    "load: holder footprint, 115 terminals"),
    "load_idle_cpu_pct":    ("%",    "lower",  0.50, 0.5,  "load: idle CPU, 115 terminals"),
    "load_holder_idle_cpu_pct": ("%", "lower", 0.50, 0.5,  "load: holder idle CPU, 115 terminals"),
    "load_rpc_list_ms":     ("ms",   "lower",  0.30, 0.5,  "load: workspace.list round trip, 100 workspaces"),
    "load_switch_workspace_ms": ("ms", "lower", 0.30, 4,   "load: switch among 100 workspaces -> drawn"),
    "load_switch_workspace_draw_ms": ("ms", "lower", 0.30, 0.5, "load: draw of the frame after that switch"),
    "load_new_tab_ms":      ("ms",   "lower",  0.20, 10,   "load: new tab -> prompt drawn, 100 workspaces"),
    "load_grid_mbps":       ("MB/s", "higher", 0.10, 0,    "load: 16 visible panes printing at once, total"),
    "load_grid_cpu_s":      ("s",    "lower",  0.15, 0.2,  "load: app CPU time for those 16 panes"),
    "load_grid_frame_p99_ms": ("ms", "lower",  0.30, 2,    "load: p99 frame draw, 16 panes printing"),
    "load_grid_late_pct":   ("%",    "lower",  0.50, 5,    "load: late frames, 16 panes printing"),
    "load_bg_echo_ms":      ("ms",   "lower",  0.30, 4,    "load: keystroke -> echo drawn, 16 background terminals printing"),
    "load_bg_echo_draw_ms": ("ms",   "lower",  0.30, 0.5,  "load: draw of that echo frame"),
    "load_bg_frame_p99_ms": ("ms",   "lower",  0.30, 2,    "load: p99 frame draw, 16 background terminals printing"),
    "load_bg_mbps":         ("MB/s", "higher", 0.10, 0,    "load: 16 background terminals printing at once, total"),
    "load_bg_cpu_s":        ("s",    "lower",  0.15, 0.2,  "load: app CPU time for those 16 terminals"),
    "load_footprint_after_mb": ("MB", "lower", 0.10, 5,    "load: footprint after the floods"),
    "load_relaunch_socket_ms": ("ms", "lower", 0.20, 50,   "load: relaunch, 115 held terminals -> app answers"),
    "load_relaunch_all_ms": ("ms",   "lower",  0.20, 100,  "load: relaunch -> all 115 terminals back at a prompt"),
}

# --load: workspaces in the restored session (the first a 4x4 grid), saved
# scrollback lines in each terminal, bytes each visible pane prints.
LOAD_WORKSPACES = 100
LOAD_SCROLLBACK = 2000
LOAD_FLOOD_BYTES = 4_000_000
# Times each background terminal prints those bytes.
LOAD_BG_PASSES = 4

MODES = {
    # startup runs, settle seconds, idle CPU window seconds, throughput
    # passes, repetitions of each UI action
    "quick": dict(startup_runs=3, settle=5, idle=10, passes=3, reps=10),
    "full": dict(startup_runs=5, settle=15, idle=30, passes=3, reps=25),
}

# The dev GitLab's big merge request (dev/gitlab/seed.py's !2) and the token the
# app uses there, for the GitLab timings.
GITLAB_DEV_MR = "http://localhost:8929/alice/review-fixtures/-/merge_requests/2/diffs"
GITLAB_DEV_TOKEN = "glpat-abromux-dev-bob-token"

# Bare zsh for the action timings: no user rc files, a fixed prompt to wait for.
BARE_PROMPT = "abromux-perf> "


def sh(*cmd, check=True, **kw):
    """A command's output. With check=False, a program that isn't there (a
    macOS tool on Linux) gives "" too."""
    try:
        return subprocess.run(cmd, check=check, capture_output=True, text=True, **kw).stdout.strip()
    except FileNotFoundError:
        if check:
            raise
        return ""


def log(*a):
    print(*a, file=sys.stderr, flush=True)


# ---- history -----------------------------------------------------------------

def history_path():
    if p := os.environ.get("ABROMUX_PERF_HISTORY"):
        return Path(p)
    common = Path(sh("git", "-C", str(ROOT), "rev-parse", "--git-common-dir"))
    if not common.is_absolute():
        common = ROOT / common
    return common.resolve() / "abromux-perf" / "history.jsonl"


def load_history():
    p = history_path()
    if not p.exists():
        return []
    return [json.loads(l) for l in p.read_text().splitlines() if l.strip()]


def append_history(rec):
    p = history_path()
    p.parent.mkdir(parents=True, exist_ok=True)
    with p.open("a") as f:
        f.write(json.dumps(rec, separators=(",", ":")) + "\n")


def git_info():
    g = lambda *a: sh("git", "-C", str(ROOT), *a, check=False)
    return {
        "sha": g("rev-parse", "HEAD"),
        "branch": g("rev-parse", "--abbrev-ref", "HEAD"),
        "subject": g("log", "-1", "--format=%s"),
        # The suite's own history/output never lives in the tree, so any
        # change here is a code change.
        "dirty": bool(g("status", "--porcelain", "--untracked-files=no")),
    }


def machine_info():
    if sys.platform == "linux":
        return linux_machine_info()
    ctl = lambda k: sh("sysctl", "-n", k, check=False)
    m = {
        "model": ctl("hw.model"),
        "chip": ctl("machdep.cpu.brand_string"),
        "cores": int(ctl("hw.ncpu") or 0),
        "mem_gb": round(int(ctl("hw.memsize") or 0) / 2**30),
        "os": sh("sw_vers", "-productVersion", check=False),
        "power": "ac" if "AC Power" in sh("pmset", "-g", "batt", check=False) else "battery",
    }
    m["id"] = hashlib.sha1(f"{m['model']}|{m['chip']}|{m['mem_gb']}".encode()).hexdigest()[:10]
    return m


def linux_machine_info():
    def field(path, key):
        try:
            for line in Path(path).read_text().splitlines():
                k, _, v = line.partition(":" if ":" in line else "=")
                if k.strip() == key:
                    return v.strip().strip('"')
        except OSError:
            pass
        return ""
    mem_kb = int((field("/proc/meminfo", "MemTotal").split() or ["0"])[0])
    m = {
        "model": sh("cat", "/sys/class/dmi/id/product_name", check=False),
        "chip": field("/proc/cpuinfo", "model name"),
        "cores": os.cpu_count() or 0,
        "mem_gb": round(mem_kb / 2**20),
        "os": field("/etc/os-release", "PRETTY_NAME"),
        "power": "ac",
    }
    m["id"] = hashlib.sha1(f"{m['model']}|{m['chip']}|{m['mem_gb']}".encode()).hexdigest()[:10]
    return m


# ---- measurement helpers -------------------------------------------------------

def gen_data(d: Path):
    """Same files as scripts/bench.sh, so numbers line up with its results."""
    if (d / "unicode.txt").exists():
        return
    d.mkdir(parents=True, exist_ok=True)
    random.seed(1)
    words = "the quick brown fox jumps over lazy dog terminal emulator throughput benchmark".split()
    with open(d / "ascii.txt", "w") as f:
        for i in range(400_000):
            f.write(f"{i:07d} " + " ".join(random.choice(words) for _ in range(10)) + "\n")
    with open(d / "color.txt", "w") as f:
        for i in range(150_000):
            f.write("".join(f"\x1b[38;2;{random.randrange(256)};{random.randrange(256)};{random.randrange(256)}m{random.choice(words)} " for _ in range(8)) + "\x1b[0m\n")
    cjk = "終端模擬器の性能を測定する😀🚀✅日本語中文한국어"
    with open(d / "unicode.txt", "w") as f:
        for i in range(150_000):
            f.write("".join(random.choice(cjk) for _ in range(40)) + "\n")


def footprint_mb(pid):
    if sys.platform == "linux":
        # PSS, shared pages split among their users: the nearest to macOS's
        # footprint.
        try:
            for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
                if line.startswith("Pss:"):
                    return int(line.split()[1]) / 1024
        except OSError:
            pass
        return None
    out = sh("footprint", "-p", str(pid), check=False)
    m = re.search(r"Footprint: ([\d.]+) ([KMG]B)", out)
    if not m:
        return None
    return float(m[1]) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[m[2]]


def _mac_rusage(pid):
    """Exact CPU time (s), child CPU time (s), and interrupt wakeups via proc_pid_rusage."""
    if sys.platform != "darwin":
        return None
    import ctypes
    if not hasattr(_mac_rusage, "_libc"):
        libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")

        class RUsageInfoV4(ctypes.Structure):
            _fields_ = [
                ("ri_uuid", ctypes.c_uint8 * 16),
                ("ri_user_time", ctypes.c_uint64),
                ("ri_system_time", ctypes.c_uint64),
                ("ri_pkg_idle_wkups", ctypes.c_uint64),
                ("ri_interrupt_wkups", ctypes.c_uint64),
                ("ri_pageins", ctypes.c_uint64),
                ("ri_wired_size", ctypes.c_uint64),
                ("ri_resident_size", ctypes.c_uint64),
                ("ri_phys_footprint", ctypes.c_uint64),
                ("ri_proc_start_abstime", ctypes.c_uint64),
                ("ri_proc_exit_abstime", ctypes.c_uint64),
                ("ri_child_user_time", ctypes.c_uint64),
                ("ri_child_system_time", ctypes.c_uint64),
                ("ri_child_pkg_idle_wkups", ctypes.c_uint64),
                ("ri_child_interrupt_wkups", ctypes.c_uint64),
                ("ri_child_pageins", ctypes.c_uint64),
                ("ri_child_elapsed_abstime", ctypes.c_uint64),
                ("ri_diskio_bytesread", ctypes.c_uint64),
                ("ri_diskio_byteswritten", ctypes.c_uint64),
                ("ri_cpu_time_qos_default", ctypes.c_uint64),
                ("ri_cpu_time_qos_maintenance", ctypes.c_uint64),
                ("ri_cpu_time_qos_background", ctypes.c_uint64),
                ("ri_cpu_time_qos_utility", ctypes.c_uint64),
                ("ri_cpu_time_qos_legacy", ctypes.c_uint64),
                ("ri_cpu_time_qos_user_initiated", ctypes.c_uint64),
                ("ri_cpu_time_qos_user_interactive", ctypes.c_uint64),
                ("ri_billed_system_time", ctypes.c_uint64),
                ("ri_serviced_system_time", ctypes.c_uint64),
                ("ri_logical_writes", ctypes.c_uint64),
                ("ri_lifetime_max_phys_footprint", ctypes.c_uint64),
                ("ri_instructions", ctypes.c_uint64),
                ("ri_cycles", ctypes.c_uint64),
                ("ri_billed_energy", ctypes.c_uint64),
                ("ri_serviced_energy", ctypes.c_uint64),
                ("ri_interval_max_phys_footprint", ctypes.c_uint64),
                ("ri_runnable_time", ctypes.c_uint64),
            ]

        class MachTimebase(ctypes.Structure):
            _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]

        tb = MachTimebase()
        libc.mach_timebase_info(ctypes.byref(tb))
        _mac_rusage._libc = libc
        _mac_rusage._cls = RUsageInfoV4
        _mac_rusage._tick_s = (tb.numer / tb.denom) / 1e9
    ri = _mac_rusage._cls()
    if _mac_rusage._libc.proc_pid_rusage(int(pid), 4, ctypes.byref(ri)) != 0:
        return None
    s = _mac_rusage._tick_s
    return {
        "cpu_s": (ri.ri_user_time + ri.ri_system_time) * s,
        "child_cpu_s": (ri.ri_child_user_time + ri.ri_child_system_time) * s,
        "wakeups": int(ri.ri_interrupt_wkups),
    }


def proc_stats(pid):
    """Best-effort {cpu_s, child_cpu_s, wakeups} for `pid`."""
    if ru := _mac_rusage(pid):
        return ru
    if sys.platform == "linux":
        try:
            clk = os.sysconf("SC_CLK_TCK")
            stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
            cpu_s = (int(stat[11]) + int(stat[12])) / clk
            child_s = (int(stat[13]) + int(stat[14])) / clk
            wkups = None
            for line in Path(f"/proc/{pid}/status").read_text().splitlines():
                if line.startswith("voluntary_ctxt_switches:"):
                    wkups = int(line.split()[1])
                    break
            return {"cpu_s": cpu_s, "child_cpu_s": child_s, "wakeups": wkups}
        except (OSError, IndexError, ValueError):
            pass
    return {"cpu_s": cpu_secs(pid), "child_cpu_s": None, "wakeups": None}


def cpu_secs(pid):
    if ru := _mac_rusage(pid):
        return ru["cpu_s"]
    t = sh("ps", "-o", "time=", "-p", str(pid), check=False)
    secs = 0.0
    for part in t.split(":"):
        secs = secs * 60 + float(part)
    return secs


def median(xs):
    return statistics.median(xs) if xs else None


def percentile(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(len(xs) * p / 100))]


class Rpc:
    """One persistent connection to the control socket. Polling through the
    CLI would add a process spawn (several ms) to every sample."""

    def __init__(self, path, timeout=10):
        import socket
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(timeout)
        self.sock.connect(str(path))
        self.buf = b""
        self.n = 0
        self.cpus = []

    def call(self, method, **params):
        self.n += 1
        self.sock.sendall(json.dumps({"id": self.n, "method": method, "params": params}).encode() + b"\n")
        while b"\n" not in self.buf:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise RuntimeError("control socket closed")
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        r = json.loads(line)
        if not r.get("ok"):
            raise RuntimeError(f"{method}: {r.get('error')}")
        return r["result"]

    def timed(self, method, **params):
        """-> (result, milliseconds)"""
        t0 = time.perf_counter()
        r = self.call(method, **params)
        return r, (time.perf_counter() - t0) * 1000

    def frame(self):
        """Wait until the next frame has been presented; -> its draw in ms
        (wall time, so it includes waiting for a drawable). The main
        thread's CPU time on it goes in `self.cpus`, when the app reports it."""
        r = self.call("debug.frame")
        if "cpu_ms" in r:
            self.cpus.append(r["cpu_ms"])
        return r["draw_ms"]

    def vsync(self):
        """The display's frame interval in ms, from half a second of idle frames."""
        self.call("debug.frames", record=True)
        time.sleep(0.5)
        return median(self.call("debug.frames", record=False)["interval_ms"]) or 1000 / 60

    def wait_text(self, surface, pattern, timeout=5):
        """Poll a terminal until its screen matches; -> perf_counter() then."""
        end = time.perf_counter() + timeout
        last = ""
        while time.perf_counter() < end:
            try:
                last = self.call("surface.read_text", surface=surface)
                if re.search(pattern, last, re.M):
                    return time.perf_counter()
            except RuntimeError:
                pass  # the surface may not be registered yet
            time.sleep(0.001)
        tail = "\n".join(last.splitlines()[-6:])
        raise RuntimeError(f"{surface}: {pattern!r} not seen in {timeout} s (tail: {tail!r})")

    def close(self):
        self.sock.close()


# Run in a pane: sends argv[1] full-pane kitty frames, alternating two, the
# way terminal-browser replaces its image, then a DA1, and writes the seconds
# until the reply to RESULT. argv[2] is the medium: "direct" (base64 through
# the pty) or "shm" (POSIX shared memory, as terminal-browser sends them).
KITTY_STREAM = r'''import base64, os, sys, termios, time, tty
from multiprocessing import resource_tracker, shared_memory
w, h = 1920, 1200
def shm(rgba):
    m = shared_memory.SharedMemory(create=True, size=w * h * 4)
    m.buf[: w * h * 4] = rgba * (w * h)
    # The terminal unlinks it once read.
    resource_tracker.unregister(m._name, "shared_memory")
    m.close()
    return f"\x1b[H\x1b_Ga=T,t=s,f=32,s={w},v={h},i=1,C=1,q=2;".encode() + base64.b64encode(m._name.encode()) + b"\x1b\\"
def frame(rgba):
    b64 = base64.b64encode(rgba * (w * h))
    out = [b"\x1b[H"]
    for i in range(0, len(b64), 4096):
        more = int(i + 4096 < len(b64))
        head = f"a=T,f=32,s={w},v={h},i=1,C=1,q=2,m={more}" if i == 0 else f"m={more}"
        out += [b"\x1b_G", head.encode(), b";", b64[i:i + 4096], b"\x1b\\"]
    return b"".join(out)
colors = [bytes((40, 90, 230, 255)), bytes((220, 50, 50, 255))]
pics = [frame(c) for c in colors] if sys.argv[2] == "direct" else []
fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
tty.setraw(fd)
try:
    t = time.perf_counter()
    for i in range(int(sys.argv[1])):
        os.write(1, shm(colors[i % 2]) if sys.argv[2] == "shm" else pics[i % 2])
    os.write(1, b"\x1b[c")
    reply = b""
    while not reply.endswith(b"c"):
        reply += os.read(fd, 64)
    secs = time.perf_counter() - t
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old)
open("RESULT", "w").write(f"{secs}\n")
'''


# ---- the suite -------------------------------------------------------------------

class Suite:
    def __init__(self, binary: Path, mode: str, data: Path, persistence=None, load=None):
        self.bin = binary
        self.cfg = MODES[mode]
        self.data = data
        self.metrics = {}
        self.samples = {}
        # --persistence: set it in the app's config. Without it the app uses
        # its default, "abromux", so the holder is there either way unless
        # it's "cmux-like".
        self.persistence = persistence
        self.holding = persistence != "cmux-like"
        # None: no load part; "also": after the rest; "only": just it.
        self.load_mode = load
        self.loads = []
        self.profile = None

    def sampler(self, phase, secs=3):
        """With --profile PHASE: macOS `sample` of the app for `secs` during
        that phase of the load part, written to target/perf-profile-PHASE.txt."""
        if self.profile != phase or not shutil.which("sample"):
            return
        out = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / f"perf-profile-{phase}.txt"
        log(f"  sampling {phase} for {secs} s -> {out}")
        subprocess.Popen(["sample", str(self.proc.pid), str(secs), "1", "-mayDie", "-file", str(out)],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def put(self, name, value, samples=None):
        if value is None:
            return
        self.metrics[name] = round(value, 3)
        if samples and len(samples) > 1:
            self.samples[name] = [round(s, 4) for s in samples]
        unit = METRICS[name][0]
        log(f"  {name:<24} {value:10.2f} {unit}")

    def binary_size(self):
        self.put("binary_size_mb", self.bin.stat().st_size / 1e6)

    def headless(self):
        log("headless VT parse")
        files = [str(self.data / f"{f}.txt") for f in ("ascii", "color", "unicode")]
        env = {**os.environ, "ABROMUX_BENCH_PASSES": "5"}
        out = sh(str(self.bin), "bench-vt", *files, env=env)
        runs = {}
        for line in out.splitlines():
            path, size, secs = line.rsplit(" ", 2)
            runs.setdefault(Path(path).stem, []).append(int(size) / 1e6 / float(secs))
        # Best pass: other load only ever slows a CPU-bound loop down.
        for f, mbps in runs.items():
            self.put(f"vt_{f}_mbps", max(mbps), mbps)

        log("headless kitty graphics")
        out = sh(str(self.bin), "bench-kitty", env=env)
        stages = list(zip(*(map(float, line.split()) for line in out.splitlines())))
        for name, ms in zip(("parse", "snapshot", "convert"), stages):
            self.put(f"kitty_{name}_ms", min(ms), ms)

    # -- app --

    def app(self):
        tmp = Path(tempfile.mkdtemp(prefix="abromux-perf-"))
        xdg = tmp / "xdg"
        (xdg / "ghostty").mkdir(parents=True)
        # Ghostty's default font size, so the grid matches bench.sh runs.
        (xdg / "ghostty" / "config").write_text("font-size = 13\n")
        self.session = tmp / "session.json"
        # Not the ABROMUX_* of the abromux this runs in (its socket, surface,
        # server): the app under test would take them for its own.
        clean = {k: v for k, v in os.environ.items() if not k.startswith("ABROMUX_")}
        self.env = {**clean, "ABROMUX_SOCKET_PATH": str(tmp / "abromux.sock"),
                    "ABROMUX_SESSION_PATH": str(self.session), "XDG_CONFIG_HOME": str(xdg)}
        if self.persistence:
            (xdg / "abromux").mkdir()
            (xdg / "abromux" / "config.json").write_text(json.dumps({"persistence": self.persistence}))
        # A holder of this run's own, never the user's.
        self.env["ABROMUX_HOLD_SOCKET"] = str(tmp / "hold.sock")
        self.proc = None
        try:
            if self.load_mode != "only":
                self._app(tmp)
                self.actions(tmp)
            if self.load_mode:
                # Its own 115 shells and floods push the load average up.
                self.loads.append(load_avg())
                self.load(tmp)
        finally:
            self.quit()
            self.holder_reset(start=False)
            shutil.rmtree(tmp, ignore_errors=True)

    # -- abromux hold --

    def holder_pids(self):
        """This run's `abromux hold` (none with --persistence cmux-like)."""
        if not self.holding:
            return []
        # The one started here (`hold`), or the one the app starts itself
        # on this run's socket (`server --socket ...`).
        sock = re.escape(self.env["ABROMUX_HOLD_SOCKET"])
        out = sh("pgrep", "-f", f"{re.escape(str(self.bin))} (hold$|server --socket {sock})", check=False)
        return [int(p) for p in out.split()]

    def holder_reset(self, start=True):
        """No terminals left from an earlier launch (quitting leaves them
        running); with `start`, a warm holder, as on a relaunch in daily use
        (it outlives the app while it holds terminals)."""
        if not self.holding:
            return
        for p in self.holder_pids():
            os.kill(p, signal.SIGTERM)  # its shells hang up with it
        time.sleep(0.2)
        if start:
            sock = Path(self.env["ABROMUX_HOLD_SOCKET"])
            subprocess.Popen([str(self.bin), "hold"], env=self.env, start_new_session=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            end = time.monotonic() + 5
            while not sock.exists() and time.monotonic() < end:
                time.sleep(0.01)

    def holder_footprint(self):
        pids = self.holder_pids()
        mbs = [footprint_mb(p) for p in pids]
        return sum(m for m in mbs if m is not None) if pids else None

    def holder_cpu(self):
        return sum(cpu_secs(p) for p in self.holder_pids())

    def cli(self, *args, check=False):
        r = subprocess.run([str(self.bin), *args], env=self.env, capture_output=True, text=True, timeout=10)
        if check and r.returncode:
            raise RuntimeError(f"abromux {' '.join(args)}: {r.stderr.strip()}")
        return r

    def launch(self):
        self.session.write_text(json.dumps({"version": 1, "window": {"x": 364, "y": 200, "width": 1000, "height": 700}, "active": 0,
                                            "workspaces": [{"root": {"kind": "pane", "tabs": [{"kind": "terminal", "cwd": str(Path.home())}]}}]}))
        self.proc = subprocess.Popen([str(self.bin)], env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def quit(self):
        if not self.proc or self.proc.poll() is not None:
            return
        self.proc.send_signal(signal.SIGTERM)
        try:
            self.proc.wait(5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()

    def wait_prompt(self, timeout=6):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if re.search(r"[%$#] *$", self.cli("read-screen").stdout, re.M):
                return True
            time.sleep(0.02)
        return False

    def front(self):
        self.cli("focus-window", "--window", "window:1")

    def idle_cpu(self, secs, holder_metric=None, wakeups_metric=None):
        s0, h0 = proc_stats(self.proc.pid), self.holder_cpu()
        time.sleep(secs)
        s1 = proc_stats(self.proc.pid)
        if holder_metric and self.holder_pids():
            self.put(holder_metric, (self.holder_cpu() - h0) / secs * 100)
        if wakeups_metric and s0["wakeups"] is not None and s1["wakeups"] is not None:
            self.put(wakeups_metric, max(0, s1["wakeups"] - s0["wakeups"]) / secs)
        child_s = None
        if s0["child_cpu_s"] is not None and s1["child_cpu_s"] is not None:
            child_s = max(0.0, s1["child_cpu_s"] - s0["child_cpu_s"])
        return max(0.0, s1["cpu_s"] - s0["cpu_s"]) / secs * 100, child_s

    def _app(self, tmp):
        c = self.cfg
        log("startup")
        sock, prompt = [], []
        for r in range(c["startup_runs"]):
            self.holder_reset()  # outside the timing: it stops and starts processes
            t0 = time.monotonic()
            self.launch()
            while self.cli("ping").returncode:
                if self.proc.poll() is not None:
                    raise RuntimeError("abromux exited during startup")
                time.sleep(0.01)
            sock.append((time.monotonic() - t0) * 1000)
            if self.wait_prompt():
                prompt.append((time.monotonic() - t0) * 1000)
            else:
                log("  (prompt not seen)")
            if r < c["startup_runs"] - 1:
                self.quit()
                time.sleep(1)
        self.put("startup_socket_ms", median(sock), sock)
        self.put("startup_prompt_ms", median(prompt), prompt)

        log("idle")
        pid = self.proc.pid
        self.front()
        time.sleep(c["settle"])
        self.put("idle_footprint_mb", footprint_mb(pid))
        self.put("holder_idle_mb", self.holder_footprint())
        cpu1, child1 = self.idle_cpu(c["idle"], wakeups_metric="idle_wakeups_s")
        self.put("idle_cpu_pct", cpu1)

        self.front()
        m0, h0 = footprint_mb(pid), self.holder_footprint()
        for _ in range(10):
            self.cli("new-workspace", check=True)
        time.sleep(c["settle"])
        m1, h1 = footprint_mb(pid), self.holder_footprint()
        if m0 is not None and m1 is not None:
            self.put("per_terminal_mb", (m1 - m0) / 10)
        if h0 is not None and h1 is not None:
            self.put("holder_per_terminal_mb", (h1 - h0) / 10)
        cpu11, child11 = self.idle_cpu(
            c["idle"],
            "holder_idle_cpu_11_pct",
            wakeups_metric="idle_wakeups_11_s",
        )
        self.put("idle_cpu_11_pct", cpu11)
        if child1 is not None and child11 is not None:
            self.put("idle_child_ms_s", (child1 + child11) * 1000 / (2 * c["idle"]))

        log("in-app throughput")
        # The shell times each cat up to the terminal's reply to a DA1 query
        # sent after it: the reply comes only once everything before is parsed.
        self.cli("new-workspace", check=True)
        self.front()
        time.sleep(2)
        self.wait_prompt()
        size_file, res = tmp / "size.txt", tmp / "throughput.txt"
        self.cli("send", f"stty size > {size_file}\\n")
        time.sleep(1)
        grid = size_file.read_text().strip() if size_file.exists() else "?"
        if grid in ("24 80", "?"):
            log(f"  WARNING: grid is {grid!r}; the window was probably not drawn, in-app numbers are suspect")
        script = tmp / "throughput.zsh"
        script.write_text(f"""zmodload zsh/datetime
old=$(stty -g)
stty -echo -icanon min 1
for i in {{1..{c['passes']}}}; do
  for f in ascii color unicode; do
    s=$EPOCHREALTIME
    cat {self.data}/$f.txt
    printf '\\e[c'
    read -r -d c reply
    print "$f $((EPOCHREALTIME - s))" >> {res}
  done
done
stty $old
print done >> {res}
clear
""")
        rpc = Rpc(self.env["ABROMUX_SOCKET_PATH"])
        vsync = rpc.vsync()
        rpc.call("debug.frames", record=True)
        c0, h0 = cpu_secs(pid), self.holder_cpu()
        self.cli("send", f"zsh {script}\\n")
        end = time.monotonic() + 600
        while time.monotonic() < end:
            if res.exists() and "done" in res.read_text():
                break
            time.sleep(0.25)
        else:
            raise RuntimeError("in-app throughput timed out")
        self.put("throughput_cpu_s", cpu_secs(pid) - c0)
        if self.holder_pids():
            self.put("holder_throughput_cpu_s", self.holder_cpu() - h0)
        frames = rpc.call("debug.frames", record=False)
        if frames["draw_ms"]:
            self.put("throughput_frame_p99_ms", percentile(frames["draw_ms"], 99))
            self.put("throughput_late_pct", 100 * sum(i > 1.5 * vsync for i in frames["interval_ms"]) / len(frames["interval_ms"]))
        times = {}
        for line in res.read_text().splitlines():
            if line != "done":
                f, t = line.split()
                times.setdefault(f, []).append(float(t))
        for f, ts in times.items():
            mb = (self.data / f"{f}.txt").stat().st_size / 1e6
            mbps = [mb / t for t in ts]
            self.put(f"app_{f}_mbps", median(mbps), mbps)
        self.put("footprint_after_mb", footprint_mb(pid))
        self.grid = grid

        # What a new tab feels like with your own shell config; the bare-zsh
        # timings below are the ones that isolate abromux.
        try:
            self.front()
            login = []
            for _ in range(min(c["reps"], 5)):
                t0 = time.perf_counter()
                ref = rpc.call("surface.create")["ref"]
                rpc.wait_text(ref, r"[%$#] *$", timeout=10)
                rpc.frame()
                login.append((time.perf_counter() - t0) * 1000)
                rpc.call("surface.close", surface=ref)
            self.put("new_tab_login_ms", median(login), login)
        finally:
            rpc.close()

    def actions(self, tmp):
        """UI actions over the socket, in a fresh app whose shells are a bare
        zsh, so shell startup is small and the same on every machine.

        Each is timed until the frame showing its result has been presented
        (`debug.frame`), so it includes waiting for the next vsync; each
        sample starts at a random point in the frame, as a person would. The
        `_draw_ms` metrics are that frame's own draw: abromux's part, and the
        steadier number to watch."""
        c = self.cfg
        log("UI actions")
        self.quit()
        prompt = self.bare_env(tmp)
        # The GitLab timings sign in to the dev GitLab as its reviewer; a
        # GitLab of your own uses your Keychain's token.
        if "ABROMUX_PERF_GITLAB" not in os.environ:
            self.env |= {"ABROMUX_GITLAB_TOKEN": GITLAB_DEV_TOKEN, "ABROMUX_GITLAB_NO_KEYCHAIN": "1"}
        self.holder_reset()
        self.launch()
        while self.cli("ping").returncode:
            if self.proc.poll() is not None:
                raise RuntimeError("abromux exited during startup")
            time.sleep(0.01)
        self.front()
        rpc = Rpc(self.env["ABROMUX_SOCKET_PATH"])
        try:
            self._actions(rpc, c["reps"], prompt)
        finally:
            rpc.close()

    def _actions(self, rpc, reps, prompt):
        focused = rpc.call("system.identify")["focused"]
        base, base_pane = focused["surface"], focused["pane"]
        rpc.wait_text(base, prompt)
        time.sleep(1)
        vsync = rpc.vsync()

        def sample(action, n, name, draw_name=None, undo=None):
            """Time `action(i)` until its frame is presented, `n` times; ->
            what each action returned. `action` runs the action and waits
            for its result (a prompt, say) to be in the app's state; `undo`
            gets that result after each sample, untimed."""
            totals, draws, out = [], [], []
            rpc.cpus.clear()
            for i in range(n):
                time.sleep(random.uniform(0, vsync / 1000))
                t0 = time.perf_counter()
                out.append(action(i))
                draws.append(rpc.frame())
                totals.append((time.perf_counter() - t0) * 1000)
                if undo:
                    undo(out[-1])
            self.put(name, median(totals), totals)
            if draw_name:
                self.put(draw_name, median(draws), draws)
                cpu_name = draw_name.replace("_draw_ms", "_cpu_ms")
                if cpu_name in METRICS and rpc.cpus:
                    self.put(cpu_name, median(rpc.cpus), list(rpc.cpus))
            return out

        pings = [rpc.timed("system.ping")[1] for _ in range(50)]
        self.put("rpc_ping_ms", median(pings), pings)

        def new_tab(_):
            ref = rpc.call("surface.create", surface=base)["ref"]
            rpc.wait_text(ref, prompt)
            return ref

        tabs = sample(new_tab, reps, "new_tab_ms", "new_tab_draw_ms")
        sample(lambda i: rpc.call("surface.close", surface=tabs[i]), reps, "close_tab_ms")

        def new_split(_):
            ref = rpc.call("surface.split", surface=base, direction="right")["surface"]["ref"]
            rpc.wait_text(ref, prompt)
            return ref

        sample(new_split, reps, "new_split_ms", "new_split_draw_ms", undo=lambda ref: rpc.call("surface.close", surface=ref))

        # 11 more workspaces, which the switch timing below cycles through.
        def new_workspace(_):
            ws = rpc.call("workspace.create")["ref"]
            rpc.wait_text(rpc.call("workspace.tree", workspace=ws)[0]["panes"][0]["surfaces"][0]["ref"], prompt)

        sample(new_workspace, 11, "new_workspace_ms")
        sample(lambda i: rpc.call("workspace.select", workspace=str(i % 12)), reps * 3, "switch_workspace_ms", "switch_workspace_draw_ms")
        rpc.call("workspace.select", workspace="0")

        other = new_tab(0)
        sample(lambda i: rpc.call("surface.focus", surface=(base, other)[i % 2]), reps * 2, "focus_tab_ms")
        rpc.call("surface.close", surface=other)

        r = rpc.call("surface.split", surface=base, direction="right")
        rpc.wait_text(r["surface"]["ref"], prompt)
        sample(lambda i: rpc.call("pane.focus", pane=(base_pane, r["pane"])[i % 2]), reps * 2, "focus_pane_ms")
        rpc.call("surface.close", surface=r["surface"]["ref"])

        # Keystrokes go through gpui's key dispatch and the terminal's input
        # handler, like typing (minus the macOS input method).
        rpc.call("surface.focus", surface=base)
        typed = "abcdefghijklmnopqrstuvwxyz" * 2

        def key(i):
            rpc.call("debug.input", steps=f"type:{typed[i]}")
            rpc.wait_text(base, re.escape(BARE_PROMPT + typed[: i + 1]) + "$")

        sample(key, min(reps * 2, len(typed)), "echo_ms", "echo_draw_ms")
        rpc.call("debug.input", steps="key:ctrl-u")

        # Wheel up through scrollback, 3 lines a notch.
        rpc.call("surface.send_text", surface=base, text="seq 1 5000\\n")
        rpc.wait_text(base, r"^5000$")
        rpc.wait_text(base, prompt)
        sample(lambda _: rpc.call("debug.input", steps="scroll:600,350,48"), reps * 2, "scroll_ms", "scroll_draw_ms")
        rpc.call("debug.input", steps="key:ctrl-u")

        # Full truecolor screen (every row densely styled) with 12 workspaces:
        # isolates TerminalElement::paint + AbroMux::render cost on echo & scroll.
        rpc.call("surface.send_text", surface=base, text=f"head -n 300 {self.data}/color.txt; echo DENSE_READY\\n")
        rpc.wait_text(base, r"^DENSE_READY$", timeout=10)
        rpc.wait_text(base, prompt, timeout=10)
        dense_echo_draws = []
        rpc.cpus.clear()
        for i in range(min(reps * 2, len(typed))):
            time.sleep(random.uniform(0, vsync / 1000))
            rpc.call("debug.input", steps=f"type:{typed[i]}")
            rpc.wait_text(base, re.escape(BARE_PROMPT + typed[: i + 1]) + "$")
            dense_echo_draws.append(rpc.frame())
        self.put("dense_echo_draw_ms", median(dense_echo_draws), dense_echo_draws)
        if rpc.cpus:
            self.put("dense_echo_cpu_ms", median(rpc.cpus), list(rpc.cpus))
        rpc.call("debug.input", steps="key:ctrl-u")

        dense_scroll_draws = []
        rpc.cpus.clear()
        for _ in range(reps * 2):
            time.sleep(random.uniform(0, vsync / 1000))
            rpc.call("debug.input", steps="scroll:600,350,48")
            dense_scroll_draws.append(rpc.frame())
        self.put("dense_scroll_draw_ms", median(dense_scroll_draws), dense_scroll_draws)
        if rpc.cpus:
            self.put("dense_scroll_cpu_ms", median(rpc.cpus), list(rpc.cpus))
        rpc.call("debug.input", steps="key:ctrl-u")
        rpc.call("surface.send_text", surface=base, text="clear\\n")
        rpc.wait_text(base, prompt)

        self._kitty(rpc, base, prompt)
        self._browser(rpc, base, min(reps, 5))
        self._gitlab(rpc, min(reps, 5))

    def _kitty(self, rpc, base, prompt):
        """Stream full-pane kitty frames into a pane, first through shared
        memory as terminal-browser does, then as base64 through the pty, each
        timed to the reply to a DA1 sent after the last frame (it comes only
        once everything before is parsed). Footprint is taken after the
        shared-memory stream: the base64 one leaves freed buffers in malloc's
        cache that make it swing by hundreds of MB from run to run."""
        tmp = self.session.parent
        script, res = tmp / "kitty.py", tmp / "kitty.txt"
        script.write_text(KITTY_STREAM.replace("RESULT", str(res)))

        def stream(frames, medium):
            res.unlink(missing_ok=True)
            rpc.call("surface.send_text", surface=base, text=f"{sys.executable} {script} {frames} {medium}\\n")
            end = time.monotonic() + 60
            while not (res.exists() and res.read_text().endswith("\n")):
                if time.monotonic() > end:
                    raise RuntimeError(f"kitty {medium} frames timed out")
                time.sleep(0.05)
            return frames / float(res.read_text())

        try:
            pid = self.proc.pid
            m0 = footprint_mb(pid)
            rpc.call("debug.frames", record=True)
            self.put("kitty_shm_fps", stream(300, "shm"))
            rpc.frame()
            m1 = footprint_mb(pid)
            if m0 is not None and m1 is not None:
                self.put("kitty_footprint_mb", m1 - m0)
            self.put("kitty_fps", stream(60, "direct"))
            fr = rpc.call("debug.frames", record=False)
            if fr["draw_ms"]:
                self.put("kitty_frame_p99_ms", percentile(fr["draw_ms"], 99))
        except (RuntimeError, OSError) as e:
            log(f"  kitty timing skipped: {e}")
        finally:
            rpc.call("surface.send_text", surface=base, text="printf '\\\\e_Ga=d\\\\e\\\\\\\\'; clear\\n")
            rpc.wait_text(base, prompt)

    def _browser(self, rpc, base, reps):
        """Browser split until a page served from localhost has loaded. Last,
        because an eval that never answers holds up the whole socket."""
        import http.server
        import threading

        class Page(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                body = b"<!doctype html><title>perf</title><p>abromux perf</p>"
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *a):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/"
        loaded = f"complete 127.0.0.1:{server.server_port}"

        def state(ref):
            try:
                return rpc.call("browser.eval", surface=ref, script="document.readyState + ' ' + location.host")
            except RuntimeError:
                return None  # the webview drops scripts sent while it isn't ready

        times = []
        try:
            for i in range(reps):
                t0 = time.perf_counter()
                ref = rpc.call("browser.open", surface=base, url=f"{url}?{i}")["surface"]["ref"]
                while state(ref) != loaded:
                    if time.perf_counter() > t0 + 10:
                        raise RuntimeError("page didn't load in 10 s")
                    time.sleep(0.002)
                times.append((time.perf_counter() - t0) * 1000)
                rpc.call("surface.close", surface=ref)
        except (RuntimeError, OSError) as e:
            log(f"  browser timing skipped: {e}")
        finally:
            server.shutdown()
        self.put("browser_open_ms", median(times), times)


    def _gitlab(self, rpc, reps):
        """The GitLab tab on a big diff: open the merge request until its
        changes are drawn, then scroll it. Only with a GitLab to talk to:
        the dev one (dev/gitlab/up.sh) unless $ABROMUX_PERF_GITLAB names a
        merge request's /diffs URL (and the app has a token for its host)."""
        import urllib.request
        url = os.environ.get("ABROMUX_PERF_GITLAB", GITLAB_DEV_MR)
        host = url.split("/", 3)
        host = "/".join(host[:3])
        try:
            urllib.request.urlopen(host + "/users/sign_in", timeout=1).close()
        except OSError:
            log(f"  GitLab timing skipped: no GitLab at {host}")
            return

        def ready(ref):
            s = rpc.call("surface.plugin", surface=ref, command="state")
            if s["review"]["error"]:
                raise RuntimeError(s["review"]["error"])
            return s["review"]["load"] == "ready" and s["changes"]["rows"] > 0

        opens, draws = [], []
        ref = None
        try:
            for _ in range(reps):
                t0 = time.perf_counter()
                ref = rpc.call("surface.create", type="gitlab", url=url)["ref"]
                while not ready(ref):
                    if time.perf_counter() > t0 + 30:
                        raise RuntimeError("merge request didn't load in 30 s")
                    time.sleep(0.005)
                rpc.frame()
                opens.append((time.perf_counter() - t0) * 1000)
                rpc.call("surface.close", surface=ref)
                ref = None
            # Scrolling the diff: each step's frame, as the reader sees it.
            ref = rpc.call("surface.create", type="gitlab", url=url)["ref"]
            while not ready(ref):
                time.sleep(0.01)
            rpc.frame()
            rpc.cpus.clear()
            for i in range(40):
                rpc.call("debug.input", steps=f"ui:scroll,900,500,{-400 if i < 30 else 600}")
                draws.append(rpc.frame())
        except (RuntimeError, OSError, KeyError) as e:
            log(f"  GitLab timing skipped: {e}")
            return
        finally:
            if ref:
                try:
                    rpc.call("surface.close", surface=ref)
                except (RuntimeError, OSError):
                    pass
        self.put("gitlab_open_ms", median(opens), opens)
        self.put("gitlab_scroll_draw_ms", percentile(draws, 90), draws)
        if rpc.cpus:
            self.put("gitlab_scroll_cpu_ms", percentile(rpc.cpus, 90), list(rpc.cpus))

    # -- load: many terminals, many workspaces, lots of output at once --

    def bare_env(self, tmp):
        """Shells are a bare zsh with a fixed prompt; -> the prompt's regex."""
        zdot = tmp / "zdot"
        if not zdot.exists():
            zdot.mkdir()
            (zdot / ".zshrc").write_text(f"PROMPT='{BARE_PROMPT}'\nunsetopt PROMPT_SP\n")
        self.env = {**self.env, "SHELL": "/bin/zsh", "ZDOTDIR": str(zdot)}
        return re.escape(BARE_PROMPT.strip()) + r" *$"

    def wait_app(self, timeout=60):
        """Until the app answers its control socket. Not `ping`: the server
        it left running answers that (and a few more) for it meanwhile."""
        end = time.monotonic() + timeout
        while True:
            if self.proc.poll() is not None:
                raise RuntimeError("abromux exited during startup")
            try:
                r = Rpc(self.env["ABROMUX_SOCKET_PATH"], timeout=5)
                try:
                    r.call("system.identify")
                    return
                finally:
                    r.close()
            except (OSError, RuntimeError):
                if time.monotonic() > end:
                    raise RuntimeError(f"the app didn't answer in {timeout} s")
                time.sleep(0.005)

    def load(self, tmp):
        """A heavy session: LOAD_WORKSPACES workspaces restored at launch, the
        first a 4x4 grid of terminals, every terminal with LOAD_SCROLLBACK
        lines of saved colored scrollback. Times the restore, idle cost and
        UI actions at that scale, then output from all 16 visible panes at
        once, then 16 background terminals printing while you type in a
        quiet one, then a relaunch that attaches to the held terminals. The "printing" parts are a fixed amount of output, timed
        to the reply to a DA1 after it, like the throughput part."""
        log(f"load: {LOAD_WORKSPACES} workspaces, {LOAD_WORKSPACES + 15} terminals")
        self.quit()
        prompt = self.bare_env(tmp)
        random.seed(2)
        words = "the quick brown fox jumps over lazy dog terminal emulator load test".split()
        lines = []
        for i in range(LOAD_SCROLLBACK):
            lines.append("".join(f"\x1b[38;5;{random.randrange(256)}m{random.choice(words)} " for _ in range(8)) + f"\x1b[0m{i}")
        scroll = "\r\n".join(lines) + "\r\n"
        cwd = str(Path.home())

        def term():
            return {"kind": "terminal", "cwd": cwd, "scrollback": scroll}

        def grid(n, vertical=False):
            if n == 1:
                return {"kind": "pane", "tabs": [term()]}
            return {"kind": "split", "vertical": vertical, "ratio": 0.5,
                    "children": [grid(n // 2, not vertical), grid(n - n // 2, not vertical)]}

        workspaces = [{"name": "grid", "root": grid(16)}]
        workspaces += [{"name": f"ws{i}", "root": {"kind": "pane", "tabs": [term()]}} for i in range(1, LOAD_WORKSPACES)]
        session = {"version": 1, "window": {"x": 200, "y": 100, "width": 1400, "height": 900}, "active": 0,
                   "workspaces": workspaces}
        # The app starts its server itself, as it does day to day (one
        # started here serves no control socket, and quitting drops it).
        self.holder_reset(start=False)
        self.session.write_text(json.dumps(session))
        log(f"  session file {self.session.stat().st_size / 1e6:.1f} MB")
        t0 = time.monotonic()
        self.proc = subprocess.Popen([str(self.bin)], env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.sampler("restore")
        self.wait_app()
        self.put("load_restore_socket_ms", (time.monotonic() - t0) * 1000)
        self.front()
        rpc = Rpc(self.env["ABROMUX_SOCKET_PATH"], timeout=60)
        try:
            self._load(rpc, t0, prompt, tmp)
        finally:
            rpc.close()

    def _load(self, rpc, t0, prompt, tmp):
        c, pid = self.cfg, self.proc.pid

        def refs(ws):
            return [s["ref"] for p in rpc.call("workspace.tree", workspace=ws)[0]["panes"] for s in p["surfaces"]]

        def wait_all(surfaces, timeout=60):
            pending = list(surfaces)
            end = time.monotonic() + timeout
            while pending:
                if time.monotonic() > end:
                    screen = rpc.call("surface.read_text", surface=pending[0]).rstrip()[-300:]
                    raise RuntimeError(f"{len(pending)} terminals without a prompt after {timeout} s; {pending[0]} shows:\n{screen}")
                pending = [s for s in pending if not re.search(prompt, rpc.call("surface.read_text", surface=s), re.M)]
                if pending:
                    time.sleep(0.01)

        grid = refs("0")
        wait_all(grid)
        # Its frame may be on screen already, with nothing left to draw.
        rpc.call("debug.frame", refresh=True)
        self.put("load_restore_prompt_ms", (time.monotonic() - t0) * 1000)
        n = len(rpc.call("workspace.list"))
        all_refs = grid + [r for i in range(1, n) for r in refs(str(i))]
        wait_all(all_refs)
        self.put("load_restore_all_ms", (time.monotonic() - t0) * 1000)
        if len(all_refs) != LOAD_WORKSPACES + 15:
            log(f"  WARNING: {len(all_refs)} terminals restored, expected {LOAD_WORKSPACES + 15}")

        self.front()
        time.sleep(c["settle"])
        self.put("load_footprint_mb", footprint_mb(pid))
        self.put("load_holder_mb", self.holder_footprint())
        self.put("load_idle_cpu_pct", self.idle_cpu(c["idle"], "load_holder_idle_cpu_pct"))

        lists = [rpc.timed("workspace.list")[1] for _ in range(20)]
        self.put("load_rpc_list_ms", median(lists), lists)

        vsync = rpc.vsync()
        totals, draws = [], []
        order = random.sample(range(1, n), min(n - 1, c["reps"] * 3))
        for w in order:
            time.sleep(random.uniform(0, vsync / 1000))
            t = time.perf_counter()
            rpc.call("workspace.select", workspace=str(w))
            draws.append(rpc.frame())
            totals.append((time.perf_counter() - t) * 1000)
        self.put("load_switch_workspace_ms", median(totals), totals)
        self.put("load_switch_workspace_draw_ms", median(draws), draws)

        mid = refs(str(n // 2))[0]
        rpc.call("workspace.select", workspace=str(n // 2))
        totals = []
        for _ in range(c["reps"]):
            t = time.perf_counter()
            ref = rpc.call("surface.create", surface=mid)["ref"]
            rpc.wait_text(ref, prompt, timeout=10)
            rpc.frame()
            totals.append((time.perf_counter() - t) * 1000)
            rpc.call("surface.close", surface=ref)
        self.put("load_new_tab_ms", median(totals), totals)

        # All 16 visible panes print at once; each times its own cat to the
        # reply to a DA1 after it.
        log("  16 visible panes printing")
        rpc.call("workspace.select", workspace="0")
        self.front()
        rpc.frame()
        part = tmp / "part.txt"
        with open(self.data / "color.txt", "rb") as src:
            part.write_bytes(src.read(LOAD_FLOOD_BYTES))
        res = tmp / "grid"
        res.mkdir()
        script = tmp / "flood.zsh"
        script.write_text(f"""zmodload zsh/datetime
old=$(stty -g)
stty -echo -icanon min 1
s=$EPOCHREALTIME
for k in {{1..${{2:-1}}}}; do cat {part}; done
printf '\\e[c'
read -r -d c reply
stty $old
print "$EPOCHREALTIME $((EPOCHREALTIME - s))" > {res}/$1
""")
        rpc.call("debug.frames", record=True)
        c0 = cpu_secs(pid)
        start = time.time()
        for i, ref in enumerate(grid):
            rpc.call("surface.send_text", surface=ref, text=f"clear; zsh {script} {i}\\n")
        self.sampler("grid", 2)
        end = time.monotonic() + 300
        while len(list(res.iterdir())) < len(grid):
            if time.monotonic() > end:
                raise RuntimeError("visible flood timed out")
            time.sleep(0.05)
        cpu = cpu_secs(pid) - c0
        frames = rpc.call("debug.frames", record=False)
        done = max(float(f.read_text().split()[0]) for f in res.iterdir())
        self.put("load_grid_mbps", len(grid) * part.stat().st_size / 1e6 / (done - start))
        self.put("load_grid_cpu_s", cpu)
        if frames["draw_ms"]:
            self.put("load_grid_frame_p99_ms", percentile(frames["draw_ms"], 99))
            self.put("load_grid_late_pct", 100 * sum(i > 1.5 * vsync for i in frames["interval_ms"]) / len(frames["interval_ms"]))
        wait_all(grid)

        # 16 terminals in other workspaces print the same while you type
        # into a quiet one.
        log("  16 background terminals printing")
        flooders = [refs(str(w))[0] for w in range(2, 18)]
        quiet = refs("1")[0]
        rpc.call("workspace.select", workspace="1")
        self.front()
        rpc.call("surface.focus", surface=quiet)
        rpc.wait_text(quiet, prompt)
        time.sleep(1)
        res = tmp / "bg"
        res.mkdir()
        script.write_text(script.read_text().replace(f"{tmp}/grid/", f"{res}/"))
        rpc.call("debug.frames", record=True)
        c0 = cpu_secs(pid)
        start = time.time()
        for i, ref in enumerate(flooders):
            rpc.call("surface.send_text", surface=ref, text=f"zsh {script} {i} {LOAD_BG_PASSES}\\n")
        self.sampler("bg")
        typed = "abcdefghijklmnopqrstuvwxyz" * 2
        totals, draws = [], []
        for i in range(min(c["reps"] * 2, len(typed))):
            time.sleep(random.uniform(0, vsync / 1000))
            t = time.perf_counter()
            rpc.call("debug.input", steps=f"type:{typed[i]}")
            rpc.wait_text(quiet, re.escape(BARE_PROMPT + typed[: i + 1]) + "$")
            draws.append(rpc.frame())
            totals.append((time.perf_counter() - t) * 1000)
        echo_end = time.time()
        frames = rpc.call("debug.frames", record=False)
        end = time.monotonic() + 300
        while len(list(res.iterdir())) < len(flooders):
            if time.monotonic() > end:
                raise RuntimeError("background printing timed out")
            time.sleep(0.05)
        done = max(float(f.read_text().split()[0]) for f in res.iterdir())
        if done < echo_end:
            log("  WARNING: the background terminals finished before the typing did")
        self.put("load_bg_mbps", len(flooders) * LOAD_BG_PASSES * part.stat().st_size / 1e6 / (done - start))
        self.put("load_bg_cpu_s", cpu_secs(pid) - c0)
        self.put("load_bg_echo_ms", median(totals), totals)
        self.put("load_bg_echo_draw_ms", median(draws), draws)
        if frames["draw_ms"]:
            self.put("load_bg_frame_p99_ms", percentile(frames["draw_ms"], 99))
        wait_all(flooders, timeout=30)
        self.put("load_footprint_after_mb", footprint_mb(pid))

        # Quit and launch again, as after an update: the shells stay in the
        # server and the app attaches to them again.
        if not self.holding:
            return
        log("  relaunch with held terminals")
        rpc.call("app.quit")
        rpc.close()
        try:
            self.proc.wait(30)
        except subprocess.TimeoutExpired:
            raise RuntimeError("abromux didn't quit")
        t0 = time.monotonic()
        self.proc = subprocess.Popen([str(self.bin)], env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.sampler("relaunch")
        self.wait_app()
        self.put("load_relaunch_socket_ms", (time.monotonic() - t0) * 1000)
        rpc.__init__(self.env["ABROMUX_SOCKET_PATH"], timeout=60)
        n = len(rpc.call("workspace.list"))
        all_refs = [r for i in range(n) for r in refs(str(i))]
        # Back once its screen is: a held shell draws no new prompt.
        pending, end = all_refs, time.monotonic() + 60
        while pending:
            if time.monotonic() > end:
                raise RuntimeError(f"{len(pending)} terminals still blank after the relaunch")
            pending = [r for r in pending if not rpc.call("surface.read_text", surface=r).strip()]
            time.sleep(0.01)
        self.put("load_relaunch_all_ms", (time.monotonic() - t0) * 1000)
        if len(all_refs) != LOAD_WORKSPACES + 15:
            log(f"  WARNING: {len(all_refs)} terminals after the relaunch, expected {LOAD_WORKSPACES + 15}")


# ---- comparison ----------------------------------------------------------------------

def baseline_for(rec, history, n):
    """Earlier quiet runs from the same machine, most recent last."""
    earlier = [h for h in history if h["machine"]["id"] == rec["machine"]["id"] and h["timestamp"] < rec["timestamp"] and not h.get("busy")
               and h.get("persistence") == rec.get("persistence")]
    return earlier[-n:]


def judge(name, cur, values):
    """-> (baseline median, delta fraction, status, allowed deviation) with
    status in ok/better/WORSE/new."""
    unit, better, rel, floor, _ = METRICS[name]
    if not values:
        return None, None, "new", None
    med = statistics.median(values)
    mad = statistics.median(abs(v - med) for v in values) * 1.4826 if len(values) >= 3 else 0
    allowed = max(rel * abs(med), floor, 3 * mad)
    diff = cur - med
    delta = diff / med if med else None
    worse = diff > allowed if better == "lower" else -diff > allowed
    improved = -diff > allowed if better == "lower" else diff > allowed
    return med, delta, "WORSE" if worse else "better" if improved else "ok", allowed


def rows_for(rec, history, n):
    """Per metric of `rec`: its value next to the baseline from `history`."""
    base = baseline_for(rec, history, n)
    prev = base[-1] if base else None
    rows = []
    for name, (unit, better, _rel, _floor, desc) in METRICS.items():
        if name not in rec["metrics"]:
            continue
        vals = [b["metrics"][name] for b in base if name in b["metrics"]]
        med, delta, status, allowed = judge(name, rec["metrics"][name], vals)
        rows.append({"name": name, "unit": unit, "better": better, "desc": desc, "now": rec["metrics"][name],
                     "baseline": med, "allowed": allowed, "delta": delta, "n": len(vals),
                     "prev": prev["metrics"].get(name) if prev else None, "status": status})
    return rows


def fmt_rec(r):
    g = r["git"]
    return f"{r['id']}  {r['timestamp'][:16].replace('T', ' ')}  {g['sha'][:8]}{'+' if g['dirty'] else ' '} {g['branch']}{'  [busy]' if r.get('busy') else ''}"


def compare(rec, history, n=10, out=sys.stdout):
    base = baseline_for(rec, history, n)
    prev = base[-1] if base else None
    print(f"\nrun  {fmt_rec(rec)}  ({rec['mode']}{', ' + rec['label'] if rec.get('label') else ''})", file=out)
    if prev:
        print(f"prev {fmt_rec(prev)}", file=out)
        oses = {b["machine"]["os"] for b in base}
        if oses != {rec["machine"]["os"]}:
            print(f"note: baseline spans macOS {', '.join(sorted(oses))}; this run is on {rec['machine']['os']}", file=out)
    if rec.get("busy"):
        print(f"note: machine was busy (load {rec['load']}); this run is kept out of future baselines", file=out)
    print(f"baseline: median of the last {len(base)} quiet run(s) on this machine ({rec['machine']['chip']}, {rec['machine']['mem_gb']} GB)\n", file=out)
    use_color = out.isatty() and not os.environ.get("NO_COLOR")
    paint = lambda s, c: f"\x1b[{c}m{s}\x1b[0m" if use_color else s
    print(f"{'metric':<24} {'now':>10} {'baseline':>10} {'Δ':>8} {'prev':>10}  {'unit':<5} status", file=out)
    regressions = []
    for row in rows_for(rec, history, n):
        name, unit, cur, med, delta, pv, status = (row[k] for k in ("name", "unit", "now", "baseline", "delta", "prev", "status"))
        cell = lambda v: f"{v:10.2f}" if v is not None else f"{'-':>10}"
        d = f"{delta * 100:+7.1f}%" if delta is not None else f"{'-':>8}"
        st = {"WORSE": paint("▼ WORSE", "31;1"), "better": paint("▲ better", "32"), "ok": "  ok", "new": "  new"}[status]
        if status == "ok" and row["n"] < 3:
            st += f" (n={row['n']})"
        print(f"{name:<24} {cell(cur)} {cell(med)} {d} {cell(pv)}  {unit:<5} {st}", file=out)
        if status == "WORSE":
            regressions.append(name)
    if regressions:
        print(paint(f"\n{len(regressions)} regression(s): {', '.join(regressions)}", "31;1"), file=out)
    elif base:
        print("\nno regressions", file=out)
    return regressions


SPARK = "▁▂▃▄▅▆▇█"


def spark(vals):
    lo, hi = min(vals), max(vals)
    return "".join(SPARK[int((v - lo) / (hi - lo) * 7)] if hi > lo else SPARK[3] for v in vals)


def show_history(history, metric, n):
    mid = machine_info()["id"]
    runs = [h for h in history if h["machine"]["id"] == mid][-n:]
    if not runs:
        print("no runs recorded on this machine yet")
        return
    if metric:
        if metric not in METRICS:
            sys.exit(f"unknown metric {metric}; one of: {', '.join(METRICS)}")
        unit, better, *_rest, desc = METRICS[metric]
        pts = [(r, r["metrics"][metric]) for r in runs if metric in r["metrics"]]
        if not pts:
            print(f"{metric}: no data")
            return
        print(f"{metric} ({desc}; {better} is better)  {spark([v for _, v in pts])}\n")
        for r, v in pts:
            print(f"{fmt_rec(r)}  {v:10.2f} {unit}  {r['git']['subject'][:50]}")
        return
    print("+ = uncommitted changes, * = busy machine (not in baselines)\n")
    cols = ["startup_socket_ms", "idle_footprint_mb", "vt_ascii_mbps", "vt_color_mbps", "app_ascii_mbps", "app_color_mbps"]
    print(f"{'id':<10} {'when':<16}  {'commit':<9} {'branch':<28} " + " ".join(f"{c[:12]:>12}" for c in cols))
    for r in runs:
        cells = " ".join(f"{r['metrics'][c]:12.1f}" if c in r["metrics"] else f"{'-':>12}" for c in cols)
        g = r["git"]
        print(f"{r['id']:<10} {r['timestamp'][:16].replace('T', ' '):<16}  {g['sha'][:8]}{'+' if g['dirty'] else ' '} {g['branch'][:27]:<27}{'*' if r.get('busy') else ' '} {cells}")
    print("\ntrends: " + "  ".join(f"{c} {spark(v)}" for c in cols if len(v := [r['metrics'][c] for r in runs if c in r['metrics']]) > 1))


# ---- commands ----------------------------------------------------------------------------

def load_avg():
    """Current 1-minute load average; sampled before, between and after the parts."""
    return round(os.getloadavg()[0], 1)


def binary_path():
    # Not $ABROMUX_BIN: abromux sets that in its own terminals, to itself.
    if b := os.environ.get("ABROMUX_PERF_BIN"):
        return Path(b)
    return Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release" / "abromux"


def cmd_run(a):
    if not a.no_build:
        log("cargo build --release")
        subprocess.run(["cargo", "build", "--release", "--quiet"], cwd=ROOT, check=True)
    binary = binary_path()
    if not binary.exists():
        sys.exit(f"{binary} not found; build it or set ABROMUX_PERF_BIN")
    data = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "perf-data"
    gen_data(data)

    if a.headless and (a.load or a.load_only):
        sys.exit("--load needs the app; drop --headless")
    mode = "headless" if a.headless else "full" if a.full else "quick"
    loads = [load_avg()]
    cores = os.cpu_count() or 1
    if loads[0] > cores / 2:
        log(f"WARNING: load average is {loads[0]} on {cores} cores; numbers will be noisy and the run won't count as a baseline")
    t0 = time.monotonic()
    suite = Suite(binary, "full" if a.full else "quick", data, a.persistence,
                  "only" if a.load_only else "also" if a.load else None)
    suite.profile = a.profile
    suite.binary_size()
    if not a.load_only:
        suite.headless()
    loads.append(load_avg())
    if not a.headless:
        # macOS: keep the display awake, or the window's frames throttle.
        caffeinate = subprocess.Popen(["caffeinate", "-d", "-i"]) if shutil.which("caffeinate") else None
        try:
            suite.app()
        finally:
            if caffeinate:
                caffeinate.terminate()
        loads += suite.loads
        if suite.load_mode != "also":
            loads.append(load_avg())

    now = dt.datetime.now(dt.timezone.utc)
    rec = {
        "id": now.strftime("%y%m%d%H%M%S"),
        "timestamp": now.isoformat(timespec="seconds"),
        "mode": mode,
        "label": a.label,
        "git": git_info(),
        "machine": machine_info(),
        "duration_s": round(time.monotonic() - t0, 1),
        "load": max(loads),
        "busy": max(loads) > cores / 2 or a.busy,
        "metrics": suite.metrics,
        "samples": suite.samples,
    }
    if a.persistence:
        rec["persistence"] = a.persistence
    if getattr(suite, "grid", None):
        rec["grid"] = suite.grid
    history = load_history()
    if not a.dry_run:
        append_history(rec)
        log(f"recorded run {rec['id']} in {history_path()}")
    regressions = compare(rec, history, a.baseline)
    log("\nscripts/perf.py report  opens charts of all runs")
    if regressions and a.fail_on_regression:
        sys.exit(1)


def cmd_compare(a):
    history = load_history()
    if not history:
        sys.exit("no runs recorded yet")
    rec = history[-1] if a.id in (None, "latest") else next((h for h in history if h["id"] == a.id), None)
    if not rec:
        sys.exit(f"no run {a.id}")
    regs = compare(rec, history, a.baseline)
    sys.exit(1 if regs and a.fail_on_regression else 0)


def cmd_history(a):
    show_history(load_history(), a.metric, a.n)


def machine_runs(history, machine_id=None):
    mid = machine_id or machine_info()["id"]
    return [h for h in history if h["machine"]["id"] == mid]


def report_html(history, n):
    runs = machine_runs(history)
    if not runs:
        sys.exit("no runs recorded on this machine yet")
    latest = runs[-1]
    slim = []
    for r in runs:
        status = {row["name"]: row["status"] for row in rows_for(r, history, n)}
        slim.append({"id": r["id"], "timestamp": r["timestamp"], "mode": r["mode"], "label": r.get("label"),
                     "busy": bool(r.get("busy")), "load": r.get("load"), "git": r["git"], "os": r["machine"]["os"],
                     "metrics": r["metrics"], "status": status})
    data = {
        "generated": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds"),
        "machine": latest["machine"],
        "history": str(history_path()),
        "baselineN": n,
        "metrics": {k: {"unit": u, "better": b, "desc": d} for k, (u, b, _r, _f, d) in METRICS.items()},
        "latest": {"id": latest["id"], "rows": rows_for(latest, history, n), "baseCount": len(baseline_for(latest, history, n))},
        "runs": slim,
    }
    template = (ROOT / "scripts" / "perf-report.html").read_text()
    # </ can't appear inside the inline <script>.
    return template.replace("/*DATA*/null", json.dumps(data).replace("</", "<\\/"))


def report_md(history, n, last=20):
    runs = machine_runs(history)
    if not runs:
        sys.exit("no runs recorded on this machine yet")
    latest, m = runs[-1], runs[-1]["machine"]
    g = latest["git"]
    out = [f"# abromux performance", "",
           f"{m['chip']}, {m['mem_gb']} GB, macOS {m['os']}. {len(runs)} runs recorded. Generated {dt.datetime.now():%Y-%m-%d %H:%M}.", "",
           f"## Latest run: {latest['id']}", "",
           f"`{g['sha'][:8]}`{' (uncommitted changes)' if g['dirty'] else ''} on `{g['branch']}`: {g['subject']}  ",
           f"{latest['timestamp'][:16].replace('T', ' ')} UTC, {latest['mode']}" + (f", {latest['label']}" if latest.get("label") else "")
           + (f". **Machine was busy (load {latest['load']}); not used as a baseline.**" if latest.get("busy") else ""), ""]
    rows = rows_for(latest, history, n)
    regs = [r["name"] for r in rows if r["status"] == "WORSE"]
    nbase = len(baseline_for(latest, history, n))
    out += [f"**{len(regs)} regression(s): {', '.join(regs)}**" if regs else ("No regressions." if nbase else "No earlier runs to compare with."),
            f"Baseline: median of the last {nbase} quiet runs.", "",
            f"| Metric | Now | Baseline | Δ | Status | Trend (last {last} quiet runs) |", "|---|---:|---:|---:|---|---|"]
    status_txt = {"WORSE": "🔴 worse", "better": "🟢 better", "ok": "ok", "new": "new"}
    for r in rows:
        trend = [h["metrics"][r["name"]] for h in runs[-last:] if r["name"] in h["metrics"] and not h.get("busy")]
        b = f"{r['baseline']:.2f}" if r["baseline"] is not None else "–"
        d = f"{r['delta'] * 100:+.1f}%" if r["delta"] is not None else "–"
        out.append(f"| {r['desc']} | {r['now']:.2f} {r['unit']} | {b} | {d} | {status_txt[r['status']]} | {spark(trend) if len(trend) > 1 else ''} |")
    cols = ["startup_socket_ms", "idle_footprint_mb", "vt_ascii_mbps", "vt_color_mbps", "app_ascii_mbps", "app_color_mbps"]
    out += ["", f"## Recent runs", "", "| Run | When (UTC) | Commit | Branch | " + " | ".join(cols) + " |",
            "|---|---|---|---|" + "---:|" * len(cols)]
    for r in reversed(runs[-last:]):
        g = r["git"]
        cells = " | ".join(f"{r['metrics'][c]:.1f}" if c in r["metrics"] else "–" for c in cols)
        flag = " (busy)" if r.get("busy") else ""
        out.append(f"| {r['id']}{flag} | {r['timestamp'][:16].replace('T', ' ')} | `{g['sha'][:8]}`{'+' if g['dirty'] else ''} | {g['branch']} | {cells} |")
    return "\n".join(out) + "\n"


def cmd_report(a):
    history = load_history()
    md = a.md or (a.out and a.out.endswith(".md"))
    text = report_md(history, a.baseline) if md else report_html(history, a.baseline)
    if a.out == "-":
        sys.stdout.write(text)
        return
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    path = Path(a.out) if a.out else target / ("perf-report.md" if md else "perf-report.html")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    print(path)
    if not md and not a.no_open:
        subprocess.run(["open", str(path)], check=False)


HOOK = """#!/bin/sh
# abromux perf: headless suite before each push (installed by scripts/perf.py install-hook).
# Skip with ABROMUX_PERF_SKIP=1 git push.
[ -n "$ABROMUX_PERF_SKIP" ] && exit 0
exec "$(git rev-parse --show-toplevel)/scripts/perf.py" run --headless --label pre-push {flags}
"""


def cmd_install_hook(a):
    hooks = Path(sh("git", "-C", str(ROOT), "rev-parse", "--git-common-dir"))
    hooks = (hooks if hooks.is_absolute() else ROOT / hooks) / "hooks" / "pre-push"
    if hooks.exists() and "abromux perf" not in hooks.read_text():
        sys.exit(f"{hooks} already exists and isn't ours; add `scripts/perf.py run --headless` to it yourself")
    hooks.write_text(HOOK.format(flags="--fail-on-regression" if a.block else ""))
    hooks.chmod(0o755)
    print(f"installed {hooks}" + (" (blocks pushes on regressions)" if a.block else ""))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd")
    r = sub.add_parser("run", help="measure, record and compare")
    g = r.add_mutually_exclusive_group()
    g.add_argument("--headless", action="store_true", help="skip the app; binary size + VT parse only")
    g.add_argument("--full", action="store_true", help="longer settle/idle windows, 5 startup runs")
    r.add_argument("--load", action="store_true", help="also run the load part: 100 workspaces, 115 terminals (~1.5 min more)")
    r.add_argument("--load-only", action="store_true", help="only the load part (and binary size)")
    r.add_argument("--profile", choices=["restore", "grid", "bg", "relaunch"],
                   help="with --load: sample the app during that phase (macOS `sample`) into target/perf-profile-PHASE.txt")
    r.add_argument("--label", help="free-form note stored with the run")
    r.add_argument("--persistence", choices=["abromux", "cmux-like"],
                   help="run the app with this persistence set in its config (compared only with runs "
                        "of the same one); without it, the app's default (abromux)")
    r.add_argument("--no-build", action="store_true", help="use the existing release binary")
    r.add_argument("--busy", action="store_true", help="mark the run as not representative (kept out of baselines)")
    r.add_argument("--dry-run", action="store_true", help="don't record the run")
    r.add_argument("--baseline", type=int, default=10, metavar="N", help="compare with the last N runs (default 10)")
    r.add_argument("--fail-on-regression", action="store_true", help="exit 1 on a regression")
    c = sub.add_parser("compare", help="compare a recorded run with the runs before it")
    c.add_argument("id", nargs="?")
    c.add_argument("--baseline", type=int, default=10, metavar="N")
    c.add_argument("--fail-on-regression", action="store_true")
    h = sub.add_parser("history", help="list runs on this machine, or one metric over time")
    h.add_argument("metric", nargs="?", help=", ".join(METRICS))
    h.add_argument("-n", type=int, default=20)
    rp = sub.add_parser("report", help="write an HTML (default) or Markdown report and open it")
    rp.add_argument("--md", action="store_true", help="Markdown instead of HTML")
    rp.add_argument("-o", "--out", help="output path, or - for stdout (default target/perf-report.html|md)")
    rp.add_argument("--no-open", action="store_true", help="don't open the HTML report")
    rp.add_argument("--baseline", type=int, default=10, metavar="N")
    i = sub.add_parser("install-hook", help="run the headless suite in a git pre-push hook")
    i.add_argument("--block", action="store_true", help="fail the push on a regression")
    sub.add_parser("path", help="print the history file's path")
    a = p.parse_args()
    if a.cmd is None:
        p.print_help()
        return
    if a.cmd == "path":
        print(history_path())
        return
    {"run": cmd_run, "compare": cmd_compare, "report": cmd_report, "history": cmd_history, "install-hook": cmd_install_hook}[a.cmd](a)


if __name__ == "__main__":
    main()
