# PR Brief: `c1735d6c826d4ee7aa8aff9c715ddcb70c31b885` → `HEAD`

- **Base tree:** `c1735d6c826d4ee7aa8aff9c715ddcb70c31b885` (merge-base)
- **Head:** `fd09c8c667a3f6f01769098b8a8786c33b8cb0a4`
- **Entities:** 3 added, 1 modified, 1 renamed, 1 removed
- **Public surface changes:** 6 · **High-impact symbols:** 2 · **Reviewers:** 3
- **Changed files:** 3

## High-impact symbols

| Score | Fan-in (LSP/other) | Entity | Kind | Location | Public |
|---:|---|---|---|---|---|
| 1.00 | 2 (0/2 ) | `core.py::public_api` | function | `core.py:1` | yes |
| 0.00 | 0 (0/0 ) | `core.py::modern_fn` | function | `core.py:4` | yes |

## Public surface changes

| Change | Entity | Before → After | Location |
|---|---|---|---|
| added | `app.py::bridge` | `—` → `bridge()` | `app.py:11` |
| signature_changed | `core.py::public_api` | `public_api(value)` → `public_api(value, scale = 1)` | `core.py:1` |
| renamed | `core.py::modern_fn` | `legacy_fn()` → `modern_fn()` | `core.py:4` |
| added | `core.py::new_public` | `—` → `new_public(item)` | `core.py:7` |
| removed | `core.py::gone_fn` | `gone_fn()` → `—` | `core.py:7` |
| added | `other.py::call_handler` | `—` → `call_handler()` | `other.py:7` |

## Entity delta

### `.`

| Change | Entity | Kind | Location | Public | Signature changed |
|---|---|---|---|---|---|
| added | `app.py::bridge` | function | `app.py:11` | yes | no |
| added | `core.py::new_public` | function | `core.py:7` | yes | no |
| added | `other.py::call_handler` | function | `other.py:7` | yes | no |
| modified | `core.py::public_api` | function | `core.py:1` | yes | yes |
| removed | `core.py::gone_fn` | function | `core.py:7` | yes | no |

| Renamed | Kind | Location | Public | Signature changed |
|---|---|---|---|---|
| `core.py::legacy_fn` → `core.py::modern_fn` | function | `core.py:4` | yes | no |

## Call-graph delta

### New cross-module edges

| Caller | Callee | Confidence | Provenance |
|---|---|---:|---|
| `app.py::bridge` | `other.py::other_entry` | 0.85 | heuristic |
| `other.py::call_handler` | `app.py::handler` | 0.85 | heuristic |

### New call cycles

- `app.py` → `other.py`

### Resolution confidence drops

| Caller | Callee | From → To | Reason |
|---|---|---|---|
| `app.py::uses_gone` | `core.py::gone_fn` | 0.85 → 0.00 | resolved_to_unresolved |

### New unresolved calls

| Caller | Call | Location |
|---|---|---|
| `app.py::uses_gone` | `gone_fn` | `app.py:9:11` |

## Suggested reviewers

| Reviewer | Score | Commits | Lines | Last active |
|---|---:|---:|---:|---|
| Carol | 2.00 | 1 | 1 | 2026-03-01T10:00:00.000000Z |
| Bob | 1.31 | 1 | 2 | 2026-02-01T10:00:00.000000Z |
| Alice | 1.02 | 1 | 5 | 2026-01-01T10:00:00.000000Z |

