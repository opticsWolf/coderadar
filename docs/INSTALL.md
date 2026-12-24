# Installing CodeRadar

CodeRadar ships as a single native binary. There is no Python runtime
requirement, no virtualenv, and no interpreter on the `PATH` for any command —
including the MCP server.

The `coderadar-rs` Python wheel is the Rust shim for callers that need
`import coderadar`: it packages `rust/coderadar/python` and `coderadar._native`,
and its `coderadar` console script runs the same Rust CLI in-process. The
reference package under `py_agent/` is kept in the repository for the
differential harnesses and legacy tests; it is not part of a wheel.

## Quick start

```bash
cargo install --path rust/coderadar          # debug-free release build
coderadar --version                          # coderadar 0.20.1 (spec v3.6)
cd /path/to/project
coderadar init
coderadar status --format json
```

`coderadar init` writes `.coderadar/cache/graph.bin`, a disposable projection
cache keyed by a BLAKE3 `coderadar.cache.v1` fingerprint of the canonical
configuration. The graph itself is rebuilt from Git/worktree state; there is no
`.coderadar/store/coderadar.db` runtime database. Everything after that
(`query`, `node`, `traverse`, `smells`, `mutation`, `as-of`, …) reads the
projection cache (or rebuilds it), and `coderadar mcp serve` serves it over
stdio. New file-state, cache-content, watch and mutation hashes use BLAKE3
(`coderadar.file.v1`); the legacy SHA-256 `CachedFile.digest` / history
source-ref contract is preserved.

