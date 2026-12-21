# Plan — LSP language expansion (TypeScript, C/C++)

Status: reviewed; decisions resolved. Phases 0–6 are implemented on branch
`dev_lsp` (base v0.19.0 `88df2e7`).

## 1. What exists today

### Configuration

`[resolution.lsp]` (`core_indexer/src/graph/config.rs`, parsed by
`core_indexer/src/config_activation.rs`):

```toml
[resolution.lsp]
enabled = false
result_ttl_s = 300
idle_timeout_s = 600
timeout_ms = 5000
override_threshold = 0.90
servers = { python = "pyright-langserver --stdio", rust = "rust-analyzer" }
```

Built-in default commands are:

| Key | Default command | Verified in docs |
|---|---|---|
| `python` | `pyright-langserver --stdio` | Pyright 1.1.414 |
| `rust` | `rust-analyzer` | rust-analyzer 1.100.0 |
| `typescript` | `typescript-language-server --stdio` | verified in Phase 2: `typescript-language-server` 6.1.0 + TypeScript 6.0.3 |
| `go` | `gopls` | built-in default and status/routing only; not live-verified |
| `c`, `cpp` | `clangd` | verified in Phase 3: `clangd` 22.1.1 |

`coderadar lsp status` reports the configured `servers` map (including `go`
when defaults are in effect). A project `[resolution.lsp].servers` table
replaces the defaults, so a config listing only Python/Rust omits Go,
TypeScript and C/C++. `docs/INSTALL.md` originally claimed the matrix lived in
`rust/lsp.rs`; Phase 2 corrected it to `core_indexer/src/lsp.rs` and
`core_indexer/tests/live_lsp.rs`.

The repo's own `.coderadar.toml` enables LSP with only `python` and `rust`.

### Rust implementation (`core_indexer/src/lsp.rs`)

- Persistent stdio LSP client, pure Rust, shell-expanded server commands
  (`cmd.exe /D /S /C` on Windows, `/bin/sh -c` elsewhere), `Content-Length`
  framing.
- One `ManagedServer` per `language:workspace`; spawned on first lookup,
  initialized with `initialize` + `initialized`, then `textDocument/didOpen`
  and `textDocument/didChange`, followed by `textDocument/definition`.
- Handles server-to-client requests minimally:
  - `workspace/configuration` → array of `null`s matching `items`
  - `workspace/applyEdit` → `{applied: false}`
  - anything else with an id → `null`
- Result cache keyed by
  `absolute_path:line:column:content_hash:command`, TTL `result_ttl_s`.
- Lazy idle eviction (`idle_timeout_s`) only when another definition runs.
- Timeout/retry: `timeout_ms` per request with an overall warming/transient
  budget of `max(timeout_ms * 4, 10_000 ms)`; retries null definitions while
  “warming” and retries `content modified` / timeout errors.
- Windows kills the process tree with `taskkill /T /F` on terminate.
- Output is raw LSP `Location` or `LocationLink` first hit; override target id
  is `file#line:column` (1-based).

### Resolution integration

- Live call resolution (`core_indexer/src/graph/resolve_calls.rs`) runs
  `apply_lsp_overrides` after call resolution. Candidate edges with confidence
  below `override_threshold` (0.90 default): internal heuristic calls (0.85)
  and unresolved calls (0.0); builtins/external are skipped.
  - Language is currently derived as `format!("{:?}", module.language).to_ascii_lowercase()`
    (works for `python`, `rust`; not a real extension/languageId mapping).
  - The lookup calls `override_edge`, then maps the LSP target back to a known
    entity id and records confidence 1.0 / provenance `lsp` / method `lsp`.
  - Server failures are best-effort (original edge stays; debug print only
    when `CODERADAR_LSP_DEBUG` is set).
- A second path (`core_indexer/src/resolve/orchestrator.rs::resolve_file`) also
  calls LSP, but derives the key from the file **extension** (`py`, `rs`,
  `ts`, `cpp`, …), which does not match the config keys (`python`, `rust`,
  `typescript`, `cpp`). That path cannot hit the default servers; it needs to
  share one routing helper.

### Front doors / instruments

- **CLI:** `coderadar lsp status`,
  `coderadar lsp definition LANGUAGE FILE LINE COL`,
  `coderadar lsp override LANGUAGE FILE LINE COL CONFIDENCE`.
