"""Self-contained mutation battery — never touches repository files.

Copies the demo sources into a temporary project, creates its store at runtime,
exercises all four mutation tools with ``dry_run=False``, verifies on disk and
in the graph, checks stale-hash and policy refusals, then deletes the temp tree.

Usage: python tests/cr_edit_tests/battery_mutation.py
"""
import os
import shutil
import sys
import tempfile
import time
import traceback
from pathlib import Path

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:  # noqa: BLE001, S110 - best-effort console setup for Windows pipes
    pass

HERE = os.path.dirname(os.path.abspath(__file__))
TMP = tempfile.mkdtemp(prefix="coderadar_mutation_")
LOG = open(  # noqa: SIM115 - module-global run log, lives until process exit
    os.path.join(TMP, "battery_mutation_output.txt"), "w", encoding="utf-8"
)


def log(*a):
    s = " ".join(str(x) for x in a)
    print(s)
    LOG.write(s + "\n")
    LOG.flush()


DEMO_FILES = ("demo_billing.py", "demo_router.ts", "demo_ledger.rs")
for _name in DEMO_FILES:
    shutil.copy2(os.path.join(HERE, _name), os.path.join(TMP, _name))

# A file excluded from mutation policy: the refusal check below must leave it
# untouched. The demo files keep the default "anywhere inside the root" allow.
with open(os.path.join(TMP, "blocked.py"), "w", encoding="utf-8") as _fh:
    _fh.write("def blocked_fn():\n    return 1\n")
with open(os.path.join(TMP, ".coderadar.toml"), "w", encoding="utf-8") as _fh:
    _fh.write('[mutation]\ndeny = ["blocked.py"]\n')

import coderadar
from coderadar._core import search_entities
from coderadar.config import activate_config
from coderadar.mcp import server as mcp

checks = []
results = {}


def check(name, cond, detail=""):
    checks.append((name, bool(cond), str(detail)[:400]))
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
    results[name] = {"status": status, "ms": ms, "out": out}
    log(f"\n{'=' * 70}\n[{status}] {name} ({ms}ms)")
    log(str(out)[:1500])
    return out


def read_demo(name):
    with open(os.path.join(TMP, name), encoding="utf-8") as fh:
        return fh.read()


def find_id(query, name=None):
    hits = search_entities(query, 10, None)
    if name is not None:
        hits = [h for h in hits if h.get("name") == name]
    return hits[0]["id"] if hits else ""


NEW_PY = """subtotal = sum(price * qty for _, price, qty in self.items)
        taxed = subtotal * (1 + self.tax_rate)
        return taxed * 0.9"""
NEW_TS = """const ranked = this.routes
      .filter((r) => r.path === path)
      .sort((a, b) => b.priority - a.priority);
    return ranked[0];"""
NEW_RS = "self.entries.iter().filter(|e| e.amount_cents > 0).map(|e| e.amount_cents).sum()"