Legacy `[database] path` settings are accepted with a deprecation warning and
mapped to the cache/runtime instead of being opened as a database. An old
`.coderadar/store/coderadar.db` is never opened by the runtime; see
[Annotation migration](#annotation-migration) below.

## Prebuilt binaries

Tagged releases attach standalone binaries (`coderadar-linux-x86_64`,
`coderadar-windows-x86_64.exe`, `coderadar-macos-aarch64`), each with a
`SHA256SUMS.txt`:

```bash
sha256sum -c SHA256SUMS.txt
coderadar --version        # coderadar 0.20.1 (spec v3.6)
```

macOS artifacts are **experimental** and binary-only: the same crate's PyO3
cdylib cannot link on macOS, so only the `coderadar` binary target is built
there and it is not covered by the Rust test leg. The Python wheel remains the
supported macOS delivery.

## Build matrix

| Target | Build | Runtime requirements |
|---|---|---|
| Windows x86_64 (MSVC) | `cargo build --release -p coderadar` | MSVC C runtime (`vcruntime140.dll`; ONNX Runtime is fetched/copied by `ort` at build time) |
| Linux x86_64 (glibc ≥ 2.28) | same | `libgcc`, `libm`, `libpthread`, `libdl` (standard) |
| macOS 12+ (arm64/x64) | same | CoreFoundation/Accelerate (system) |

Notes:

- **Embeddings use `embroider 0.17.1` + `ort 2.0.0-rc.13`.** CodeRadar
  links the client-only OKFgraph crate and the local ONNX embedding stack.
  History is read through `gix` and the live graph cache uses `postcard`.
  The optional `--features core_indexer/dynamic-ort` build loads an external
  ONNX Runtime from `ORT_DYLIB_PATH`.
- **No Python.** The release binary contains no `python3xx.dll` reference; the
  Python package remains available as a facade for existing callers, but it is
  not part of this install path.
- The artifact is `target/release/coderadar` (`coderadar.exe` on Windows).
  Older builds used `coderadar-rs`; both names are accepted by the in-repo
  harnesses during the transition.

## First run and embeddings

`init` indexes source code and, when requested, computes embeddings for
indexable entities. The one pinned model is `google/embeddinggemma-2`
(`512` dimensions, `int8` precision on `cpu`; CUDA `fp16` only when explicitly
configured). `[embedding]` and the legacy `[okfgraph.embedding]` section merge
field by field with `[embedding]` winning conflicts. `precision = "auto"` and
`fp32` are refused rather than silently downgraded.

- Preprocessing version is `pp2`; dedup keys are
  `{model}#pp2#{BLAKE3("coderadar.embed_body.v1", embed_text)}`.
- The model artifact is loaded through `embroider`/`ort`. `CODERADAR_MODEL_CACHE`
  or `HF_HOME` can name the cache directory.
- No network and no model artifact? Set
  `CODERADAR_DETERMINISTIC_EMBEDDINGS=1` to use deterministic hashing vectors
  (explicit opt-in; they are not Python/model-compatible), or index without
  embeddings.
- Vector persistence defaults to the OKFgraph owner
  (`embedding.store = "okfgraph"`). `embedding.store = "local"` writes a
  disposable BLAKE3-keyed `.coderadar/cache/vectors.bin`; a dimension/model pin
  mismatch is refused, and a corrupt cache file is discarded as absent.
- Deterministic contract metadata lives in
  `tests/fixtures/okf/embeddings/hash_contract.json`; see
  `rust/golden/embedding_parity.json`. Real-model vectors are opt-in and never
  require a Python ML runtime.

### Embedding contract check

`rust/reference-env.txt` records the deterministic runtime contract
(`embroider 0.17.1` / `ort 2.0.0-rc.13`, Gemma-2, `pp2`, BLAKE3 hashes).
Verification is explicit and dependency-free:

```bash
# verify the deterministic contract against the fixture and golden
python rust/embedding_parity.py --check

# refresh the deterministic contract metadata
python rust/embedding_parity.py

# the Rust side of the contract
cargo test -p core_indexer embedding
```

No FP32 fallback exists; mismatched model, dimension, or precision pins
fail loudly.

## Language server support

`[resolution.lsp]` is verified against live servers on each platform. The
tested matrix (`core_indexer/src/lsp.rs`, `core_indexer/tests/live_lsp.rs`):

| Server | Version verified | Default config key / command |
|---|---|---|
| Pyright language server | 1.1.414 | `python` → `pyright-langserver --stdio` |
| rust-analyzer | 1.100.0 | `rust` → `rust-analyzer` |
| TypeScript Language Server + TypeScript | 6.1.0 + 6.0.3 | `typescript` → `typescript-language-server --stdio` |
| `clangd` | 22.1.1 | `c` / `cpp` → `clangd` |
| `gopls` | 0.25.0 (Go 1.27.5) | `go` → `gopls` |

`servers = { ... }` in `.coderadar.toml` replaces the built-in default map, so
`coderadar lsp status` shows only the configured keys when a project config
sets `servers`. With no project override, `coderadar lsp status` lists
`c`, `cpp`, `go`, `python`, `rust` and `typescript`.

### LSP status, doctor and aliases

`coderadar lsp status` never starts a server. It probes each configured
command on `PATH` and reports availability, `install_hint` when missing,
`active_servers`, `last_error`, and (when clangd is configured) the resolved
`compile_database` or its warning and build hint. `coderadar lsp status` and
`coderadar lsp doctor` print human-readable text by default (install hints
appear directly beneath missing servers); pass `--format json` for the full
payload. `lsp doctor` additionally probes versions for available binaries. The
same structured payload (including `available` and `install_hint`) is exposed
through MCP `coderadar_lsp_status` and Python `coderadar.lsp_status()`.
`lsp definition` and `lsp override` accept config keys or aliases (`py`, `rs`,
`ts`, `tsx`, `js`, `jsx`, `c++`, `cxx`) and infer from the file extension when
`language` is blank; override rows fall back to the row's `file` extension. A
crashed server is respawned once on transport failure; idle eviction and typed
`Project` shutdown terminate the whole process tree.

### Declarative language plugins

Languages beyond the built-ins can be added without recompiling by
configuration only. A plugin is TOML data (no dynamic libraries, WASM or
code loading):

```toml
[resolution.lsp.plugins.zig]
command = "zls"
extensions = ["zig"]
language_id = "zig"
aliases = ["z"]                  # CLI/MCP/API aliases
root_markers = ["build.zig"]     # nearest ancestor root, else project root
initialization_options = { enableBuild = true }
settings = { zig = { enable_build_on_save = true } }
install_hint = "install zls"     # string or OS table: windows/macos/linux/default
timeout_ms = 20000               # optional per-plugin request/warming override
# command = "zls --data {workspace_cache_dir} --root {workspace_root}"
# language_ids = { zig = "zig" } # optional per-extension languageId
# enabled = false                # disable a built-in or plugin
```

The same fields may live in `lsp.d/<plugin-id>.toml` under the project root
(the filename stem is the plugin id); `lsp.d/*.toml` files load in
lexicographic order. Overlay precedence, per field for the same id, is:
built-in default specs → legacy `[resolution.lsp].servers` (command only;
unknown keys create minimal command plugins) → `lsp.d/*.toml` → inline
`[resolution.lsp.plugins.<id>]`. Reusing a built-in id such as `python`
overrides it; a new id adds a language. `lsp status` lists each active plugin
with its `origin` (`built-in`, `servers`, `lsp.d` or `inline`), command,
extensions, aliases, language IDs, root markers, effective `timeout_ms`,
`available`, missing-only `install_hint`, plus a `diagnostics` array when two
ids claim the same extension or normalized alias. Disabled plugins are omitted
from status and routing. `initialization_options` are sent in `initialize`;
`settings` answer matching `workspace/configuration` sections.
`install_hint` may be a string or a table keyed by `windows`, `macos`, `linux`
and `default`; built-ins ship install commands for Python, Rust,
TypeScript/JS, Go and C/C++.

Active plugin commands expand `{workspace_root}` (the canonical project root)
and `{workspace_cache_dir}` (a deterministic writable directory under the OS
cache root keyed by a hash of the canonical workspace path, outside the
repository; created before spawn when referenced). Use these for servers such
as `jdtls` that need per-workspace metadata (`jdtls -data
{workspace_cache_dir}`) without a Rust-side hook. Per-plugin `timeout_ms`
overrides the global `[resolution.lsp].timeout_ms` for both per-request
timeouts and the derived warming budget (`max(timeout_ms * 4, 10_000 ms)`),
letting slow-starting servers load without slowing fast ones.

Declarative fields cover commands and routing; built-in Rust hooks (such as
clangd compile-database discovery) remain internal. An on-demand server
installer (`coderadar lsp install`) is intentionally deferred — CodeRadar
performs no automatic downloads.

### Go prerequisites

`go` defaults to `gopls`. The live fixture (`go.mod`, two packages, function
and interface-method calls) was verified with `gopls` 0.25.0 and Go 1.27.5:

```bash
go version
go install golang.org/x/tools/gopls@latest
gopls version
coderadar lsp status --format json
```

Ensure `$(go env GOPATH)/bin` is on `PATH`. The live test covers cross-package
and interface-method definitions plus a low-confidence call-edge override.
`gopls` uses `gopls version` rather than `--version`, which `lsp doctor`
handles. `GOFLAGS`, `GOWORK` and per-module toolchain settings may affect
cold load time; use the per-plugin `timeout_ms` override for large modules.

### TypeScript / JavaScript prerequisites

`typescript-language-server` 6.1.0 requires Node.js 22.22.2 or newer and a
TypeScript 6 installation (TypeScript 7 is not compatible with it). Verified
with Node.js 25.2.1 / npm 11.6.2:

```bash
node --version
npm --version
npm install -g typescript-language-server@6.1.0 typescript@6.0.3
typescript-language-server --version
tsc --version
```

TypeScript projects normally also have `typescript` in their local
`node_modules`; the server prefers that workspace installation and falls back
to the globally installed one. The fixture covers `.ts`, `.tsx`, `.js` and
`.jsx` definitions, mixed JS/TS projects and low-confidence call-edge
overrides. JavaScript and JSX files use the built-in `typescript` server by
default; an explicit `javascript = "..."` entry under
`[resolution.lsp].servers` (or an explicit `javascript` plugin spec) routes
them to a different server. The server resolves per-file `tsconfig.json` settings under
the workspace root; for monorepos open the root that owns the relevant
`tsconfig`/project references, or open a package directory separately if it
needs its own server root.

### C / C++ prerequisites and compile databases

`c` and `cpp` both default to `clangd` and share one server process because
the pool is keyed by `(workspace, resolved command)`. Verified with
`clangd` 22.1.1 (installed on the live CI matrix with
`python -m pip install clangd==22.1.1`):

```bash
python -m pip install clangd==22.1.1
clangd --version
coderadar lsp status --format json
```

CodeRadar resolves a `compile_commands.json` in this deterministic order:

1. an explicit `--compile-commands-dir` argument in the configured `clangd`
   command (for example `c = "clangd --compile-commands-dir=build"`),
2. workspace root,
3. `build/`,
4. `out/`,
5. the most recently modified `cmake-build-*/compile_commands.json`
   (lexicographic path order breaks equal mtimes).

When auto-discovered, the resolved directory is appended to the `clangd`
command as `--compile-commands-dir=<dir>` so `build/`, `out/` and
`cmake-build-*` databases are actually used. `lsp status` includes a
`compile_database` object with `path`, `directory`, `source`
(`explicit`/`workspace`/`build`/`out`/`cmake-build`) or a `warning` when none
is found; the warning carries a `hint` with
`cmake -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -B build` (or `meson setup build`)
and the text CLI prints it under the warning. Without a compile database,
`clangd` still reads a nearby
`compile_flags.txt` (for example `-std=c11`, `-I.`, or `-x` / `c` to force C
headers) or falls back to its defaults.

The live fixtures cover C and C++ cross-file definitions, low-confidence
edge overrides, a C++ method call, `compile_commands.json` and
`compile_flags.txt`, spaced/UTF-8 workspace paths, clangd cold startup within
the default 5000 ms timeout/retry budget, and process-tree shutdown on context
drop. `.h` headers route to the `cpp` config key/languageId by default and to
`c` when overridden; `clangd`'s compile database or `compile_flags.txt`
remains the authority for whether a shared header is parsed as C or C++
(generic fallback without flags parses headers as C++).

On Windows commands are run through `cmd.exe /D /S /C` because Rust's
`Command` cannot execute npm's `.cmd` shims directly. A hung server is killed
with its process tree (`taskkill /T /F`), bounded by
`[resolution.lsp].timeout_ms`. Other servers configured with commands under
`[resolution.lsp].servers` or a declarative plugin/`lsp.d/*.toml` work when
they speak standard LSP over stdio; no control flow is hard-coded per user
plugin. The TypeScript live test passes with `typescript-language-server`
6.1.0's initialization and notification traffic without extra project
settings; the minimal handler answers server-to-client requests with null
configuration items (or configured plugin `settings` sections) and
`{applied: false}` for `workspace/applyEdit` (also covered by the
deterministic fake-server handshake test).

## Configuration

`.coderadar.toml` in the project root (or any parent) is the single config
file. All sections are honoured by the binary: `[project]`, `[database]`
(legacy `path` accepted with a deprecation warning and mapped to the cache),
`[languages.*]`, `[resolution]`, `[resolution.lsp]`, `[embedding]`,
`[smells]`, `[excludes]`, `[retention]`, `[watch]`, `[git]`, `[pr.check]`,
and `[okfgraph]`.

```toml
[pr.check]
max_new_unresolved = 0          # allowed new unresolved call edges
allow_public_breaks = false     # true permits public API removals/signature changes
blast_radius_warn_threshold = 5.0  # fan-in threshold for edits without test changes; 0 disables
forbid_new_cycles = true        # new cross-module file cycles
mode = "warn"                   # "warn" (exit 0) or "fail" (gate CI like --strict)
```

`coderadar pr check` uses these rules against the semantic diff; `--strict`
promotes warnings to failures for that invocation. See `docs/CI.md` for GitHub
Actions/GitLab recipes linking `coderadar pr brief` sticky comments with
`coderadar pr check` gating.

Environment knobs that matter during install:

| Variable | Default | Purpose |
|---|---|---|
| `CODERADAR_DETERMINISTIC_EMBEDDINGS` | unset | `1` swaps the model for deterministic hashing vectors |
| `CODERADAR_MODEL_CACHE` / `HF_HOME` | unset | cache directory for the pinned Gemma-2 model artifact |
| `CODERADAR_INDEX_WAIT` | `25` | seconds a tool waits for a running index |
| `CODERADAR_INDEX_HEARTBEAT` | `5` | seconds between "still indexing" notices |
| `CODERADAR_PARENT_WATCHDOG` | `1` | `0` disables the MCP parent watchdog |
| `CODERADAR_ROOTS_TIMEOUT_MS` | `1000` | budget for the MCP `roots/list` probe |
| `CODERADAR_HANDSHAKE_TIMEOUT` | `60` | seconds before an idle MCP client is dropped |
| `CODERADAR_SESSION_ID` | UUIDv7 per process | `session_id` attached to OKFgraph provenance events |
| `CODERADAR_RATIONALE` | tool name | fallback `rationale` when a mutation does not supply one |
| `OKFGRAPH_TOKEN` | discovery token | bearer token used by OKFgraph's blocking HTTP client |
| `ORT_DYLIB_PATH` | unset | only for `--features core_indexer/dynamic-ort` builds |

### OKFgraph bridge (`[okfgraph]`)

The bridge is **off by default** in the generated template; without
`[okfgraph] enabled = true`, annotation/comment operations return an explicit
`OKF_UNAVAILABLE` error naming the remedy. When enabled, CodeRadar talks to an
OKFgraph 0.20.0 single-writer owner over `okf-ops/1` HTTP only (schema v12):
it never opens
or links `okfgraph.db`, and the dependency is built with
`default-features = false, features = ["client-blocking"]` (no `store`,
`lbug`, or `embed` features).

`coderadar init` writes a disabled template like this:

```toml
[okfgraph]
# Start the owner with `okf --db-path okfgraph.db serve`, then set enabled = true.
enabled = false
repo_id = "/absolute/project/root"   # canonical root with forward slashes
db_path = "okfgraph.db"              # relative to project root unless absolute
# url = "http://127.0.0.1:8765"      # optional explicit owner URL
# token_file = "okfgraph.db.serve.token"
```

`[embedding]` (with legacy `[okfgraph.embedding]` still merged) holds
CodeRadar's explicit pins for its own OKFgraph database
(`google/embeddinggemma-2`, dimension `512`, `precision = "int8"`,
`device = "cpu"`, `preprocess_version = 2`, `store = "okfgraph"`). These are
CodeRadar configuration, not assumptions about OKFgraph's generic defaults;
mismatched spaces are refused rather than silently falling back. The
`embedding.store` value `"local"` switches vector persistence to the disposable
`.coderadar/cache/vectors.bin`. Removed Phase 2 fallback flags are legacy
no-ops for old config files; there is no alternate runtime store.

Start the single-writer owner beside the project, then enable the bridge:

```bash
okf --db-path okfgraph.db serve
# set `enabled = true` in [okfgraph], then:
coderadar status --format json
```

When no live owner is reachable, reads/writes that require OKFgraph return an
explicit `OKF_UNAVAILABLE` error naming the remedy (`okf --db-path <db> serve`).
Live code-index operations continue without blocking on OKFgraph: `search` and
`explore` attach batched annotation enrichment when available and otherwise
keep their rows with an `annotation_warning`. Annotations and comments are
served only through OKFgraph; there is no local SQLite fallback.

Mutations record provenance synchronously in one batched
`provenance_record_edit` call after each attempt. The result reports
`provenance`; if recording fails while the bridge is enabled, the applied
mutation result carries `provenance_warning` and `provenance_error` (the batch
remains inspectable). Each event uses UUIDv7 ids, `CODERADAR_SESSION_ID` (or a
generated per-process id), BLAKE3 `coderadar.file.v1` hashes, a unified diff,
`git:<HEAD>` (or `event:` / `git:unborn` when no commit exists) `based_on`, and
prepends an `external_edit` event in the same batch when a stale file hash is
detected.

### Annotation migration

`coderadar migrate annotations` imports a pre-exported `coderadar.annotations.v1`
JSON document into the OKFgraph owner (via `okf serve`) and verifies read-back
row counts, bodies, intervals and identities.

**Exporting from the previous v0.16 install (do this before upgrading):**

```bash
# In the old v0.16 install, with its legacy store loaded:
coderadar export-annotations --out annotations.json

# Optional but recommended: keep a backup copy of the legacy SQLite store
# (and its sidecars) before replacing the old install.
cp .coderadar/store/coderadar.db coderadar.db.v0.16.backup
```

Then, with OKFgraph 0.20.0 `okf serve` running for the project DB:

```bash
coderadar migrate annotations --export annotations.json --okfgraph okfgraph.db
# optional: --url URL --token-file PATH --repo-id ID --on-conflict skip|replace --format text|json
```

The runtime no longer opens legacy SQLite stores: passing a `.db` file (or any
non-JSON document) fails explicitly and leaves it untouched. Migration reads
`--export` in place; it never renames, moves or deletes the JSON source, and
never touches the old SQLite store. Keep your own backup of
`.coderadar/store/coderadar.db` if you want to retain it. There is no dual-read
mode anymore; cutover means importing the exported JSON and then reading
annotations back from OKFgraph.

## Verifying an install

```bash
python rust/cutover.py --verify      # reference CLI parity + command coverage (4/4)
python rust/smoke.py                 # release binary, clean dir, MCP handshake
python rust/cli_parity.py            # CLI contract vs. the Python reference
python rust/mcp_conformance.py       # 85 tools, 3 resources
python rust/import_surface.py --check
```

`rust/smoke.py` is the clean-machine check: it copies the golden fixture into
a fresh directory, runs `init`, `status`, `query` and an MCP `tools/list`
handshake using only the system `PATH`, and asserts the binary references no
Python DLL. `rust/cutover.py --verify` builds a small fixture store and compares
the reference CLI with the Rust binary without touching this repository's
indexed store.

The release workflow builds the facade wheel from `rust/coderadar` and checks
that the bundled skill and query-language assets are present in both the wheel
and the source distribution.

## Replacing an existing install (cutover)

The cutover is applied with explicit approval; this branch is the flip.
`rust/cutover.py` supports both a launcher and a direct binary install:

```bash
python rust/cutover.py --build --release --verify
python rust/cutover.py --release --install-binary ~/.local/bin
```

`--install-binary DIR` copies the actual release executable to
`DIR/coderadar` (`coderadar.exe` on Windows), records a sidecar marker with its
SHA-256, and verifies `--version`. `--install DIR` writes the small launcher
(`coderadar`, or `coderadar.cmd` on Windows) instead; on Windows a foreign
`coderadar.exe` that would shadow the `.cmd` is refused unless `--force`
backs it up to `coderadar.exe.pre-rust`. Install does not overwrite a file it
did not write without `--force`.

Before replacing an old Python/uv-tool install, remove it or let `--force`
replace it, then verify the shell resolves the new command:

```bash
uv tool uninstall coderadar-rs   # if the old PyPI CLI owned `coderadar`
python rust/cutover.py --release --install-binary ~/.local/bin
coderadar --version              # coderadar 0.20.1 (spec v3.6)
which coderadar                  # must be the new binary
```

The shadow comparison remains useful before any flip — it records every CLI
difference instead of failing, appends them to `rust/golden/shadow_log.jsonl`
(gitignored), and exits 0:

```bash
python rust/cli_parity.py --shadow
```

### Rollback

Remove the helper-installed artifact and restore the previous launcher if one
was backed up:

```bash
python rust/cutover.py --uninstall ~/.local/bin
```

`--uninstall` removes only launchers/binaries written or installed by this
helper, restores a backed-up `coderadar.exe.pre-rust`, and refuses foreign
files. If the prior install was the uv tool, reinstall it with
`uv tool install coderadar-rs` after removing the Rust installer. The Python
facade wheel can be rolled back independently with `pip install --force-reinstall`
of the previous release.

The `--verify` gate and `--shadow` mode do not edit the Python project or the
repository store. Python files are not patched by the flip.

## Uninstalling

Delete the binary (and, if you used `cargo install`, `cargo uninstall
coderadar`). If you installed with the helper, run
`python rust/cutover.py --uninstall DIR` first. Project data lives only in each repository's `.coderadar/`
directory; the model cache lives in the directories listed above.
