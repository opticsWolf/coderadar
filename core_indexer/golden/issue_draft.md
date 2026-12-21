# Investigate `public_api` in `core.py`:1

Symbol-anchored issue draft for `core.py::public_api` (function) at `core.py:1`. 2 caller(s), 0 callee(s); 3 recent change(s); 2 owner(s).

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
