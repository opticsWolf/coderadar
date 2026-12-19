"""Manual dogfood battery: run the read-only MCP tools against CodeRadar itself.

Requires an already-indexed project store (the repo's own gitignored
``.coderadar/store/coderadar.db`` by default). Override with
``CODERADAR_DOGFOOD_ROOT`` / ``CODERADAR_DOGFOOD_STORE``. Mutation calls are
dry-run only; no source file is written. Stays manual because it dogfoods a
self-indexed checkout; the self-contained batteries are ``battery_round2.py``,
``battery_mutation.py``, and ``battery_slop.py``.

Writes a machine-readable summary to stdout (and a log under the temp dir
unless ``CODERADAR_DOGFOOD_LOG`` is set). Exits nonzero on any exception.
"""
import os
import sys
import tempfile
import time
import traceback

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:  # noqa: BLE001, S110 - best-effort console setup for Windows pipes
    pass

ROOT = os.path.abspath(os.environ.get("CODERADAR_DOGFOOD_ROOT", os.getcwd()))
STORE = os.environ.get(
    "CODERADAR_DOGFOOD_STORE",
    os.path.join(ROOT, ".coderadar", "store", "coderadar.db"),
)
LOG_PATH = os.environ.get(
    "CODERADAR_DOGFOOD_LOG",
    os.path.join(tempfile.gettempdir(), "battery_output.txt"),
)
LOG = open(LOG_PATH, "w", encoding="utf-8")  # noqa: SIM115 - process-lifetime log


def log(*a):
    s = " ".join(str(x) for x in a)
    print(s)
    LOG.write(s + "\n")
    LOG.flush()


if not os.path.exists(STORE):
    log(f"No store at {STORE}; run `coderadar init` in {ROOT} first.")
    LOG.close()
    sys.exit(2)

os.chdir(ROOT)

import coderadar
from coderadar.mcp import server as mcp

log("=" * 70)
log(f"ROOT={ROOT}\nSTORE={STORE}\nLOG={LOG_PATH}")
log("LOADING GRAPH (cold start)")
t0 = time.time()
graph = coderadar.load(STORE, ROOT)
log(f"loaded in {time.time()-t0:.2f}s")

results = {}


def run(name, fn, *args, **kwargs):
    t = time.time()
    try:
        out = fn(*args, **kwargs)
        status = "OK"
    except BaseException:  # noqa: BLE001 - PanicException is BaseException, not Exception
        out = f"EXCEPTION: {traceback.format_exc()}"
        status = "ERROR"
    ms = int((time.time() - t) * 1000)
    results[name] = {"status": status, "ms": ms, "out": out}
    log(f"\n{'='*70}\n[{status}] {name} ({ms}ms)")
    log(str(out)[:1000])


# ── discover entity ids ───────────────────────────────────────────────────
from coderadar._core import search_entities


def first(q, name=None):
    r = search_entities(q, 10, None)
    if name is not None:
        r = [x for x in r if x.get("name") == name]
    return r[0] if r else None


demo_py = first("calculate_total")
demo_ts = first("dispatch", name="dispatch")
demo_rs = first("total_cents")
core_fn = first("_ensure_graph")
modules = search_entities("coderadar", 10, "module")
module_id = modules[0]["id"] if modules else ""
any_file = (demo_py or {}).get("file_path", "")
demo_py_id = (demo_py or {}).get("id", "")
demo_ts_id = (demo_ts or {}).get("id", "")
demo_rs_id = (demo_rs or {}).get("id", "")
core_id = (core_fn or {}).get("id", "")
log(
    f"module_id={module_id!r}\ndemo_py_id={demo_py_id!r}\n"
    f"demo_ts_id={demo_ts_id!r}\ndemo_rs_id={demo_rs_id!r}\ncore_id={core_id!r}"
)

# ── 1-15: read-only tools ─────────────────────────────────────────────────
run("coderadar_explore", mcp._explore, graph, "cold start store load", [], "both", 4)
run("coderadar_node", mcp._node_detail, graph, core_id, True)
run("coderadar_search", mcp._search, graph, "mutation plan", None, 5)
run("coderadar_affected", mcp._affected, graph, core_id, 3)
run("coderadar_resolve", mcp._resolve_ref, graph, "/users/:id", 5)
run("coderadar_query", mcp._query_graph, graph, "functions where name contains 'parse'")
run("coderadar_search_similar", mcp._search_similar, graph, "incremental file update", 5)
run("coderadar_module_children", mcp._module_children, graph, module_id)
run("coderadar_as_of", mcp._as_of, graph, "2025-01-15T10:00:00Z", "", [])
run("coderadar_traverse", mcp._traverse, graph, core_id, "both", ["calls"], 2)
run("coderadar_get_smells", mcp._get_smells, graph, None, None, "normal")
run("coderadar_dead_code", mcp._dead_code, graph, 0.6, False, 100)
run("coderadar_find_clones", mcp._find_clones, graph, 10, 0.8, 100)
run("coderadar_find_scaffolding", mcp._find_scaffolding, False, 100)
run("coderadar_update_file", mcp._update_file, graph, any_file, None)

# ── mutation tools: DRY RUN only (no source writes) ───────────────────────
run("coderadar_replace_body[core,dry]", mcp._replace_body, graph, core_id,
    "pass", None, True)
run("coderadar_update_signature[core,dry]", mcp._update_signature, graph, core_id,
    "def _ensure_graph(path: str)", False, True)
run("coderadar_rename[core,dry]", mcp._rename, graph, core_id,
    "_ensure_graph_renamed", True)
run("coderadar_create_entity[demo,dry]", mcp._create_entity, graph,
    any_file, "python", "function", "demo_review_helper", "return 42", None,
    "end", None, True)

# ── compute embeddings (slow, optional) ───────────────────────────────────
run("coderadar_compute_embeddings", mcp._compute_embeddings, graph)

# ── summary ───────────────────────────────────────────────────────────────
log("\n" + "=" * 70)
log("SUMMARY")
errors = 0
for name, r in results.items():
    log(f"  {r['status']:5s} {r['ms']:7d}ms  {name}")
    if r["status"] != "OK":
        errors += 1
sys.exit(1 if errors else 0)
