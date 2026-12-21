# [new_unresolved] New unresolved call `gone_fn` in `app.py::uses_gone` (1 call(s) unresolved; allowed 0)

Finding from `pr check` (warn): New unresolved call `gone_fn` in `app.py::uses_gone` (1 call(s) unresolved; allowed 0). Anchored to 1 target(s) across 1 file(s).

## Policy finding

- **Rule:** `new_unresolved` (warn)
- **Message:** New unresolved call `gone_fn` in `app.py::uses_gone` (1 call(s) unresolved; allowed 0)
- **Location:** `app.py:9:11`
- **Entity:** `app.py::uses_gone`

## Targets

| Entity | Kind | Location | Source |
|---|---|---|---|
| `app.py::uses_gone` | function | `app.py:8` | symbol |

## Recent changes

| Commit | Author | When | Message | Files |
|---|---|---|---|---|
| `fd09c8c6` | Carol | 2026-03-01T10:00:00.000000Z | polish | `app.py` |
| `c1735d6c` | Alice | 2026-01-01T10:00:00.000000Z | base | `app.py` |

## Ownership

| Author | Score | Lines | Commits | Entities |
|---|---:|---:|---:|---|
| Alice | 0.51 | 2 | 1 | `app.py::uses_gone` |

## Environment

- **Branch:** main
- **HEAD:** `fd09c8c667a3f6f01769098b8a8786c33b8cb0a4`
- **Worktree clean:** yes
- **Platform:** windows (x86_64)
- **LSP:** disabled (servers: c, cpp, go, python, rust, typescript)

## Related files

- `app.py`

---

# [public_api_break] Public API signature changed: `core.py::public_api` `public_api(value)` → `public_api(value, scale = 1)` at `core.py:1`

Finding from `pr check` (warn): Public API signature changed: `core.py::public_api` `public_api(value)` → `public_api(value, scale = 1)` at `core.py:1`. Anchored to 1 target(s) across 3 file(s).

## Policy finding

- **Rule:** `public_api_break` (warn)
- **Message:** Public API signature changed: `core.py::public_api` `public_api(value)` → `public_api(value, scale = 1)` at `core.py:1`
- **Location:** `core.py:1`
- **Entity:** `core.py::public_api`

## Targets

| Entity | Kind | Location | Source |
|---|---|---|---|
| `core.py::public_api` | function | `core.py:1` | symbol |

## Call-graph neighborhood

### Callers

| Entity | Depth | Confidence | Provenance | Location |
|---|---:|---:|---|---|
| `app.py::handler` | 1 | 0.85 | heuristic | `app.py:5` |
| `other.py::other_entry` | 1 | 0.85 | heuristic | `other.py:4` |
| `app.py::bridge` | 2 | 0.85 | heuristic | `app.py:11` |
| `other.py::call_handler` | 2 | 0.85 | heuristic | `other.py:7` |

## Recent changes

| Commit | Author | When | Message | Files |
|---|---|---|---|---|
| `fd09c8c6` | Carol | 2026-03-01T10:00:00.000000Z | polish | `core.py` |
| `1f56a237` | Bob | 2026-02-01T10:00:00.000000Z | feature | `core.py` |
| `c1735d6c` | Alice | 2026-01-01T10:00:00.000000Z | base | `core.py` |

## Ownership

| Author | Score | Lines | Commits | Entities |
|---|---:|---:|---:|---|
| Carol | 1.00 | 1 | 1 | `core.py::public_api` |
| Bob | 0.52 | 1 | 1 | `core.py::public_api` |

## Environment

- **Branch:** main
- **HEAD:** `fd09c8c667a3f6f01769098b8a8786c33b8cb0a4`
- **Worktree clean:** yes
- **Platform:** windows (x86_64)
- **LSP:** disabled (servers: c, cpp, go, python, rust, typescript)

## Related files

- `app.py`
- `core.py`
- `other.py`

> Truncated: 2 of 4 drafts shown.