- **MCP:** `coderadar_lsp_status`, `coderadar_lsp_definition`,
  `coderadar_lsp_override` (Rust-only helpers; 45-tool surface).
- **Python:** native `coderadar.lsp_status`, `lsp_definition(...)`,
  `lsp_override_edges(...)`; facade wrapper
  `coderadar.lsp.pool.LSPPool`; reference `py_agent/.../lsp/pool.py` is a
  non-functional skeleton.
- **Rust typed library API:** `core_indexer::api` has global LSP entry points;
  `coderadar::api::Project` has no typed LSP methods yet (LSP uses the
  process-global pool/config).

### Test / tooling reality

- Only unit tests in `core_indexer/src/lsp.rs`: default status, disabled
  override, `override_edges` argument validation.
- Python tests cover config default commands and skeleton dataclasses, not
  live LSP behavior.
- No checked-in live LSP fixture/tests; no CI job installs language servers.
- Local tools checked on this machine: `pyright-langserver` 1.1.414,
  `rust-analyzer` 1.100.0, Node 25.2.1/npm 11.6.2. **Missing:**
  `typescript-language-server`, `clangd`, `clang`.
- `CoreIndexer::lsp` uses `active_config()` and a process-global
  `OnceLock<Mutex<Pools>>`; the 0.19 per-project engine work did not scope the
  LSP pool yet (M4 deferred managed resources/teardown).

---

## 2. Gaps to close for TypeScript and C/C++ (and Python/Rust correctness)

| Area | Gap | Impact |
|---|---|---|
| Routing | Language key must be typed by hand; no extension/path → config key → LSP `languageId` mapping. `orchestrator.rs` uses file extension as config key. | TS/TSX/JS/JSX and C/C++ headers cannot be routed correctly; one existing resolution path is dead for all default servers. |
| TypeScript | `typescript` command exists, but `.tsx` sends `languageId: typescript` (not `typescriptreact`), JS/JSX are not routed, no tsconfig fixture or version verification. | TSX/JSX definitions can fail or behave differently; TS is unverified despite being in defaults. |
| C/C++ | No default `c`/`cpp` commands; no `clangd` install/fixture docs; no compile database story (`compile_commands.json`/`compile_flags.txt`); .h/.hh ambiguity unresolved. | C/C++ LSP not available out of the box. |
| Language IDs | One server process keyed by `language:workspace`; no sharing for C/C++ or TS/JS family; `languageId` is the config key rather than document kind. | Duplicate servers or wrong language mode for headers/JSX. |
| URI/path | `file_uri` does not percent-encode spaces/Unicode/`#`/`?`; `first_location` only understands `uri`/`range`, not `LocationLink` (`targetUri`/`targetSelectionRange`). | Definitions may fail on normal Windows paths or with servers returning LocationLink. |
| Document sync | `didOpen` only once; later `didChange` always uses version 2; no version increment tracking; no `didClose`; open docs accumulate in long-lived servers. | Stale document state, servers rejecting non-monotonic versions, memory growth. |
| Pool/cache isolation | Global `POOLS` mutex held across spawn and request; `active_config()` global; server key excludes command/config; cache entries never pruned except lookup; `status` reports config only, not binary availability/health/active servers. | One slow server blocks all projects/languages; config changes do not replace running server; no way to diagnose missing tools. |
| Lifecycle | Lazy idle eviction only on next definition; static pool teardown is best-effort, not tied to project/engine close; crashed server is not proactively respawned; errors are silent during indexing unless debug env. | Lingering children/heavy RSS, failed lookups after crash, hard-to-debug coverage loss. |
| Front doors | CLI/MCP `language` must be exact config key; no alias (`py`, `rs`, `ts`, `tsx`, `c++`) or inference from path; `lsp override` requires rows to already carry `language`; typed Rust `Project` has no LSP methods. | Awkward API for agents/services; MCP consumers cannot easily ask by file. |
| Tests/docs | No fake-server protocol tests, no live matrix tests, no CI coverage; `docs/INSTALL.md` points to missing `rust/lsp.rs`; `.coderadar.toml` carries stale “not yet read” wording around LSP. | Regressions and version drift are only found manually. |

---

## 3. Plan

### Phase 0 — Deterministic test harness (before behavior changes)

