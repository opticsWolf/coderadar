# OKF Migration Phase 0 Fixtures

Checked-in, deterministic inputs for the OKFgraph migration Phase 0 (see
`docs/okf-migration-plan.md` §6 and `docs/okf-phase0-baseline.md`). No
`.coderadar` stores, model binaries/caches, databases, or generated vectors
belong here.

## Layout

| Path | Contents |
|---|---|
| `history/manifest.json`, `history/files/` | Plain source snapshots + deterministic Git operation manifest. Nested `.git` dirs cannot be committed, so the builder materializes them. |
| `annotations/lint_cases.json` | Linter parity cases from `core_indexer/src/annotations.rs` / `tests/test_annotations.py` (canonical bodies, open counts, repairs, refusals). |
| `annotations/corpus.json` | Store behaviors: prefix scopes (`a.py`, `a.py::C`, `a.pyx`, `a.py/`), revisions/toggles, retired rows/sequence reuse, kind isolation, validation. |
| `annotations/export_v1.json` | Valid `coderadar.annotations.v1` export with multi-version chains, retired row, annotations + comments; imports with read-back verification and re-exports identical rows. |
| `embeddings/hash_contract.json` | BLAKE3 `derive_key` vectors for `coderadar.embed_body.v1`, `coderadar.file.v1`, `coderadar.cache.v1`; CodeRadar-config-owned explicit `google/embeddinggemma-2#pp2#{hex}` dedup keys. |
| `embeddings/coderadar_okfgraph_config.template.toml` | Phase 0 documentation template of explicit CodeRadar config values (`model`, `dimension`, `precision`, `device`) for its own OKFgraph DB; not wired into production. |
| `embeddings/gemma2_int8_cpu.manifest.json` | Pending opt-in capture manifest for CodeRadar-owned `google/embeddinggemma-2`, 512d, INT8 CPU; intentionally `vectors_file: null`. |

## History fixture coverage and commands

The `history/manifest.json` fixture materializes:

- `history_repo`: `main` and `feature` branches; annotated tag `v1.0` and
  lightweight tag `v1.1`; a `--no-ff` merge of `feature` into `main`; rename
  `app.py` → `pkg/app.py` at `c3`; added/deleted/modified files; symbol rename
  `old_symbol` → `new_symbol` between `c1`/`c2`; CRLF-preserved `legacy_crlf.py`;
  fixed identities/dates so commit SHAs are deterministic.
- `unborn_repo`: `git init -b main` with no commits (unborn HEAD) and an
  untracked `draft.py`.
- `plain_project`: a non-Git directory with `plain.py` and `README.md`.

The manifest's `expected` section pins the deterministic commit SHAs and
expected paths/symbols; rebuilds should match `commit_shas` exactly.

```sh
# Build into an ignored target directory (safe to repeat with --force):
python scripts/okf/build_history_fixtures.py --out target/okf-fixtures --force

# Inspect (optional):
cd target/okf-fixtures/history_repo
git log --oneline --decorate --graph --all
git show HEAD:legacy_crlf.py
cd ../unborn_repo && git rev-parse --verify HEAD || true

# Verify all fixtures (history + annotations + hashes) without model/network:
python scripts/okf/verify_okf_fixtures.py
```

Builder notes: all Git invocations isolate global/system config
(`GIT_CONFIG_GLOBAL=os.devnull`, `GIT_CONFIG_NOSYSTEM=1`), disable signing/hooks
config, use `core.autocrlf=false`/`core.eol=lf`, and apply manifest
`newline: crlf` conversion explicitly, so a Windows checkout with global
`core.autocrlf=true` still produces the same blobs.

## Annotation fixture verification

`scripts/okf/verify_okf_fixtures.py` validates fixture structure and export
invariants without needing the native extension. The full behavior check runs
through the built Rust `_core` extension:

```sh
PYTHONUTF8=1 PYTHONPATH="D:/User/Documents/Rust/coderadar/py_agent/src;D:/User/Documents/Rust/coderadar/.testdeps" \
  python -m pytest tests/test_okf_phase0_fixtures.py -q --no-header
```

`export_v1.json` rows intentionally carry `"branch": "main"` (the repository's
trunk branch when imported into a Git-backed store) so export → import →
re-export matches the fixture rows byte-for-byte aside from `exported_at`.

## BLAKE3 / embedding contract fixtures

`embeddings/hash_contract.json` uses the target contract from
`docs/okf-migration-plan.md` §4.3:

- **Ownership:** model/dimension/precision are explicit **CodeRadar
  configuration values for CodeRadar's own OKFgraph database** (template:
  `embeddings/coderadar_okfgraph_config.template.toml`, Phase 0 documentation
  only). They are not OKFgraph global defaults: OKFgraph keeps its generic
  defaults so other consumers can configure their own model/precision, and
  consumer-set pin/precision mismatches are refused rather than silently
  falling back.
- `coderadar.embed_body.v1` over embedded text → `blake3_hex`
  (32 bytes / 64 lowercase hex);
- dedup key `google/embeddinggemma-2#pp${PREPROCESS_VERSION}#${blake3_hex}`
  with CodeRadar-target `PREPROCESS_VERSION = 2` (production is still `1` +
  xxh3 until Phase 3; these fixtures must not be wired into production early);
- `coderadar.file.v1` over raw file bytes (including CRLF and binary bytes);
- `coderadar.cache.v1` over canonical config byte fixtures (Phase 2 must pin
  its canonical config encoding and update these fingerprints deliberately).

The expected digests were generated/verified with a real `blake3` crate
`Hasher::new_derive_key` and are checked by the dependency-free reference in
`scripts/okf/blake3_ref.py`. Do not replace the reference with a model or
network call.

```sh
python scripts/okf/verify_okf_fixtures.py
python scripts/okf/capture_gemma2_vectors.py --verify-fixture
```

Gemma-2 model vectors are intentionally not checked in. When a pinned
`google/embeddinggemma-2` 512d INT8 CPU runtime is available, capture a
candidate under the ignored `target/` directory with
`scripts/okf/capture_gemma2_vectors.py` (see its docstring and the manifest's
encoder protocol), review determinism/runtime pins, and only then decide
whether to commit a validated vector file and update the manifest. The
manifest records `owner: "coderadar"` and explicit config values, not an
assumption about OKFgraph global defaults.