try:
    graph = coderadar.analyze(TMP, create_store=True)
    activate_config(Path(TMP))

    PY_TOTAL = find_id("calculate_total")
    PY_LOYALTY = find_id("apply_loyalty_discount")
    TS_MATCH = find_id("match", name="match")
    RS_TOTAL = find_id("total_cents")
    RS_FMT = find_id("fmt_total_for_display")
    BLOCKED = find_id("blocked_fn")
    log(
        "ids:",
        {
            "py_total": PY_TOTAL,
            "py_loyalty": PY_LOYALTY,
            "ts_match": TS_MATCH,
            "rs_total": RS_TOTAL,
            "rs_fmt": RS_FMT,
            "blocked": BLOCKED,
        },
    )
    check("temp fixture ids resolved",
          all((PY_TOTAL, PY_LOYALTY, TS_MATCH, RS_TOTAL, RS_FMT, BLOCKED)),
          f"{PY_TOTAL!r} {PY_LOYALTY!r} {TS_MATCH!r} {RS_TOTAL!r} {RS_FMT!r} {BLOCKED!r}")

    # 1. update_signature on Python (fresh index: no stale spans)
    out = run("update_signature demo_billing.apply_loyalty_discount (apply)",
              mcp._update_signature, graph, PY_LOYALTY,
              "def apply_loyalty_discount(self, pct: float, tier: str = 'none') -> float",
              False, False)
    disk = read_demo("demo_billing.py")
    check("update_signature python applied on disk",
          "Applied" in str(out) and "tier: str = 'none'" in disk, str(out)[:300])
    run("update_file demo_billing.py after update_signature",
        mcp._update_file, graph, os.path.join(TMP, "demo_billing.py"), None)

    # Re-analyze after an applied mutation: the next mutation plans fresh spans.
    graph = coderadar.analyze(TMP, create_store=True)
    activate_config(Path(TMP))

    # 2. replace_body on Python
    out = run("replace_body demo_billing.calculate_total (apply)",
              mcp._replace_body, graph, PY_TOTAL, NEW_PY, None, False)
    disk = read_demo("demo_billing.py")
    check("replace_body python applied on disk",
          "Applied" in str(out) and "taxed = subtotal" in disk, str(out)[:300])
    out = run("update_file demo_billing.py after replace_body",
              mcp._update_file, graph, os.path.join(TMP, "demo_billing.py"), None)
    check("update_file python refreshed", "File Updated" in str(out), str(out)[:300])
    graph = coderadar.analyze(TMP, create_store=True)
    activate_config(Path(TMP))

    # 3. replace_body on Rust
    out = run("replace_body demo_ledger.total_cents (apply)",
              mcp._replace_body, graph, RS_TOTAL, NEW_RS, None, False)
    disk = read_demo("demo_ledger.rs")
    check("replace_body rust applied on disk",
          "Applied" in str(out) and "amount_cents > 0" in disk, str(out)[:300])
    run("update_file demo_ledger.rs after replace_body",
        mcp._update_file, graph, os.path.join(TMP, "demo_ledger.rs"), None)
    graph = coderadar.analyze(TMP, create_store=True)
    activate_config(Path(TMP))

    # 4. replace_body on TypeScript
    out = run("replace_body demo_router.ts Router.match (apply)",
              mcp._replace_body, graph, TS_MATCH, NEW_TS, None, False)
    disk = read_demo("demo_router.ts")
    check("replace_body typescript applied on disk",
          "Applied" in str(out) and "const ranked = this.routes" in disk, str(out)[:300])
    run("update_file demo_router.ts after replace_body",
        mcp._update_file, graph, os.path.join(TMP, "demo_router.ts"), None)

    # 5. rename on Rust
    out = run("rename demo_ledger.fmt_total_for_display (apply)",
              mcp._rename, graph, RS_FMT, "formatted_total", False)
    disk = read_demo("demo_ledger.rs")
    check("rename rust applied on disk",
          "Applied" in str(out) and "fn formatted_total" in disk, str(out)[:300])
    run("update_file demo_ledger.rs after rename",
        mcp._update_file, graph, os.path.join(TMP, "demo_ledger.rs"), None)

    # 6. create_entity on Python
    out = run("create_entity demo_billing.py (apply)",
              mcp._create_entity, graph, os.path.join(TMP, "demo_billing.py"),
              "python", "function", "demo_review_stamp",
              "return 'created by cr_edit_tests battery'", None, "end",
              "def demo_review_stamp() -> str", False)
    disk = read_demo("demo_billing.py")
    check("create_entity python applied on disk",
          "Applied" in str(out) and "def demo_review_stamp()" in disk, str(out)[:300])

    # 7. stale-write rejection: replace_body with a WRONG expected_hash
    out = run("replace_body demo_billing.calculate_total (stale hash guard)",
              mcp._replace_body, graph, PY_TOTAL, "return 0", "deadbeef", False)
    check("stale hash refused",
          "stale" in str(out).lower() and "RejectedStale" in str(out), str(out)[:300])
    check("stale hash left disk unchanged", "return 0" not in read_demo("demo_billing.py"))

    # 8. policy refusal on a deny-listed file
    out = run("replace_body blocked.py (policy refusal)",
              mcp._replace_body, graph, BLOCKED, "return 2", None, False)
    check("policy refused blocked.py",
          "policy" in str(out).lower() or "RejectedPolicy" in str(out), str(out)[:300])
    check("policy refusal left blocked.py unchanged",
          "return 1" in read_demo("blocked.py") and "return 2" not in read_demo("blocked.py"))
finally:
    shutil.rmtree(TMP, ignore_errors=True)

log("\n" + "=" * 70 + "\nSUMMARY")
npass = sum(1 for _, ok, _ in checks if ok)
log(f"{npass}/{len(checks)} checks passed")
for name, ok, detail in checks:
    if not ok:
        log(f"  FAIL {name} — {detail}")
log("FAIL-LIST-END")
sys.exit(0 if npass == len(checks) else 1)