Implemented: `core_indexer/tests/fixtures/fake_lsp.py`, fake-server tests in
`core_indexer/src/lsp.rs`, opt-in live fixtures and tests in
`core_indexer/tests/fixtures/lsp_live/` and `core_indexer/tests/live_lsp.rs`,
and `.github/workflows/live-lsp.yml` (nightly, release tags, manual dispatch).
The Windows fake-server run exposed and fixed `cmd.exe /D /S /C` quoting:
`Command::arg` escaped embedded quotes with MSVC rules, so script/log paths
with spaces reached Python with literal quote characters; `shell_command` now
appends the command line raw after `/C`.

1. Add an in-repo **fake LSP server** fixture (tiny Python script or Rust test
   binary; no external tool required) that records traffic and can answer:
   `initialize`, `didOpen`/`didChange`/`didClose`, `definition` as both
   `Location` and `LocationLink`, warming-null-then-result, `content modified`
   transient error, timeout/hang, server-to-client `workspace/configuration`
   and `workspace/applyEdit`, and deliberate process crash.
2. Add Rust unit/integration tests around `core_indexer::lsp` using the fake
   server to pin framing, request/response ids, version increments, cache TTL,
   idle eviction, timeout/retry, crash recovery and child cleanup.
3. Run the deterministic fake-server suite on **Windows CI from Phase 0** (in
   addition to ubuntu/macos), exercising `cmd.exe /D /S /C` quoting, path/URI
   encoding and process-tree kill before C/C++ support lands.
4. Add **opt-in live tests** gated by env vars (e.g.
   `CODERADAR_LIVE_LSP_TESTS=1`, per-binary overrides) with small fixtures:
   Python pair, Rust Cargo project, TypeScript/JS/TSX project, C + C++ project.
   PR CI runs fake tests only; live tests run locally and in a **scheduled
   nightly plus pre-release/tag CI job** (never blocking PRs) with installed
   tools, reporting exact versions.

### Phase 1 — Shared language routing and explicit LSP context

Implemented: shared `resolve_route` table in `core_indexer/src/lsp.rs`
(config key + per-document `languageId` + command), explicit
`should_override_with`/`definition_with`/`override_edge_with`/
`override_edges_with` entry points, per-project `LspContext` owned by typed
`coderadar::api::Project` (`lsp_status`, `lsp_definition`; pool shutdown on
close/drop/project switch), `(workspace, resolved command)` server keys,
map-level + per-server locking, monotonic per-URI versions, LRU `didClose`
(cap 64), percent-encoded URIs, normalized `LocationLink` results and expired
cache pruning. Graph resolution (`resolve_calls` and the legacy orchestrator)
now both route by extension through the shared table with explicit config/root.

1. Introduce one routing table used by `resolve_calls`, the legacy
   orchestrator, CLI, MCP, Python and the typed Rust API:

   | File / CodeRadar language | Config key | LSP `languageId` |
   |---|---|---|
   | Python `.py`, `.pyi` | `python` | `python` |
   | Rust `.rs` | `rust` | `rust` |
   | TypeScript `.ts` | `typescript` | `typescript` |
   | TypeScript `.tsx` | `typescript` | `typescriptreact` |
   | JavaScript `.js`, `.mjs`, `.cjs` | `typescript` by default; optional explicit `javascript` key | `javascript` |
   | JavaScript `.jsx` | `typescript` by default; optional explicit `javascript` key | `javascriptreact` |
   | C `.c` | `c` | `c` |
   | C++ `.cpp`, `.cc`, `.cxx` | `cpp` | `cpp` |
   | C/C++ header `.h`, `.hh`, `.hpp`, `.hxx` | `clangd` + compile DB authority; fallback `cpp` (overridable) | per compile DB / resolved key; `c` `cpp` |

   - JS/JSX fall back to `typescript` by default so mixed JS/TS repos share one
     `typescript-language-server` process for cross-file resolution. Because
     the pool is command-keyed, an explicit `javascript` key pointing at the
     same command still shares that process, while a different server remains
     configurable.
   - `.h` language is left to `clangd` + `compile_commands.json` when present;
     without a compile database, default to `cpp` with config override. The
     `didOpen` notification still carries a concrete `languageId`
     (`cpp` fallback, or `c` if overridden); `clangd` treats
     `compile_commands.json` as authority when a matching translation unit
     exists.
   - Resolve aliases (`py`, `rs`, `ts`, `tsx`, `js`, `jsx`, `c++`, `cxx`) and
     accept an extension or file path when the caller omits a language. Add
     missing extension handling (`hh`, `hpp`, `hxx`, `mjs`, `cjs`).
