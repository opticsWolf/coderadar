# PR Check: WARN

- **Base:** `c1735d6c826d4ee7aa8aff9c715ddcb70c31b885` (`c1735d6c826d4ee7aa8aff9c715ddcb70c31b885`)
- **Head:** `HEAD` (`fd09c8c667a3f6f01769098b8a8786c33b8cb0a4`)
- **Status:** warn
- **Findings:** 4 (0 fail, 4 warn)

| Severity | Rule | Location | Entity | Message |
|---|---|---|---|---|
| warn | new_unresolved | app.py:9:11 | app.py::uses_gone | New unresolved call `gone_fn` in `app.py::uses_gone` (1 call(s) unresolved; allowed 0) |
| warn | public_api_break | core.py:1 | core.py::public_api | Public API signature changed: `core.py::public_api` `public_api(value)` → `public_api(value, scale = 1)` at `core.py:1` |
| warn | public_api_break | core.py:7 | core.py::gone_fn | Public API removed: `core.py::gone_fn` (function) at `core.py:7` |
| warn | new_cycle | app.py | — | New cross-module dependency cycle: app.py → other.py → app.py |
