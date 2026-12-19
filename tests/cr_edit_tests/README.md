# cr_edit_tests — dogfood playground

Demo files created **only** to exercise CodeRadar's mutating tools
(`coderadar_replace_body`, `coderadar_update_signature`, `coderadar_rename`,
`coderadar_create_entity`) during the self-review. Everything in here is
throwaway and safe to delete after the review.

- `demo_billing.py` — Python; deliberate tax/discount-order bug in `calculate_total`
- `demo_router.ts`   — TypeScript; deliberate last-match-wins bug in `Router::match`
- `demo_ledger.rs`   — Rust; deliberate refund-dropping bug in `total_cents`

Each file contains one bug intended to be fixed via `replace_body`, one
signature worth extending via `update_signature`, one name worth renaming,
and a small call chain so `callers`/`callees`/`affected` have edges to walk.

Harnesses (kept for reproduction of every finding in
[docs/dogfood-review-2026-09.md](../../docs/dogfood-review-2026-09.md)):

- `battery_readonly.py` — **manual**: drives the read-only MCP tools + dry-run mutations
  against a self-indexed checkout (the repo's gitignored store by default; override
  with `CODERADAR_DOGFOOD_ROOT` / `CODERADAR_DOGFOOD_STORE`); writes its log to the
  temp dir unless `CODERADAR_DOGFOOD_LOG` is set. No source file is written.
- `battery_mutation.py` — **self-contained / CI**: copies `demo_*` into a temp project
  at runtime, applies all four mutation tools with `dry_run=False`, checks on-disk
  results plus stale-hash and policy refusals, then deletes the temp tree; never
  modifies the working tree; writes a log to the temp dir.
- `battery_slop.py` — **self-contained / CI**: writes runtime-generated slop files
  into a temp project (with the log outside it), exercises the full option matrix
  (scaffolding/secrets, smells, dead code, clones), checks content, and deletes the
  temp tree.
- `mcp_stdio_probe.py` — real protocol test of `coderadar mcp serve`
  (initialize → tools/list → tools/call)
- `battery_round2.py` — round-2 sweep: ALL 22 CLI commands (flags + error
  paths) and ALL 22 MCP tools (happy + error paths) against the `r2proj`
  fixture below, plus new-surface checks; writes `battery_round2_output.txt`.
  **121/121 green at v0.9.0** (104/118 at v0.8.16 — the 14 reds became
  findings R2-1…R2-16 filed in
  [docs/road_to_v0.9.0.md](../../docs/road_to_v0.9.0.md), all closed since).
  Self-protecting harness: the rename round-trip snapshots/restores the
  fixture and re-analyzes (`fixture-restored-after-rename` guard); the C4
  synthetic uses the novel `(COMB, RUN)` pair so the parity probe keeps its
  +1; the external-callee anchor probes genuinely-external `makeStore →
  Store` (see the road §7 v0.8.21 entry for why).
- `r2proj/` — round-2 fixture (committed sources only; the harness
  git-inits it at runtime and removes `.git`/`.coderadar*` afterwards):
  re-export chain (`main.py` → `app/__init__` → `app/helpers.py`), internal
  edge (`main` → `run`), star-export `pkg/`, clone pair
  (`combine`/`combine_copy`), smelly `sprawling_report`, TS `store.ts`
  (incl. uncaptured `new Store()`), Rust `ledger.rs`, excludable `ignored/`

Re-run after resetting the demo files:

    .venv/Scripts/python tests/cr_edit_tests/battery_readonly.py
    .venv/Scripts/python tests/cr_edit_tests/battery_mutation.py