2. Change server pool key from `language:workspace` to
   `workspace + resolved command` (shared server family), so TypeScript/JS and
   C/C++ sharing the same command reuse one server process while `didOpen`
   carries the per-document `languageId`.
3. Pass explicit `LspConfig` and root into LSP functions:
   `should_override_with(cfg, confidence)`, `definition_with(cfg, root, …)`,
   and preserve legacy default-config wrappers. Fix
   `ResolutionOrchestrator::apply_lsp_overrides` to use the shared router.
4. **Add typed LSP methods to `coderadar::api::Project` in Phase 1**
   (`status`, `definition`): the project owns its pool/context and shuts down
   its servers on close/drop; new callers should not build on the global API.
5. Split the pool lock as part of this refactor: a map-level lock for lookup
   plus per-server locking (or a channel/actor per server) so spawn and
   JSON-RPC I/O never hold the global map mutex.
6. Document sync stays simple: full-text `didChange` with a monotonic per-URI
   version counter, an LRU open-document cap, and `didClose` on file
   removal/eviction. Normalize `Location` and `LocationLink` results,
   percent-encode/decode file URIs and prune expired cache entries.

### Phase 2 — TypeScript support

Implemented: confirmed the built-in
`typescript = "typescript-language-server --stdio"` default and JS/JSX fallback;
expanded the checked-in fixture with `a.ts`, `b.ts`, `legacy.js`, `widget.jsx`
and `allowJs` in `tsconfig.json`; live tests now cover `.ts`, `.tsx`, `.js` and
`.jsx` definitions, mixed JS/TS projects, a low-confidence
`lsp_override_edges` row, and an explicit `javascript` override; added a
deterministic fake-server test for typescript-language-server's first-request
import-binding provisional result (the client retries that warming location);
documented Node/npm prerequisites and the verified versions in
`docs/INSTALL.md`; pinned the live workflow to `typescript@6.0.3` and
`typescript-language-server@6.1.0`. Server-to-client traffic was verified
against the minimal handler (the server needs no extra project settings; the
fake-server handshake test covers `workspace/configuration` and
`workspace/applyEdit` responses). Go status check: `go = "gopls"` is already
in built-in defaults and routing, and default `lsp status` lists it; this
repo's explicit `servers` map lists only Python/Rust, and `gopls`/`go` are not
installed on the local verification machine.

1. Add/confirm default `typescript = "typescript-language-server --stdio"`
   with JS/JSX fallback to that key; verify `.ts`, `.tsx`, `.js` and `.jsx`
   definitions from real positions and low-confidence call-edge overrides,
   including a mixed JS/TS project and an explicit `javascript` override.
2. Add a checked-in TS fixture with `tsconfig.json`, `a.ts`, `b.ts`, a `.tsx`
   component and JS/JSX files; live-test `definition` returns a location
   mapping back to the expected entity id.
3. Document prerequisites/versions in `docs/INSTALL.md` (Node/npm,
   `npm install -g typescript typescript-language-server`; exact verified
   versions), and note monorepo `tsconfig` behavior.
4. Verify `typescript-language-server` server-to-client requests
   (`workspace/configuration`) work with the current minimal handler; add
   explicit handling if it needs project settings.

### Phase 3 — C/C++ support

Implemented: added built-in `c = "clangd"` and `cpp = "clangd"` defaults (one
shared command-keyed process); deterministic compile-database discovery
(explicit `--compile-commands-dir` in the clangd command → workspace root →
`build/` → `out/` → newest `cmake-build-*/compile_commands.json` with path
tie-break) with auto-appended `--compile-commands-dir` for clangd and
`compile_database` path/source/warning reporting in `lsp status` (including
typed `Project`); fixtures cover C and C++ cross-file definitions, method
calls, low-confidence edge overrides, `compile_commands.json` and
`compile_flags.txt`, shared `.h` compile-DB/flags/no-DB behavior, spaced UTF-8
paths and process-tree shutdown; documented clangd 22.1.1 prerequisites,
compile DB/flags and `.h` authority in `docs/INSTALL.md`; live workflow pins
`clangd==22.1.1`. `clangd` cold startup and cross-file background-index
definition fit the default 5000 ms timeout/retry budget in the live fixture.

