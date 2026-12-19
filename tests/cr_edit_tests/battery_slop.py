"""AI-slop / scaffold-detection option matrix — self-contained temp fixture.

Writes the runtime-generated slop demo files into a temporary project (never
the repository), indexes them, exercises the full option surface, then deletes
the temp tree:

  find_scaffolding: include_secrets=False/True, max_findings
  get_smells:       strictness strict/normal/loose, rule_id filter, entity_id scope
  dead_code:        min_confidence sweep, include_test_reachable
  find_clones:      min_lines/min_similarity variants (crash check)

Read-only tools only. Exits nonzero on any exception.
"""
import os
import shutil
import sys
import tempfile
import time
import traceback

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:  # noqa: BLE001, S110 - best-effort console setup for Windows pipes
    pass

RUN_DIR = tempfile.mkdtemp(prefix="coderadar_slop_")
TMP = os.path.join(RUN_DIR, "project")
os.makedirs(TMP)
LOG = open(  # noqa: SIM115 - module-global run log, lives until process exit
    os.path.join(RUN_DIR, "battery_slop_output.txt"), "w", encoding="utf-8"
)


def log(*a):
    s = " ".join(str(x) for x in a)
    print(s)
    LOG.write(s + "\n")
    LOG.flush()


import coderadar
from coderadar._core import search_entities
from coderadar.mcp import server as mcp

SLOP_PY = os.path.join(TMP, "demo_slop.py")
TEMP_PY = os.path.join(TMP, "temp_slop_notes.py")
OLD_PY = os.path.join(TMP, "old_slop_backup.py")

# Runtime-generated fake secrets (no secret-shaped literals in this file).
openai_like = "sk-" + "x" * 32
github_like = "ghp_" + "y" * 36
aws_like = "AKIA" + "Z" * 16
slack_like = "xoxb-" + "z" * 24

SLOP_SOURCE = f'''# AI slop demo — placeholder bodies, markers, fake secrets.
# TODO: implement me
# FIXME: this is WIP for Step 1 of Phase 2
# HACK: for now, in a real production system this would be cached

import os


def stub_one():
    pass


def stub_two():
    ...


def stub_unicode():
    …


def stub_raise():
    raise NotImplementedError


def slop_with_secret():
    # fake credentials, generated at runtime by the battery
    api_key = "{openai_like}"
    github_token = "{github_like}"
    aws = "{aws_like}"
    slack = "{slack_like}"
    return api_key, github_token, aws, slack


class SlopClass:
    def method_with_todo(self):
        # TODO: implement this later
        return 0  # type: ignore
'''

TEMP_SOURCE = "# temp_* filename detector fodder\n# WIP: phase 3 of the plan\nx = 1\n"
OLD_SOURCE = "# old_* filename detector fodder\nold_var = 2  # noqa\n"

results = []
checks = []


def check(name, cond, detail=""):
    checks.append((name, bool(cond), str(detail)[:300]))
    log(f"[{'PASS' if cond else 'FAIL'}] {name}" + (f" — {detail}" if not cond else ""))


def run(name, fn, *args, **kwargs):
    t = time.time()
    try:
        out = fn(*args, **kwargs)
        status = "OK"
    except BaseException:  # noqa: BLE001 - harness records failure, never dies mid-run
        out = f"EXCEPTION: {traceback.format_exc()}"
        status = "ERROR"
    ms = int((time.time() - t) * 1000)
    results.append((name, status))
    log(f"\n{'=' * 70}\n[{status}] {name} ({ms}ms)")
    log(str(out)[:1800])
    return out


try:
    with open(SLOP_PY, "w", encoding="utf-8") as _fh:
        _fh.write(SLOP_SOURCE)
    with open(TEMP_PY, "w", encoding="utf-8") as _fh:
        _fh.write(TEMP_SOURCE)
    with open(OLD_PY, "w", encoding="utf-8") as _fh:
        _fh.write(OLD_SOURCE)

    graph = coderadar.analyze(TMP, create_store=True)
    hits = [h for h in search_entities("slop_with_secret", 10, None)
            if h.get("name") == "slop_with_secret"]
    SLOP_ENTITY = hits[0]["id"] if hits else ""
    log(f"slop entity: {SLOP_ENTITY!r}")

    # ── find_scaffolding option matrix ────────────────────────────────────
    out = run("scaffolding (defaults)", mcp._find_scaffolding, False, 100)
    check("scaffolding finds stubs/markers",
          "stub_one" in str(out) and "TODO" in str(out) and "demo_slop.py" in str(out),
          str(out)[:200])
    check("scaffolding defaults hide secrets", "Secret (" not in str(out))
    out = run("scaffolding include_secrets=True", mcp._find_scaffolding, True, 100)
    check("scaffolding include_secrets finds Secret section",
          "Secret (4)" in str(out) and "sk-xxxxx" in str(out), str(out)[:200])
    out = run("scaffolding max_findings=3", mcp._find_scaffolding, False, 3)
    check("scaffolding max_findings caps markers",
          "Comment Marker (3)" in str(out), str(out)[:200])
    out = run("scaffolding include_secrets=True (scoped lines)",
              mcp._find_scaffolding, True, 10000)
    check("scaffolding scans clean of harness log",
          "battery_slop_output.txt" not in str(out), str(out)[:200])

    # ── get_smells option matrix (scoped to the slop file) ────────────────
    for strictness in ("strict", "normal", "loose"):
        run(f"get_smells strictness={strictness} (slop file)",
            mcp._get_smells, graph, SLOP_ENTITY, None, strictness)
    run("get_smells rule_id=long-method (whole repo)",
        mcp._get_smells, graph, None, "long-method", "normal")
    run("get_smells rule_id=deep-nesting entity scope",
        mcp._get_smells, graph, SLOP_ENTITY, "deep-nesting", "strict")

    # ── dead_code option matrix ───────────────────────────────────────────
    out = run("dead_code 0.6 (content probe)", mcp._dead_code, graph, 0.6, False, 15)
    check("dead_code names method_with_todo",
          "method_with_todo" in str(out), str(out)[:200])
    for conf in (0.0, 0.3, 0.6, 0.9):
        run(f"dead_code min_confidence={conf}", mcp._dead_code, graph, conf, False, 15)
    run("dead_code include_test_reachable=True (0.6)",
        mcp._dead_code, graph, 0.6, True, 15)

    # ── find_clones option variants (F1 crash check at other params) ──────
    out = run("find_clones min_lines=5 sim=0.6", mcp._find_clones, graph, 5, 0.6, 20)
    check("find_clones clean result is explicit", "Clean result" in str(out), str(out)[:200])
    run("find_clones min_lines=30 sim=0.95", mcp._find_clones, graph, 30, 0.95, 20)
finally:
    shutil.rmtree(RUN_DIR, ignore_errors=True)

log("\n" + "=" * 70 + "\nSUMMARY")
npass = sum(1 for _, s in results if s == "OK")
kpass = sum(1 for _, ok, _ in checks if ok)
log(f"{npass}/{len(results)} calls completed without exception")
log(f"{kpass}/{len(checks)} content checks passed")
for name, status in results:
    if status != "OK":
        log(f"  {status} {name}")
for name, ok, detail in checks:
    if not ok:
        log(f"  FAIL {name} — {detail}")
log("FAIL-LIST-END")
sys.exit(0 if npass == len(results) and kpass == len(checks) else 1)