1. Add default config keys:
   `c = "clangd"`, `cpp = "clangd"` (shared process via command-keyed pool).
2. Compile-database discovery: auto-discover standard/common layouts
   (workspace root, `build/`, `out/`, `cmake-build-*`) and let an explicit
   `--compile-commands-dir` / configured argument take precedence. Use a
   deterministic tie-break so `lsp status` and tests are predictable:
   explicit config → workspace root → `build/` → `out/` → most recently
   modified `compile_commands.json` under `cmake-build-*` (fixed order on
   equal mtimes). Have `lsp status` report which compile database was resolved
   or warn when none is found.
3. Add a small C/C++ fixture with a `compile_flags.txt`/`compile_commands.json`
   that resolves a C function call and a C++ method call across files; assert
   `definition` and graph-edge override. Include a shared `.h` case to prove
   `clangd` + compile DB picks the right language and the no-DB fallback
   behaves as configured.
4. Verify clangd startup/background indexing fits the timeout/retry budget;
   document `compile_flags.txt` and clangd install prerequisites.
5. Verify Windows process-tree cleanup and UTF-8/spaced paths with clangd.

### Phase 4 — Robustness, front doors and docs

Implemented: pure `lsp status` now includes `active_servers` and `last_error`
(plus the compile database); added CLI `coderadar lsp doctor` probing each
configured binary's availability/version; crash-once respawn on transport
failure with fake-server coverage; alias/extension inference verified across
routing and override rows (front-door schemas unchanged to preserve 45-tool
parity); updated `README.md`, `docs/ARCHITECTURE.md`, `docs/QUICKREF.md`,
`docs/INSTALL.md` and `.coderadar.toml` wording and matrix.

1. `status` reports configured servers plus binary availability/version (or
   add `lsp doctor`), resolved compile database, active server count and last
   error; keep `status` pure when disabled.
2. CLI/MCP/Python accept aliases/extension inference; add `language` fallback
   from `file` in `lsp_override` rows; consider optional `language` in MCP
   `coderadar_lsp_definition` while preserving current required field.
3. Finish lifecycle hardening on the per-project pool introduced in Phase 1:
   crash respawn once, idle eviction, cleanup through the lifecycle seam, and
   alignment with the remaining deferred M4 resource work.
4. Update `README.md`, `docs/ARCHITECTURE.md`, `docs/QUICKREF.md`,
   `docs/INSTALL.md` and `.coderadar.toml` wording; fix the missing
   `rust/lsp.rs` reference and record the verified matrix for Python, Rust,
   TypeScript and C/C++.

### Phase 5 — Declarative LSP plugin registry (languages beyond the defaults)

Implemented: `LspRegistry` builds from `builtin_plugin_specs()` plus user
overlays; config activation parses `[resolution.lsp.plugins.*]` and
`lsp.d/*.toml` sidecars (lexicographic, inline wins per field) and includes
plugins in normalized config JSON/fingerprints; `resolve_route`/definition/
status/doctor read the registry; plugins support extension/alias routing,
per-extension `language_ids`, `root_markers` root selection,
`initialization_options`, `settings` for `workspace/configuration`, disabled
state and duplicate extension/alias diagnostics. Covered by fake-server
handshake/root-marker tests, sidecar precedence/fingerprint tests, Python
config mirror tests and a typed `Project` sidecar-plugin definition test. No
code loading or downloads; plugin authoring is documented in `INSTALL.md`
and on-demand server install remains deferred.

Goal: add Go, Java, C#, Ruby, PHP, Zig, Kotlin and other languages by
configuration without recompiling CodeRadar, while keeping the built-in
languages zero-config. No dynamic libraries (`.so`/`.dll`), WASM, or bundled
language-server binaries.

#### Layer model

1. **Optional external binaries (already true).** CodeRadar does not bundle
   language servers. A missing or disabled server simply skips LSP overrides
   for that language; `lsp status` reports the configured surface.
2. **Declarative TOML plugins (this phase).** A plugin is data (command,
   extensions, language IDs, aliases, root markers, initialization options).
   Built-in defaults are preloaded as plugin specs in the same registry.
3. **On-demand package manager (deferred, not part of Phase 5).** A future
   `coderadar lsp install <lang>` could download an optional server binary into
   a local cache with explicit version pinning. The core binary stays small and
   Phase 5 performs no automatic downloads.

#### Unified registry and schema

The shared routing table from Phase 1 becomes data-driven: `resolve_route` and
`lsp status` read from one registry assembled at config activation instead of
hardcoded `match` arms.

- Built-in defaults are pre-loaded plugin specs (not a separate code path):
  `python`, `rust`, `typescript`/JavaScript family, `go`, and `c`/`cpp`
  (`clangd` with compile-database hook). They keep all current extension
  aliases, per-document `languageId`s, JS/JSX fallback to `typescript` unless
  an explicit `javascript` spec exists, `.h` compile-db authority/fallback,
  command-keyed process sharing and existing route compatibility.
- Public plugin schema (inline in `.coderadar.toml`):

  ```toml
  [resolution.lsp.plugins.zig]
  command = "zls"
  extensions = ["zig"]
  language_id = "zig"
  aliases = ["z"]                  # optional CLI/MCP/API aliases
  root_markers = ["build.zig"]     # optional nearest-root discovery markers
  initialization_options = {}      # forwarded as initialize.initializationOptions
  # enabled = true                 # optional; false disables a built-in/plugin
  # language_ids = { zig = "zig" } # optional per-extension languageId overrides
  ```

- Sidecar plugins use the same fields under `lsp.d/<plugin-id>.toml` (the
  filename stem is the plugin id), selected from the project root.
- Overlay order (later wins, per field for the same id):
  1. built-in default specs
  2. legacy `[resolution.lsp].servers` command overrides (command-only;
     unknown keys create minimal command plugins so current configs keep
     working)
  3. `lsp.d/*.toml` sorted lexicographically by filename
  4. inline `[resolution.lsp.plugins.<id>]` in `.coderadar.toml`
- Reusing an id overrides a built-in (for example `python` pointing at
  `basedpyright`); a new id adds a language. Two different ids claiming the
  same extension/normalized alias are configuration diagnostics reported by
  activation and `lsp status`, not silently resolved.
- Built-in Rust hooks stay internal and attach only to built-in specs where
  declarative fields are insufficient (`clangd`'s compile-database discovery
  and argument injection; a future `jdtls` data-directory hook if Java is
  added). User plugins are declarative only—no code loading.
- `root_markers` select the nearest ancestor at/under the project root
  containing a marker (falling back to the project root);
  `initialization_options` merge into `initialize`; an optional `settings` map
  may answer matching `workspace/configuration` sections. The pool key remains
  `(canonical workspace, resolved command)`.
- Include plugin entries and sidecar files in the normalized effective config,
  cache fingerprint/config-change detection, Python Pydantic config mirror,
  schema validation and `coderadar analyze` unknown-key diagnostics.
  `lsp status` reports each plugin's id, origin (`built-in`, `servers`,
  `lsp.d`, inline), command, extensions/aliases, root markers and validation
  diagnostics; `lsp doctor` (Phase 4) carries the same details.
- Deterministic fake-server integration tests add a Zig-like plugin without
  recompiling: verify extension/alias routing, per-document `languageId`,
  `root_markers`, `initializationOptions`, sidecar/inline/`servers`
  precedence, duplicate-extension diagnostics, disabled plugins and unchanged
  built-ins. Document plugin authoring and mark package-manager installation
  as deferred.

---

### Phase 6 — Go verification, plugin ergonomics and install guidance

Implemented: `install_hint` (string or OS-keyed map) on built-in and custom
plugins with status/doctor rows carrying `available` and a missing-only
`install_hint`; plugin `timeout_ms` overrides the global timeout/warming
budget; plugin commands expand `{workspace_root}` and `{workspace_cache_dir}`
(deterministic OS-cache path keyed by workspace hash); CLI text output prints
install hints under missing servers, compile-database `hint`
(`cmake -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -B build` / `meson setup build`),
and Go (`gopls` 0.25.0 / Go 1.27.5) fixture, live test and CI install; docs
record prerequisites and verified versions.

Goal: close the Go verification loop and make third-party / heavy language
servers declarative without adding language-specific Rust code.

1. **Go (`gopls`) verification and CI.**
   - Add a minimal Go fixture (`go.mod`, two packages, function and interface
     method calls) under `core_indexer/tests/fixtures/lsp_live/go/`.
   - Add an opt-in live test (`CODERADAR_LIVE_LSP_GO_COMMAND`) covering
     `definition` and low-confidence edge override, using the existing cold-load
     warming budget.
   - Install Go + `gopls` (`go install golang.org/x/tools/gopls@latest`) in the
     scheduled/pre-release live workflow on Linux and Windows, log
     `gopls version`, and update the documented verified matrix and
     prerequisites (`docs/INSTALL.md`).
2. **Declarative plugin seams for heavy servers (for example `jdtls`).**
   - Expand `{workspace_root}` and `{workspace_cache_dir}` placeholders in
     plugin commands/args. `{workspace_cache_dir}` is a deterministic writable
     directory under the OS cache root keyed by a hash of the canonical
     workspace path, created before spawn when referenced; never inside the
     repository.
   - Add optional per-plugin `timeout_ms` overriding the global
     `[resolution.lsp].timeout_ms` for both request timeout and the derived
     warming/transient budget (`max(timeout_ms * 4, 10_000 ms)`). Built-ins keep
     inheriting the global value when unset.
   - Keep these generic/declarative; no `jdtls`-specific hook or live
     `language/status` handling in this phase.
3. **Install hints and lightweight diagnostics.**
   - Add optional `install_hint` to the plugin schema as either a string or an
     OS-keyed table (`windows`, `macos`, `linux`, `default`), with hints on all
     built-in defaults (Python, Rust, TypeScript/JS, C/C++, Go) and overridable
     by inline/sidecar plugins.
   - Resolve OS hints with `cfg!(target_os = ...)` (no network or automatic
     downloads). Keep binary availability probing PATH-only and side-effect
     free.
   - Include `available` and `install_hint` (populated only when unavailable)
     in structured `lsp status`/`lsp doctor` rows so CLI, MCP and Python
     callers receive the same payload. Human-readable CLI status/doctor output
     prints the hint directly under each missing server; `--format json`
     remains the full JSON.
   - When `clangd` is configured but no compile database is discovered, add
     and print a compile-database hint (`cmake -DCMAKE_EXPORT_COMPILE_COMMANDS=ON
     -B build` / `meson setup build`) alongside the existing warning.
   - Update Python/Rust config mirrors, tests (OS-hint selection, missing vs
     available hints, timeout override, placeholder expansion, CLI text) and
     docs (`INSTALL.md`, `QUICKREF.md`, `README.md`, plan).

---

## 4. Acceptance / verification matrix

| Language | Tool pin | Fixture check | Edge override | PR CI | Live CI |
|---|---|---|---|---|---|
| Python | Pyright 1.1.414 | CLI/MCP `lsp definition` on pair | low-confidence call → LSP target | fake-server tests | nightly + pre-release |
| Rust | rust-analyzer 1.100.0 | Cargo fixture definition | low-confidence call → LSP target | fake-server tests | nightly + pre-release |
| TypeScript | `typescript-language-server` 6.1.0 + TypeScript 6.0.3 (Node.js 22.22.2+) | `.ts`, `.tsx`, `.js`, `.jsx` definitions, mixed JS/TS and explicit `javascript` override | low-confidence call → LSP target | fake-server tests (incl. provisional import retry) | nightly + pre-release |
| Go | `gopls` 0.25.0 (Go 1.27.5) | `go` status + routing, `go.mod` fixture with cross-package and interface-method calls | call → definition | fake-server + routing/status tests | nightly + pre-release |
| C | clangd 22.1.1 | `compile_commands.json` C fixture + override | call → definition | fake-server tests | nightly + pre-release |
| C++ | clangd 22.1.1 (shared with C) | class method + `compile_flags.txt` fixture | call → definition | fake-server tests | nightly + pre-release |
| Shared `.h` | clangd 22.1.1 | compile DB / compile flags / no-DB branch selection; no-DB route fallback in fake tests | — | routing/languageId tests | nightly + pre-release |

Plugin registry acceptance (Phase 5): a Zig-like plugin added through
`.coderadar.toml` or `lsp.d/*.toml` routes definitions and appears in
`lsp status` without recompiling; built-in and legacy `servers` behavior is
unchanged; duplicate extension/alias diagnostics are reported; no dynamic
libraries or automatic downloads are involved.

Exit criteria:

- Fake-server protocol suite runs in normal PR CI on all platforms including
  Windows; no live tool downloads required and PRs are never blocked on live
  tools.
- Opt-in live suite passes for all four language groups on Windows (ubuntu/mac
  where tools exist) in the scheduled nightly and pre-release/tag jobs, with
  versions reported.
- Typed `coderadar::api::Project` exposes status and definition, with pool
  shutdown on close/drop; legacy surfaces remain compatible.
- Existing Python/Rust behavior and 45-tool/CLI parity unchanged.
- `cargo fmt --check`, clippy, workspace tests, Python tests, CLI parity, MCP
  conformance and surface/cutover gates stay green.
- Docs accurately describe supported tools, prerequisites, config keys,
  compile-database discovery and deferred per-engine lifecycle work.
- Declarative LSP plugins (Phase 5) add or patch languages via TOML or
  `lsp.d/*.toml` without recompilation; built-in defaults remain preloaded
  specs; user plugins never load code; on-demand server installation remains
  deferred.

## 5. Resolved decisions

1. **`javascript`/`javascriptreact`:** fall back to `typescript` by default,
   with an optional explicit override key. Keep per-document `languageId`
   accurate (`javascript`, `javascriptreact`, `typescript`,
   `typescriptreact`); command-keyed pooling lets same-command overrides share
   a process while allowing a different server.
2. **`.h` routing with both C and C++:** `clangd` + compile database is the
   authority for a shared `clangd` process. With no compile database, fall
   back to `cpp`, overridable via config.
3. **Typed `coderadar::api::Project` LSP methods:** add in Phase 1, alongside
   explicit `LspConfig`/root context, so lifecycle ownership and shutdown are
   enforced and new callers do not depend on the global API.
4. **Live LSP tests:** opt-in local runs plus scheduled nightly and
   pre-release/tag CI, never blocking PRs; PR CI relies on the Phase 0 fake
   stdio server. Report exact tool versions.
5. **clangd compile database:** auto-discover standard paths (workspace root,
   `build/`, `out/`, `cmake-build-*`), with explicit
   `--compile-commands-dir` config taking precedence and deterministic
   tie-breaking (`workspace root → build/ → out/ → most recently modified
   compile_commands.json under cmake-build-*`); `lsp status` reports the
   resolved database or warns when none is found.
6. **LSP plugin model:** declarative TOML only (`[resolution.lsp.plugins.<id>]`
   and `lsp.d/<id>.toml`). Built-in defaults are preloaded as plugin specs in
   one registry; legacy `servers` remains a command-only overlay. Small Rust
   hooks stay only for built-in servers with workspace quirks (starting with
   clangd compile-DB discovery). No `.so`/`.dll`/WASM or plugin code loading;
   an on-demand server installer is a deferred optional layer.
7. **Go status:** `go = "gopls"` is a built-in default and routes `.go`
   files; `lsp status` reports it when no project `servers` override replaces
   the defaults. Phase 6 adds the live fixture/test and CI `gopls` install
   (verified locally with `gopls` 0.25.0 / Go 1.27.5).

## 6. Adopted scope adjustments

- **Pool lock split pulled forward to Phase 1:** replace the global `POOLS`
  mutex held across spawn/JSON-RPC I/O with a map-level lock plus per-server
  lock (or channel/actor) as part of the Phase 1 refactor.
- **Simple document sync:** full-text `didChange`, monotonic per-URI version
  counter, LRU open-document cap sending `didClose`, rather than incremental
  sync.
- **Phase 0 fake-server tests on Windows CI:** exercise `cmd.exe /D /S /C`
  quoting, path/URI encoding and process-tree kill from the start.
- **Data-driven routing deferred to Phase 5:** Phase 1 shipped a
  behavior-complete shared routing table as hardcoded Rust; Phase 5 converts
  it into the built-in plugin registry without changing existing route
  behavior or tests.
- **TypeScript server warming quirk:** `typescript-language-server` 6.1.0 can
  return the import binding in the source file before tsserver finishes
  loading. The client recognizes that same-file import result during initial
  warming and retries within the existing timeout budget (fake-server tested).
- **clangd header authority:** `.h` routing still uses the `cpp` config
  key/languageId by default and `c` when overridden, but `clangd` 22.1.1's
  generic header fallback parses `.h` as C++ even when `languageId` is `c`.
  Compile commands (`-x c` in `compile_commands.json`) and `compile_flags.txt`
  are the parse-language authority; CodeRadar's own header route/languageId
  fallback remains covered by deterministic fake-server and routing tests.
