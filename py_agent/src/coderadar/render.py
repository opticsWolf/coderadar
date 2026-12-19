"""Text renderings of `coderadar.ops` results.

MCP returns these strings as tool results and the CLI prints them, so an
operation reads the same on every surface (`--format json` on the CLI and
the Python API return the data itself). Renderers take data and never
touch the graph; staleness banners and "no index" guidance are the
caller's, since they depend on how the surface found its project.
"""

from __future__ import annotations

import re
from typing import Any

from .ops import display_file, friendly_entity_id


def not_found(entity_id: str, candidates: list[dict], hint: str = "coderadar_search") -> str:
    """A miss with candidates instead of a bare `not found`."""
    lines = [f"Entity `{entity_id}` not found."]
    if candidates:
        lines.append("Did you mean:")
        for hit in candidates[:3]:
            lines.append(f"- `{hit.get('name')}` — `{hit.get('id')}`")
    else:
        lines.append(f"Try {hint} to locate it.")
    return "\n".join(lines)


def search_miss(query: str, kind: str | None, *,
                search_similar: str = "`coderadar_search_similar`",
                explore: str = "`coderadar_explore`") -> str:
    """A miss that says what was actually tried.

    "Try broader terms" made an empty result look like the index was missing
    the thing, when the truth is "no indexed name, signature or docstring
    contains any of these tokens" — so the agent kept retrying variations
    instead of switching tools.
    """
    tokens = [t for t in re.split(r"\s+", query.strip()) if t]
    out = [
        "No results found for '" + query + "'"
        + (f" (kind: {kind})" if kind else "")
        + "."
    ]
    if len(tokens) >= 2:
        shown = ", ".join(f"`{t}`" for t in tokens[:8])
        out.append(
            f"Tokens are matched independently (OR) — none of {shown} occurs "
            "in any indexed entity's name, signature or docstring."
        )
        out.append("Try a single token by itself, one that you expect as an identifier.")
    else:
        out.append(
            "The token was matched against entity names, function signatures "
            "and docstrings and hit nothing."
        )
    out.append(
        f"Escape hatches: {search_similar} (semantic, embedding-based) "
        f"or {explore} with explicit `symbols` for known names."
    )
    return "\n".join(out)


def search(query: str, kind: str | None, results: list[dict], *,
           search_similar: str = "`coderadar_search_similar`",
           explore: str = "`coderadar_explore`") -> str:
    if not results:
        return search_miss(query, kind,
                           search_similar=search_similar, explore=explore)
    lines = [f"## Search: `{query}`", f"Found {len(results)} result(s)", ""]
    for i, entity in enumerate(results, 1):
        lines.append(f"### {i}. `{entity.get('name', '?')}` ({entity.get('kind', '?')})")
        lines.append(f"- **ID:** `{friendly_entity_id(entity.get('id', '?'))}`")
        lines.append(f"- **File:** `{entity.get('file_path', '?')}`")
        sl = entity.get("start_line")
        if sl:
            lines.append(f"- **Line:** {sl}")
        doc = entity.get("docstring")
        if doc:
            lines.append(f"- **Docstring:** {doc[:200]}{'...' if len(doc) > 200 else ''}")
        sig = entity.get("signature")
        if sig:
            lines.append(f"- **Signature:** `{sig}`")
        notes = entity.get("notes") or []
        if notes:
            lines.extend(_why_lines(notes))
        lines.append("")
    return "\n".join(lines)


def _why_lines(notes: list[dict], indent: str = "") -> list[str]:
    """One line per note: id, kind, open count and the body's first line.

    The body's head is the legible part; the full text is in the JSON.
    Annotations say how many items are still open — the fact that makes a
    note actionable — and an all-checked list shows `0 open`, never
    nothing.
    """
    out = []
    for note in notes:
        body = (note.get("body") or "").strip().splitlines()
        head = body[0] if body else "(empty)"
        if len(head) > 140:
            head = head[:140] + "..."
        mark = ""
        if note.get("kind") == "annotation":
            mark = f" ({note.get('open', 0)} open)"
        out.append(
            f"{indent}- **Why:** `{note.get('id', '?')}`{mark} — {head}")
    return out


def _caller_rows(results: list[dict]) -> list[str]:
    """One line per caller/callee row (R2-1 external spelling shared)."""
    lines = []
    for r in results:
        rid = str(r.get("id", r.get("entity_id", "?")))
        if rid.startswith("external::"):
            lines.append(f"- `{rid}` (external)")
            continue
        f = r.get("file", None) or r.get("file_path", None) or r.get("path", None)
        if not f and "::" in rid:
            f = rid.split("::")[0]
        lines.append(f"- `{rid}` (`{f or '?'}`:{r.get('line', '?')})")
    return lines


def callers(entity_id: str, results: list[dict]) -> str:
    """Direct callers list (MCP `coderadar_callers`, CLI `callers`)."""
    lines = [f"## Callers of `{entity_id}` ({len(results)})", ""]
    lines.extend(_caller_rows(results))
    return "\n".join(lines)


def callees(entity_id: str, results: list[dict]) -> str:
    """Direct callees list (MCP `coderadar_callees`, CLI `callees`)."""
    lines = [f"## Callees from `{entity_id}` ({len(results)})", ""]
    lines.extend(_caller_rows(results))
    return "\n".join(lines)


def node(entity: dict) -> str:
    lines = [
        f"## {entity.get('name', '?')}",
        "",
        f"- **ID:** `{friendly_entity_id(entity.get('id', '?'))}`",
        f"- **Kind:** {entity.get('kind', '?')}",
        f"- **File:** `{entity.get('file_path', '?')}`",
    ]
    start = entity.get("start_line")
    end = entity.get("end_line")
    if start and end:
        lines.append(f"- **Lines:** {start}–{end} ({end - start + 1} lines)")
    docstring = entity.get("docstring")
    if docstring:
        lines.append(f"\n```\n{docstring}\n```")
    signature = entity.get("signature")
    if signature:
        lines.append(f"\n**Signature:** `{signature}`")
    decorators = entity.get("decorators", [])
    if decorators:
        lines.append(f"\n**Decorators:** {', '.join(f'`{d}`' for d in decorators)}")
    grammar_kind = entity.get("grammar_kind")
    if grammar_kind:
        lines.append(f"\n**Grammar kind:** `{grammar_kind}`")
    for key, title in (("callers", "Callers"), ("callees", "Callees")):
        items = entity.get(key) or []
        if items:
            lines.append(f"\n## {title} ({len(items)})")
            for c in items[:15]:
                lines.append(f"- `{c.get('name', c.get('id', '?'))}` ({c.get('kind', '?')})")
    return "\n".join(lines)


def affected(entity_id: str, result: dict) -> str:
    depths: dict[int, list[dict]] = result["depths"]
    central = set(result.get("central_ids") or [])
    total = sum(len(v) for v in depths.values())
    lines = [
        f"## Affected by `{result['entity'].get('name', '?')}`",
        "",
        f"Transitive impact for `{entity_id}` (max depth: {result['max_depth']})",
        f"**Total dependents:** {total}",
        "",
    ]
    if total == 0:
        lines.append("No dependents found. Nothing calls this entity.")
        return "\n".join(lines)
    for depth, entities in depths.items():
        indent = "  " * depth
        lines.append(f"**Depth {depth}** ({len(entities)}):")
        for e in entities[:20]:
            ei = friendly_entity_id(e.get("id", "?"))
            mark = " ⭐" if ei in central else ""
            lines.append(f"{indent}- `{e.get('name', '?')}` ({e.get('kind', '?')}) — `{ei}`{mark}")
        if len(entities) > 20:
            lines.append(f"{indent}  ... and {len(entities) - 20} more")
        lines.append("")
    return "\n".join(lines)


def module_children(result: dict) -> str:
    cats = ("classes", "functions", "imports", "constants")
    total = sum(len(result.get(k, [])) for k in cats)
    lines = [f"## Module: `{result['module_id']}`", f"{total} children", ""]
    for category in cats:
        items = result.get(category, [])
        if not items:
            continue
        lines.append(f"### {category.title()} ({len(items)})")
        for item in items:
            name = item.get("name", item.get("id", "?"))
            line_no = item.get("line", item.get("start_line", ""))
            extra = f" (line {line_no})" if line_no else ""
            lines.append(f"- `{name}`{extra} — `{item.get('id', '')}`")
        lines.append("")
    return "\n".join(lines)


def resolve(result: dict, *, search: str = "`coderadar_search`") -> str:
    name, results = result["name"], result["results"]
    if result["mode"] == "route":
        if not results:
            return f"No handler found for route `{name}`. Try {search}."
        lines = [f"## Route Resolution: `{name}`", f"Found {len(results)} handler(s)", ""]
        for i, r in enumerate(results, 1):
            lines.append(f"### {i}. `{r.get('name', '?')}` ({r.get('kind', '?')}) — "
                         f"confidence {r.get('confidence', 0):.2f}")
            lines.append(f"- **ID:** `{friendly_entity_id(r.get('id', '?'))}`")
            lines.append(f"- **File:** `{r.get('file_path', '?')}`")
            route = r.get("route")
            if route:
                lines.append(f"- **Route:** `{route.get('name', '?')}`")
            lines.append("")
        return "\n".join(lines)
    if not results:
        return (f"No framework resolver claimed `{name}`. "
                f"Try {search} for a broader search.")
    lines = [f"## Reference Resolution: `{name}`", f"Found {len(results)} result(s)", ""]
    for i, r in enumerate(results, 1):
        lines.append(f"### {i}. `{r.get('name', '?')}` ({r.get('kind', '?')}) — "
                     f"{r.get('resolved_by', 'unknown')} (confidence {r.get('confidence', 0):.2f})")
        lines.append(f"- **ID:** `{friendly_entity_id(r.get('id', '?'))}`")
        lines.append(f"- **File:** `{r.get('file_path', '?')}`")
        sig = r.get("signature")
        if sig:
            lines.append(f"- **Signature:** `{sig}`")
        lines.append("")
    return "\n".join(lines)


def diagnose(result: dict) -> str:
    """Graph self-health report (MCP `coderadar_diagnose`, CLI `diagnose`).

    Headers are pinned by `test_cli.py::test_diagnose_reports_rows_or_says_none`:
    `Unresolved references:` / `Ambiguous base classes:` with `none` under
    an empty section — a header with nothing under it must never read as a
    clean bill of health by accident, nor must a clean graph error.
    """
    lines = ["Unresolved references:"]
    unresolved = result.get("unresolved") or []
    if not unresolved:
        lines.append("  none")
    else:
        for row in unresolved:
            lines.append(f"  `{row['id']}` → {row['targets']}")
        lines.append(f"{len(unresolved)} function(s) call targets the graph cannot follow")
    lines.append("Ambiguous base classes:")
    details = result.get("ambiguous_bases") or []
    if not details:
        lines.append("  none")
    else:
        for detail in details:
            lines.append(f"  {detail}")
        lines.append(f"{result.get('ambiguous_base_count', len(details))} ambiguous")
    return "\n".join(lines)


def store_repair(db_path: str, result: dict) -> str:
    """Store-repair report (CLI `store-repair`; no MCP tool by design)."""
    if "missing" in result:
        return f"No store at {result['missing']} — nothing to repair."
    if "deleted" in result:
        return f"OK  Deleted {result['deleted']}; next analyze rebuilds from scratch."
    lines = [
        f"Store repair: {db_path}",
        f"  v1 leftovers found:   {result.get('v1_found', 0)}",
        f"  v1 leftovers retired: {result.get('v1_retired', 0)}",
        f"  edges retired:        {result.get('edges_retired', 0)}",
        f"  unreadable rows:      {result.get('unreadable_live', 0)}",
    ]
    legacy = result.get("legacy_ids", 0)
    if legacy:
        lines.append(f"  pre-0.10 id spellings: {legacy}")
    if result.get("unreadable_live", 0):
        lines.append(
            "Unreadable rows cannot be retired — if cold load still fails, "
            "re-run with --delete."
        )
    elif legacy:
        lines.append(
            f"{legacy} concept id(s) predate the 0.10 canonical form "
            "(forward slashes, no './' prefix) — the store will not load until "
            "re-analyzed. Run `coderadar reindex --full` (or let cold start do it) "
            "to re-key them."
        )
    elif not result.get("v1_found", 0):
        lines.append("OK  Store is clean — nothing to retire.")
    else:
        lines.append("OK  Next cold load should succeed.")
    return "\n".join(lines)


def dead_code(findings: list[dict], min_confidence: float) -> str:
    if not findings:
        return (
            "No dead code found at or above confidence "
            f"{min_confidence:.2f}. This is a clean result for the current "
            "index — not an indexing failure."
        )
    lines = [
        f"## Dead Code — {len(findings)} finding(s) at confidence >= {min_confidence:.2f}",
        "",
        "Ranked most-safely-deletable first. Verify each with `affected` before removal.",
        "",
    ]
    for f in findings:
        loc = f.get("file", "?")
        line = f.get("line", 0)
        loc_str = f" — `{loc}:{line}`" if line else (f" — `{loc}`" if loc != "?" else "")
        lines.append(
            f"- **{f.get('entity_name', '?')}** (`{f['entity_id']}`) — {f['kind']}, "
            f"{f['tier']} ({f['score']:.2f}), ~{f['removable_lines']} lines{loc_str}"
        )
        why = list(f.get("evidence") or [])
        if f.get("nearest_root_distance") is not None:
            why.append(f"{f['nearest_root_distance']} hop(s) from a live root")
        if why:
            lines.append(f"  - why: {'; '.join(why)}")
    return "\n".join(lines)


def get_smells(findings: list[dict], entity_id: str | None, rule_id: str | None) -> str:
    if not findings:
        scope = []
        if entity_id:
            scope.append(f"entity `{entity_id}`")
        if rule_id:
            scope.append(f"rule={rule_id}")
        suffix = f" for {' and '.join(scope)}" if scope else ""
        return f"## Code smells\n\nNo findings{suffix}."
    lines = ["## Code smells", f"Found {len(findings)} finding(s)", ""]
    for f in findings:
        name = f.get("entity_name") or f.get("entity_id", "?")
        lines.append(
            f"- **[{f.get('severity', '?')}]** `{f.get('rule_id', '?')}` — "
            f"{name}: {f.get('message', '')}"
        )
        signals = f.get("signals") or {}
        if signals:
            lines.append(f"  - signals: {', '.join(f'{k}={v:g}' for k, v in signals.items())}")
    return "\n".join(lines)


def find_clones(groups: list[dict], min_lines: int, min_similarity: float) -> str:
    if not groups:
        return (
            f"No clone groups found at >= {min_similarity:.2f} similarity and "
            f">= {min_lines} lines. Clean result — not an indexing failure."
        )
    lines = [f"## Clone Groups — {len(groups)} group(s)", ""]
    for gi, g in enumerate(groups, 1):
        lines.append(
            f"### Group {gi} — {g['clone_type']}, similarity {g['similarity']:.2f}, "
            f"{g['confidence_tier']}"
        )
        for inst in g["instances"]:
            # Lines first: a reviewer reads line numbers, not byte offsets.
            # The span stays for anything that slices.
            lines.append(
                f"- `{inst['entity_id']}` ({inst['file']} @ lines "
                f"{inst['start_line']}-{inst['end_line']}, bytes "
                f"{inst['span_start']}..{inst['span_end']})"
            )
        lines.append("")
    lines.append(
        "Consider extracting shared logic; verify each pair with `explore` before refactoring."
    )
    if any(g.get("reason") == "literal-table" for g in groups):
        lines.append(
            "`literal-table` groups are key/value data that happens to share a "
            "shape — a shared data source is usually the fix, not shared logic."
        )
    return "\n".join(lines)


SCAFFOLD_ORDER = ("placeholder-body", "secret", "comment-marker", "temp-file")


def find_scaffolding(findings: list[dict], include_secrets: bool) -> str:
    if not findings:
        return (
            "No AI scaffolding signals found"
            + (" (secrets included)" if include_secrets else "")
            + ". Clean result — not an indexing failure."
        )
    by_kind: dict[str, list] = {}
    for f in findings:
        by_kind.setdefault(f["kind"], []).append(f)
    # The trailing scan-stats row is a footer, not a finding.
    stats_rows = by_kind.pop("scan-stats", [])
    n_findings = sum(len(by_kind.get(k, [])) for k in SCAFFOLD_ORDER)
    lines = [f"## Scaffolding Signals — {n_findings} finding(s)", ""]
    for kind in SCAFFOLD_ORDER:
        items = by_kind.get(kind, [])
        if not items:
            continue
        lines.append(f"### {kind.replace('-', ' ').title()} ({len(items)})")
        for it in items[:25]:
            loc = f"{it['file']}:{it['line']}" if it["line"] else str(it["file"])
            lines.append(f"- `{loc}` — {it['label']}: {it['snippet']}")
        if len(items) > 25:
            lines.append(f"- … and {len(items) - 25} more")
        lines.append("")
    for s in stats_rows:
        lines.append(f"_{s['label']}_")
    return "\n".join(lines)


# ── Staleness ─────────────────────────────────────────────────────────────
# Adapted from CodeGraph's formatStaleBanner / formatDegradedBanner
# (MIT License, https://github.com/colbymchenry/codegraph)

def stale_banner(stale_files: list[dict], referenced_paths: list[str]) -> str:
    """A warning naming the referenced files edited since the last sync.

    Only files in `referenced_paths` (those the response actually uses) are
    named; other stale files are noise to a reader about to act on these.
    """
    if not stale_files:
        return ""
    referenced_set = set(referenced_paths)
    relevant = [s for s in stale_files if s["path"] in referenced_set]
    if not relevant:
        return ""
    lines = [
        (
            "⚠️ Some files referenced below were edited since the last index sync — "
            "their codegraph entries may be stale:"
        ),
    ]
    for s in relevant:
        lines.append(f"  - {s['path']}")
    lines.append(
        "For accurate content of those specific files, Read them directly. "
        "Every file NOT listed above is fresh — still trust codegraph."
    )
    lines.append("")
    return "\n".join(lines)


# ── Explore ───────────────────────────────────────────────────────────────
# Output budget adapted from CodeGraph's getExploreOutputBudget /
# allocateExploreBudget (MIT License, https://github.com/colbymchenry/codegraph)

MAX_OUTPUT_CHARS = 18_000
"""Hard cap on total explore output (characters)."""

MAX_CHARS_PER_FILE = 4_500
"""Maximum source characters served per file."""

POINTER_HEADER = "**Not shown above — explore these names for their source**"
"""Header for files trimmed by the output budget."""


def explore_usage(*, example: str = 'coderadar_explore(query="User.save authenticate")') -> str:
    return (
        "Please provide symbol names or a question to explore. "
        f"For example: {example}"
    )


def explore_miss(names: list[str], *,
                 search: str = "`coderadar_search`",
                 search_similar: str = "`coderadar_search_similar`") -> str:
    name_list = ", ".join(f"`{n}`" for n in names)
    return (
        f"Couldn't find {name_list} in the index. Each name was matched "
        "exactly, then as search tokens, against names, signatures and "
        f"docstrings. Try a single well-known symbol, {search} "
        f"with one token, or {search_similar} for semantic search."
    )


def explore(result: dict) -> str:
    """Source grouped by file, then the call relationships, within the
    output budget."""
    lines: list[str] = []
    stale = result.get("stale_files") or []
    banner = stale_banner(stale, [s["path"] for s in stale])
    if banner:
        lines.append(banner)

    for f in result["files"]:
        entities = f["entities"]
        names_str = ", ".join(
            f"{e.get('name', '?')}({e.get('kind', '?')})" for e in entities[:10]
        )
        lines.append(f"**{f['file_path']}** — {names_str}")
        lines.append("")
        for entity in entities:
            if entity.get("source"):
                lines.append(entity["source"])
                lines.append("")

    rel_lines = []
    for r in result["relationships"]:
        if r["kind"] == "caller":
            rel_lines.append(f"- `{r['other_name']}` ←──[caller] `{r['entity_name']}`")
        else:
            rel_lines.append(f"- `{r['entity_name']}` ──→[callee] `{r['other_name']}`")
    if rel_lines:
        lines.append("## Relationships")
        lines.extend(rel_lines)

    return apply_output_budget(lines)


def apply_output_budget(
    lines: list[str],
    max_chars: int = MAX_OUTPUT_CHARS,
    max_per_file: int = MAX_CHARS_PER_FILE,
) -> str:
    """Trim full output to fit within a character budget.

    Strategy: walk through file sections (delimited by ``**file_path**`` headers),
    applying per-file caps first, then a global cap. Files below the cap get
    full source; at-cap files get their source truncated at cluster boundaries.
    Files that don't fit at all are converted to pointer lines.

    Always preserves file headers and the Relationships section.
    """
    text = "\n".join(lines)
    if len(text) <= max_chars:
        return text

    # Identify file sections and the relationships section
    file_sections: list[list[str]] = []
    current_section: list[str] = []
    relationships_lines: list[str] = []
    in_relationships = False

    for line in lines:
        if line.startswith("## Relationships"):
            in_relationships = True
            if current_section:
                file_sections.append(current_section)
                current_section = []
        if in_relationships:
            relationships_lines.append(line)
            continue
        # File header detection: **path** — ...
        if line.startswith("**") and "** —" in line:
            if current_section:
                file_sections.append(current_section)
            current_section = [line]
        elif current_section:
            current_section.append(line)
        else:
            # Preamble lines (before first file header)
            current_section.append(line)

    if current_section:
        file_sections.append(current_section)

    # Separate preamble from file sections
    preamble_lines: list[str] = []
    file_sections_filtered: list[list[str]] = []
    for sec in file_sections:
        if sec and sec[0].startswith("**") and "** —" in sec[0]:
            file_sections_filtered.append(sec)
        else:
            preamble_lines = sec

    # Build output: preamble + truncated file sections + relationships
    output_lines = list(preamble_lines)
    remaining = max_chars - len("\n".join(output_lines))
    if relationships_lines:
        remaining -= len("\n".join(relationships_lines)) + 2  # 2 for separators

    if remaining <= 0:
        # Bare minimum: just relationships
        output_lines = [POINTER_HEADER, ""]
        output_lines.extend(relationships_lines)
        return "\n".join(output_lines)

    pointer_files: list[str] = []

    for sec in file_sections_filtered:
        sec_text = "\n".join(sec)
        if len(sec_text) <= max_per_file:
            # Small enough — include whole (but check global budget)
            if len(sec_text) <= remaining:
                output_lines.extend(sec)
                remaining -= len(sec_text)
            else:
                # Budget exhausted — pointer only
                pointer_files.append(extract_path_from_header(sec[0]))
        else:
            # Per-file cap: trim to max_per_file, preserving the header
            header = sec[0]
            body_lines = sec[1:]
            trimmed_body = trim_to_char_budget(body_lines, max_per_file - len(header) - 1)
            trimmed_sec = [header] + trimmed_body
            sec_text = "\n".join(trimmed_sec)
            if len(sec_text) <= remaining:
                output_lines.extend(trimmed_sec)
                remaining -= len(sec_text)
            else:
                pointer_files.append(extract_path_from_header(header))

    # Pointer list for files that didn't fit
    if pointer_files:
        output_lines.append("")
        output_lines.append(POINTER_HEADER)
        for pf in pointer_files:
            output_lines.append(f"- {pf}")
        output_lines.append("")

    # Relationships
    if relationships_lines:
        output_lines.append("")
        output_lines.extend(relationships_lines)

    return "\n".join(output_lines)


def extract_path_from_header(header: str) -> str:
    """Extract file path from a ``**path** — symbols`` header."""
    return header.removeprefix("**").split("**")[0].strip()


def trim_to_char_budget(body_lines: list[str], max_chars: int) -> list[str]:
    """Trim body source lines to fit within max_chars, at line boundaries."""
    if max_chars <= 0:
        return []
    result: list[str] = []
    used = 0
    for line in body_lines:
        # +1 for newline separator
        cost = len(line) + 1
        if used + cost > max_chars:
            break
        result.append(line)
        used += cost
    if len(result) < len(body_lines):
        result.append("...")
    return result


# ── Traverse / query ──────────────────────────────────────────────────────

def traverse(result: dict) -> str:
    entity = result["entity"]
    title = f"## Traverse from `{entity.get('name', result['entity_id'])}`"
    rows = result["results"]
    depth = result["max_depth"]
    if not rows:
        return (f"{title}\n\nNo neighbors found "
                f"(direction={result['direction']}, max_depth={depth})")

    by_depth: dict[int, list[dict]] = {}
    for r in rows:
        by_depth.setdefault(r.get("depth", 1), []).append(r)

    lines = [
        title,
        (
            f"Direction: {result['direction']}, max depth: {depth}, "
            f"edge kinds: {result['edge_kinds'] or 'all'}"
        ),
        f"Found {len(rows)} reachable entities",
        "",
    ]
    if result.get("unresolved", 0) > 0:
        lines.append(
            f"⚠️ Traversal incomplete: {result['unresolved']} outgoing target(s) "
            f"could not be resolved and were excluded from the walk."
        )
    for d in sorted(by_depth):
        items = by_depth[d]
        lines.append(f"### Depth {d} ({len(items)})")
        for item in items[:15]:
            name = item.get("name", item.get("id", item.get("entity_id", "?")))
            ek = item.get("kind", item.get("edge_type", "?"))
            eid = item.get("id", item.get("entity_id", ""))
            fp = display_file(item)
            fp_str = f" — `{fp}`" if fp and fp != "?" else ""
            id_str = f" — `{eid}`" if eid and eid != name else ""
            lines.append(f"- `{name}` ({ek}){fp_str}{id_str}")
        if len(items) > 15:
            lines.append(f"  ... and {len(items) - 15} more")
        lines.append("")
    return "\n".join(lines)


def query_usage() -> str:
    return ("Please provide a query. Examples:\n"
            "  - classes where inherits_from contains 'BaseModel'\n"
            "  - methods where is_async == true\n"
            "  - functions where name starts_with 'test_'\n"
            "  - imports where import_kind == 'from'\n"
            "Entities: modules, classes, functions, methods, constants, entities, "
            "imports, calls, fields. Full field reference: coderadar docs query-language")


def query(query: str, rows: list[dict], limit: int | None = 30) -> str:
    """Numbered rows; `limit` None prints all of them."""
    if not rows:
        return f"Query `{query}` returned no results."
    lines = [f"## Query: `{query}`", f"Found {len(rows)} result(s)", ""]
    shown = rows if limit is None else rows[:limit]
    for i, row in enumerate(shown, 1):
        name = row.get("name", row.get("id", "?"))
        kind = row.get("kind", row.get("entity_type", "?"))
        fp = display_file(row)
        rid = row.get("id", row.get("entity_id", ""))
        sl = row.get("start_line", row.get("line", ""))
        lines.append(f"{i}. `{name}` ({kind}) — `{fp}`")
        if rid:
            lines.append(f"   ID: `{rid}`")
        if sl:
            lines.append(f"   Line: {sl}")
        sig = row.get("signature")
        if sig:
            lines.append(f"   Signature: `{sig}`")
    if len(rows) > len(shown):
        lines.append(f"... and {len(rows) - len(shown)} more")
    return "\n".join(lines)


# ── Embeddings ────────────────────────────────────────────────────────────

def search_similar(query: str, results: list[dict]) -> str:
    if not results:
        return f"No semantically similar results found for '{query}'."
    lines = [f"## Semantic Search: `{query}`", f"Found {len(results)} result(s)", ""]
    for i, r in enumerate(results, 1):
        lines.append(f"{i}. `{r.get('name', '?')}` ({r.get('kind', '?')}) — "
                     f"similarity {r.get('similarity', 0.0):.3f}")
        lines.append(f"   File: `{display_file(r)}`")
        doc = r.get("docstring")
        if doc:
            lines.append(f"   {doc[:120]}{'...' if len(doc) > 120 else ''}")
        notes = r.get("notes") or []
        if notes:
            lines.extend(_why_lines(notes, indent="   "))
        lines.append("")
    return "\n".join(lines)


def search_hybrid(query: str, results: list[dict]) -> str:
    if not results:
        return f"No hybrid results found for '{query}'."
    lines = [f"## Hybrid Search: `{query}`", f"Found {len(results)} result(s)", ""]
    for i, r in enumerate(results, 1):
        arms = []
        if r.get("vector_rank") is not None:
            arms.append(f"vector #{r['vector_rank']}")
        if r.get("keyword_rank") is not None:
            arms.append(f"keyword #{r['keyword_rank']}")
        lines.append(f"{i}. `{r.get('name', r.get('id', '?'))}` ({r.get('kind', '?')}) — "
                     f"RRF {r.get('score', 0.0):.4f} ({', '.join(arms) or 'no arm'})")
        lines.append(f"   File: `{r.get('file_path', '?')}`")
        notes = r.get("notes") or []
        if notes:
            lines.extend(_why_lines(notes, indent="   "))
        lines.append("")
    return "\n".join(lines)


def fastembed_missing(compute: str = "`coderadar_compute_embeddings`") -> str:
    """Native-model notice; legacy name kept for surface compatibility."""
    return (
        "Semantic search requires the native Gemma-2 INT8 embedding model "
        "(google/embeddinggemma-2, 512d). Ensure the model artifact is cached "
        "or fetchable.\n"
        f"Then run {compute} to index all entities."
    )


def no_embeddings(compute: str = "`coderadar_compute_embeddings`",
                  reindex: str = "`coderadar_reindex with_embeddings=True`") -> str:
    """No-embeddings notice (vocabulary parameterized like the rest)."""
    return (
        "No embeddings found and auto-computation failed. "
        f"Run {compute} first, or {reindex}."
    )


def compute_embeddings(metrics: dict, *,
                       search_similar: str = "`coderadar_search_similar`") -> str:
    return (
        f"## Embeddings Complete\n\n"
        f"- **Generated:** {metrics.get('generated', 0)}\n"
        f"- **Cached (unchanged):** {metrics.get('cached', 0)}\n"
        f"- **Total entities:** {metrics.get('total', 0)}\n"
        f"- **Errors:** {metrics.get('errors', 0)}\n\n"
        f"Semantic search ({search_similar}) is now available."
    )


# ── Temporal ──────────────────────────────────────────────────────────────

def as_of(result: dict, *,
          example: str | None = None,
          query: str = "`coderadar_query`",
          search: str = "`coderadar_search`") -> str:
    timestamp = result["timestamp"]
    if example is None:
        example = f'coderadar_as_of(timestamp="{timestamp}", symbols=["User"])'
    if not result["names"]:
        # Nothing is loaded at this point; as_of resolves per symbol.
        return "\n".join([
            f"## Snapshot at `{timestamp}`",
            "",
            (
                "Pass `symbols` to look entities up as they were at this "
                f"timestamp — for example {example}."
            ),
            "",
            (
                "Only symbol lookup is reconstructed from the ledger. "
                f"{query} and {search} always run against the "
                "current index."
            ),
        ])
    lines = [f"## Snapshot at `{timestamp}`", ""]
    # P5b.3a (§3.1.1): a caller must be able to tell an observation from a
    # reconstruction, so the CLI names the arm the read took.
    basis = result.get("basis")
    if basis == "git-history":
        commit = (result.get("commit") or "")[:12]
        lines += [
            (
                f"*From git history:* commit `{commit}`, the last one at or "
                f"before this instant — it predates the store's horizon "
                f"`{result.get('horizon')}`, which is where recorded "
                f"observation begins."
            ),
            "",
        ]
    elif basis == "valid":
        lines += [
            (
                "*From the valid axis:* the ledger's own intervals, so this "
                "is what was true in the repository at this instant - no "
                "horizon and no commit index are involved."
            ),
            "",
        ]
    elif basis == "recorded" and result.get("horizon"):
        lines += [
            (
                f"*From the recorded ledger:* this instant is at or after the "
                f"store's horizon `{result.get('horizon')}`, so the fold "
                f"answers what was recorded by then."
            ),
            "",
        ]
    for name in result["names"]:
        entity = result["entities"].get(name)
        if entity:
            lines.append(f"**{entity.get('name', name)}** ({entity.get('kind', '?')})")
            lines.append(f"- File: `{entity.get('file_path', '?')}`")
            sig = entity.get("signature")
            if sig:
                lines.append(f"- Signature: `{sig}`")
        else:
            lines.append(f"`{name}` — not found at {timestamp}")
        lines.append("")
    return "\n".join(lines)


def ingest_status(result: dict) -> str:
    """The store's own ingest state, one line per name (P9, Q-10).

    Counts before addresses: a reader looking for "is this store whole?"
    reads ``commits/completions`` and stops. An address-only name is
    marked as such (it has a tip and no history of its own), and every
    short lineage names the repair rather than leaving the count to speak
    for itself.
    """
    fmt = result.get("format")
    out = [
        "## Ingest state",
        "",
        f"format           {'commit-time (P5b.1+)' if fmt else 'analyze-only'}",
        "",
    ]
    rows = result.get("lineages") or []
    if not rows:
        out.append("No lineage is recorded: ingest a branch's history first.")
        return chr(10).join(out)
    for row in rows:
        commits = row.get("commits", 0)
        completions = row.get("completions", 0)
        head = (
            f"{row.get('name', '?')}"
            f"  gen {row.get('generation', 1)}"
            f"  commits {commits}/{completions}"
        )
        if row.get("address_only"):
            head += f"  address -> {(row.get('tip') or '?')[:12]}"
        else:
            if row.get("cursor"):
                head += f"  cursor {(row['cursor'])[:12]}"
            if row.get("horizon"):
                head += f"  horizon {row['horizon']}"
        if row.get("lineage") and row["lineage"] != row.get("name"):
            head += f"  (lineage {row['lineage']})"
        out.append(head)
        if not row.get("address_only") and completions < commits:
            out.append(
                f"  incomplete: {commits - completions} commit(s) lack a "
                f"completion mark - run backfill_commit_index for "
                f"{row.get('lineage', row.get('name'))}")
    return chr(10).join(out)


def verify_history(result: dict, *, offenders: int = 10) -> str:
    """Per-generation byte coverage as legible text (P1, DR-36).

    The table shape is the prototype's (`scripts/verify_history.py`): one
    row per generation, file-generation totals, coverage, and the capped
    offender sample beside its exact distinct count.
    """
    def coverage(counts: dict) -> float:
        total = sum(counts.values())
        return (counts.get("ok", 0) / total * 100.0) if total else 0.0

    out = [
        f"store            {result['store']}  (branch {result['branch']})",
        f"window           {result['window'][0]} .. {result['window'][1]}",
        (
            f"generations      {result['sampled']} sampled of "
            f"{result['total_generations']}"
        ),
        "",
        (
            f"{'generation':28} {'files':>6} {'ok':>6} {'no_digest':>10} "
            f"{'unresolv':>9} {'mismatch':>9} {'cov%':>7}"
        ),
    ]
    for gen in result["generations"]:
        c = gen["counts"]
        out.append(
            f"{gen['timestamp'][:28]:28} {gen['modules']:>6} {c.get('ok', 0):>6} "
            f"{c.get('no_digest', 0):>10} {c.get('unresolvable', 0):>9} "
            f"{c.get('digest_mismatch', 0):>9} {coverage(c):>6.1f}%"
        )
    t = result["totals"]
    out += [
        "",
        (
            f"totals (file-generations)  ok={t.get('ok', 0)}  "
            f"no_digest={t.get('no_digest', 0)}  "
            f"unresolvable={t.get('unresolvable', 0)}  "
            f"mismatch={t.get('digest_mismatch', 0)}  "
            f"malformed={t.get('digest_malformed', 0)}"
        ),
        f"byte coverage              {result['byte_coverage_pct']:.1f}%",
        f"distinct digests checked   {result['distinct_digests']}",
    ]
    if offenders:
        for outcome, paths in sorted(result["offender_sample"].items()):
            total = result["offender_distinct"][outcome]
            shown = paths[:offenders]
            out.append(f"\n{outcome} ({total} distinct files):")
            out += [f"  {p}" for p in shown]
            if total > len(shown):
                out.append(f"  ... and {total - len(shown)} more")
    return "\n".join(out)


def history_of(result: dict) -> str:
    """A file's content chain as legible text (P3, DR-38).

    One row per content version, newest first: short digest, interval,
    parent link, payload size. The open head is marked; a closed head
    means the file was deleted (retire cascade) or... nothing else
    closes it — only new content does.
    """
    versions = result["versions"]
    out = [
        f"file             {result['file']}",
        f"versions         {result['count']}",
        "",
        f"{'digest':10} {'valid_from':28} {'valid_to':28} {'parent':10} {'bytes':>8}",
    ]
    for v in versions:
        mark = " (open)" if v["open"] else ""
        parent = (v["parent_digest"] or "-")[:8]
        out.append(
            f"{v['digest'][:8]:10} {v['valid_from'][:28]:28} "
            f"{v['valid_to'][:28]:28} {parent:10} {v['size_bytes']:>8}{mark}"
        )
    return "\n".join(out)


def export_annotations(result: dict) -> str:
    """Annotation export report as legible text (P8, A-9).

    The document itself is the JSON (or the file); text shows what it
    carried and where it went.
    """
    out = [
        f"format           {result['format']}",
        f"rows             {result['rows']}",
        f"versions         {result['versions']}",
        f"path             {result.get('path') or '(stdout)'}",
    ]
    kinds = result.get("kinds") or {}
    if kinds:
        out.append(
            "kinds            " + "  ".join(f"{k}={v}" for k, v in kinds.items()))
    return "\n".join(out)


def import_annotations(result: dict) -> str:
    """Annotation import report as legible text (P8, A-9)."""
    out = [
        f"rows             {result['rows']}",
        f"versions         {result['versions']}",
        f"imported         {result['imported']}",
        f"verified         {result['verified']}",
    ]
    if result.get("store"):
        out.append(f"store            {result['store']}")
    skipped = result.get("skipped") or []
    out.append(f"skipped          {len(skipped)}")
    for id in skipped:
        out.append(f"  {id}")
    return "\n".join(out)


def rebuild(result: dict) -> str:
    """Store rebuild report as legible text (P8, A-9/INV-18).

    The three facts a rebuild must state: where the old store went, what
    the export carried, and whether every row verified on the way back in.
    """
    out = [
        f"rebuilt          {result['repo']}",
        f"store            {result['store']}",
        f"backup           {result.get('backup') or '(no store to keep)'}",
        (
            f"commits          ingested={result['commits_ingested']}  "
            f"skipped={result['commits_skipped']}  "
            f"failed_files={result['files_failed']}  "
            f"elapsed={result['elapsed_secs']}s"
        ),
        f"branches         {', '.join(result['branches'])}",
    ]
    export = result.get("export")
    if export:
        out.append(
            f"export           {export['rows']} row(s) / "
            f"{export['versions']} version(s) -> {export['path']}")
    imported = result.get("imported")
    if imported:
        out.append(
            f"imported         {imported['imported']} row(s), "
            f"verified {imported['verified']}, "
            f"skipped {len(imported.get('skipped') or [])}")
    embeddings = result.get("embeddings") or {}
    if not embeddings.get("embedded"):
        out.append("embeddings       skipped (run compute-embeddings to restore vectors)")
    return "\n".join(out)


def open_items(result: dict) -> str:
    """Open task items as a legible list (P6b).

    One row per item: where it sits (`about:line`), what it asks, and the
    id a revise names. Grouped by `about` so a file's items read together;
    the count is stated once, up top.
    """
    items = result["items"]
    scope = result.get("scope") or "(whole store)"
    if not items:
        return f"No open items under {scope}."
    lines = [f"## Open items: {scope}", f"{len(items)} item(s)", ""]
    current = None
    for item in items:
        if item["about"] != current:
            current = item["about"]
            lines.append(f"### `{current}`")
        lines.append(
            f"- line {item['line']}: {item['text']}  "
            f"(`{item['id']}`)")
    return "\n".join(lines)


def annotation_versions(result: dict) -> str:
    """Annotation/comment versions as legible text (P6a, DR-44).

    One row per version, newest first: id, open count, interval, and
    whether the version is the live head or retired. Shared by the four
    read surfaces (the body itself is in the JSON — text shows the
    chain, not the prose).
    """
    versions = result["versions"]
    subject = result.get("target", result.get("id", "?"))
    out = [
        f"subject          {subject}",
        f"versions         {result['count']}",
        "",
        f"{'id':34} {'open':>4} {'valid_from':28} {'valid_to':28} {'state'}",
    ]
    for v in versions:
        if v["current"]:
            state = "current"
        elif v["retired"]:
            state = "retired"
        else:
            state = "superseded"
        out.append(
            f"{v['id']:34} {v['open']:>4} {v['valid_from'][:28]:28} "
            f"{v['valid_to'][:28]:28} {state}"
        )
    return "\n".join(out)


def annotation_stored(result: dict) -> str:
    """An annotation/comment write as legible text (P6a, DR-44).

    Shared by annotate/comment (minted) and revise (superseded) / retire
    (closed): the id, what happened, and whether the linter repaired
    the input on the way in.
    """
    if "repaired" in result and "about" in result:
        action = "minted"
    elif result.get("revised"):
        action = "revised"
    elif "revised" in result:
        action = "unchanged"
    else:
        action = "retired" if result.get("retired") else "already retired"
    lines = [f"{action:16} {result['id']}"]
    if "open" in result:
        lines.append(f"open             {result['open']}")
    if result.get("repaired"):
        lines.append("repaired         input repaired by the linter (stored canonically)")
    return "\n".join(lines)


def ingest_history(result: dict) -> str:
    """Commit-driven ingest report as legible text (P5a.3, DR-41).

    Counts first, then the two auditable lists: skipped commits with
    reasons, failed files with reasons. The JSON report is complete;
    this render shows every skip and failure uncapped (they are the
    signal, not the noise).
    """
    head = [
        f"branch           {result['branch']}  (lineage {result['lineage']})",
        f"from             {result['from'] or '(root)'}",
        f"fork             {result.get('fork_point') or '(trunk)'}",
        f"head             {result['head'] or '(unchanged)'}",
        f"belief           {result.get('belief_start') or '(none)'}",
        (
            f"commits          ingested={result['commits_ingested']}  "
            f"skipped={len(result['commits_skipped'])}  "
            f"ghosts={result['ghost_commits']}"
            f"{'  DRY RUN' if result['dry_run'] else ''}"
        ),
        (
            f"files            parsed={result['files_parsed']}  "
            f"failed={len(result['files_failed'])}  "
            f"excluded={result['files_excluded']}"
        ),
        (
            f"blobs            stored={result['blobs_stored']}  "
            f"deduped={result['blobs_deduped']}  "
            f"stamps_nudged={result['stamps_nudged']}"
        ),
        f"elapsed          {result['elapsed_secs']:.1f}s",
    ]
    out = head
    window = result.get("window")
    if window:
        out.append("")
        out.append(
            f"backfill window  ({window['from'] or '(root)'}, {window['to']})  "
            f"commits={window['commits']}  edges_skipped={window['edges_skipped']}"
        )
    if result["commits_skipped"]:
        out.append("\nskipped commits:")
        out += [f"  {s['sha'][:12]}  {s['reason']}" for s in result["commits_skipped"]]
    if result["files_failed"]:
        out.append("\nfailed files:")
        out += [
            f"  {f['sha'][:12]}  {f['path']}  {f['reason']}"
            for f in result["files_failed"]
        ]
    return "\n".join(out)


def migrate_to_commit_time(result: dict) -> str:
    """Commit-time migration report as legible text (P5a.5, DR-41).
    One line per branch (ingested/skipped), then the embeddings pass and
    the per-branch coverage sweep. The per-branch ingest reports stay in
    the JSON; this render carries their totals.
    """
    out = [
        f"migrated         {result['repo']}",
        f"store            {result['store']}",
        f"parent           {result['parent_ref']}",
        (
            f"commits          ingested={result['commits_ingested']}  "
            f"skipped={result['commits_skipped']}  "
            f"failed_files={result['files_failed']}  "
            f"elapsed={result['elapsed_secs']}s"
        ),
    ]
    for branch in result["branches"]:
        report = result["branch_reports"][branch]
        out.append(
            f"  {branch}  ingested={report['commits_ingested']}  "
            f"skipped={len(report['commits_skipped'])}  "
            f"head={(report['head'] or '(unchanged)')[:12]}"
        )
    embeddings = result["embeddings"]
    if embeddings.get("embedded"):
        out.append(
            f"embeddings       generated={embeddings['generated']}  "
            f"cached={embeddings['cached']}  "
            f"total={embeddings['total']}  "
            f"persisted={embeddings['persisted']}"
        )
    else:
        out.append("embeddings       skipped")
    coverage = result.get("verify")
    if coverage is None:
        out.append("verify           skipped")
    else:
        for branch, verdict in coverage.items():
            out.append(
                f"verify[{branch}]    "
                f"{verdict['byte_coverage_pct']}% over "
                f"{verdict['total_generations']} generations"
            )
    return "\n".join(out)




def changes_between(result: dict, *, per_class: int = 25) -> str:
    """Entity diff between two instants as legible text (P2, DR-37).

    Counts first, then one capped section per class (the render caps at
    `per_class` entries with an explicit "... and N more" tail — the JSON
    report is complete). Cross-id moves name both spellings; `uncompared`
    ids are presence-only by construction.
    """
    c = result["counts"]
    head = [
        f"store            {result['store']}  (branch {result['branch']})",
        f"t1               {result['t1']}",
        f"t2               {result['t2']}",
        (
            f"scope            {result['scope']}"
            if result["scope"] is not None
            else "scope            (whole universe)"
        ),
        (
            f"changed          added={c['added']}  removed={c['removed']}  "
            f"modified={c['modified']}  moved={c['moved']}  "
            f"uncompared={c['uncompared']}  "
            f"unmodified={result['unmodified']}"
        ),
        (
            f"ids              normalized across H-11 respelling: "
            f"{result['normalized_groups']} merged groups"
            if result["normalized_ids"]
            else "ids              single spelling (no H-11 merge)"
        ),
    ]

    def fmt_span(span) -> str:
        if span is None:
            return ""
        return f"  @{span[0]}-{span[1]}"

    def entry_added(e: dict) -> str:
        return f"  + {e['id']}{fmt_span(e['span'])}"

    def entry_removed(e: dict) -> str:
        return f"  - {e['id']}{fmt_span(e['span'])}"

    def entry_modified(e: dict) -> str:
        return (
            f"  ~ {e['id']}  "
            f"{e['hash_before']} -> {e['hash_after']}"
            f"{fmt_span(e['span_after'])}"
        )

    def entry_moved(e: dict) -> str:
        if "id_before" in e:
            return (
                f"  > {e['id_before']} -> {e['id_after']}"
                f"{fmt_span(e['span_after'])}"
            )
        return f"  > {e['id']}{fmt_span(e['span_after'])}"

    sections = [
        ("added", result["added"], entry_added),
        ("removed", result["removed"], entry_removed),
        ("modified", result["modified"], entry_modified),
        ("moved", result["moved"], entry_moved),
        ("uncompared", result["uncompared"], lambda e: f"  ? {e['id']}"),
    ]
    for name, items, fmt in sections:
        head.append(f"\n{name} ({len(items)}):")
        shown = items[:per_class]
        head += [fmt(e) for e in shown]
        if len(items) > len(shown):
            head.append(f"  ... and {len(items) - len(shown)} more")
    return "\n".join(head)


# ── Edits ─────────────────────────────────────────────────────────────────

def edit(outcome: dict, apply_hint: str = "call again with `dry_run=False`") -> str:
    """A dry-run plan (ending with how to apply it) or an applied result."""
    note = f"Note: {outcome['note']}\n\n" if outcome.get("note") else ""
    plan = outcome["plan"]
    if outcome["result"] is None:
        return note + mutation_plan(plan) + f"\n**To apply:** {apply_hint}."
    return note + mutation_applied(outcome["result"], plan.unverified_sites)


def mutation_error(raw: str, *, update_file: str = "`coderadar_update_file`") -> str:
    """Translate raw engine errors into LLM-actionable prose (F10 fix)."""
    if "StaleIndex" in raw or "stale" in raw.lower():
        return (
            "## Mutation Rejected — Stale Index\n\n"
            "The file changed on disk after it was indexed, so the planned "
            "span no longer lines up. Nothing was written.\n\n"
            f"**Next step:** run {update_file} on the file (or "
            "re-analyze), then retry the mutation.\n\n"
            f"<details>Raw error: `{raw[:300]}`</details>"
        )
    if "RejectedPolicy" in raw or "policy" in raw.lower():
        return (
            "## Mutation Rejected — Policy\n\n"
            "The target path is outside the `[mutation] allow` list. "
            "Nothing was written.\n\n"
            "**Next step:** pick a target under an allowed root, or ask the "
            "user to extend the allow list.\n\n"
            f"<details>Raw error: `{raw[:300]}`</details>"
        )
    if "SpanOutOfBounds" in raw or "out of bounds" in raw.lower():
        return (
            "## Mutation Failed — Span Mismatch\n\n"
            "The computed edit span fell outside the file — likely a stale "
            "concept or an off-by-one in the planner. Nothing was written "
            "(rollback confirmed).\n\n"
            "**Next step:** update the file in the graph and retry; if it "
            "persists, report it with the entity id.\n\n"
            f"<details>Raw error: `{raw[:300]}`</details>"
        )
    if "ParseError" in raw or "syntax" in raw.lower():
        return (
            "## Mutation Failed — Syntax\n\n"
            "The edited file did not re-parse, so the change was rolled "
            "back. Nothing was written.\n\n"
            f"<details>Raw error: `{raw[:300]}`</details>"
        )
    return f"Mutation failed: {raw}"


def mutation_plan(plan: Any) -> str:
    """A MutationPlan (dry run): id, affected files, diff, unverified sites."""
    lines = [f"## Mutation Plan: `{plan.tool}` (DRY RUN)", ""]
    lines.append(f"- **Plan ID:** `{plan.id}`")
    lines.append(f"- **Affected files:** {len(plan.affected_files)}")

    if plan.diff_preview:
        lines.append("")
        lines.append("### Diff Preview")
        lines.append("```diff")
        lines.extend(plan.diff_preview.split("\n")[:60])
        if len(plan.diff_preview.split("\n")) > 60:
            lines.append("...")
        lines.append("```")

    if plan.unverified_sites:
        lines.append("")
        lines.append(
            f"⚠️ **WARNING: {len(plan.unverified_sites)} call site(s) could not be "
            f"verified/rewritten. Manual review required.**"
        )
        for site in plan.unverified_sites[:10]:
            if isinstance(site, dict):
                where = f"{site.get('file', '?')}:{site.get('line', 0)}"
                lines.append(
                    f"- `{where}` — {site.get('reason', '')}"
                    + (f" (`{site['snippet']}`)" if site.get("snippet") else "")
                )
            else:
                lines.append(f"- `{site}`")

    if plan.warnings:
        lines.append("")
        lines.append("### Warnings")
        for w in plan.warnings:
            lines.append(f"- ⚠ {w}")

    return "\n".join(lines)


def _result_field(result: Any, name: str, default: Any = None) -> Any:
    if isinstance(result, dict):
        return result.get(name, default)
    return getattr(result, name, default)


def _format_mutation_failure(failure: Any) -> str | None:
    if failure is None:
        return None
    stage = _result_field(failure, "stage", "?")
    code = _result_field(failure, "code", "?")
    message = _result_field(failure, "message", "")
    return f"{stage}/{code} — {message}"


def mutation_applied(result: Any, unverified_sites: list | None = None) -> str:
    """A MutationResult — truthfully, whatever the outcome.

    BUGS_QUIRKS #2: this used to print "## Mutation Applied" and "Graph has
    been updated" even for rejections, while a separate status line said
    RejectedPolicy and the file was untouched. The header, the state claims,
    the failure, the per-file outcomes, the sync summary, and the status now
    derive from one source. "Graph updated: yes" appears only when the
    result itself proves required synchronization completed.
    """
    status = str(_result_field(result, "status", ""))
    files_written = list(_result_field(result, "files_written", []) or [])
    syntax_errors = list(_result_field(result, "syntax_errors", []) or [])
    file_outcomes = list(_result_field(result, "files", []) or [])
    sync = _result_field(result, "sync", None)
    sync_state = _result_field(sync, "state", None) if sync is not None else None
    applied = status == "Applied"
    # A bare status without a sync object predates the sync contract. Do not
    # downgrade legacy Applied renderings; any new result carries its sync.
    graph_updated = applied and (sync is None or sync_state == "Synchronized")

    header = {
        "Applied": "## Mutation Applied",
        "RolledBack": "## Mutation Rolled Back",
        "RejectedStale": "## Mutation Rejected — Stale",
        "RejectedPolicy": "## Mutation Rejected — Policy",
        "ApplyIncomplete": "## Mutation Incomplete — Graph Sync Failed",
        "RollbackIncomplete": "## Mutation Incomplete — Rollback Incomplete",
    }.get(status, f"## Mutation Result — {status or 'Unknown'}")

    lines = [header, ""]
    lines.append(f"- **Status:** {status}")
    lines.append(f"- **File written:** {'yes' if files_written else 'no'}")
    if graph_updated:
        lines.append("- **Graph updated:** yes")
    elif applied or status in ("ApplyIncomplete", "RollbackIncomplete"):
        lines.append("- **Graph updated:** no — synchronization did not complete")
    else:
        lines.append("- **Graph updated:** no — nothing changed")
    if files_written:
        lines.append(f"- **Files written:** {len(files_written)}")
        for f in files_written:
            lines.append(f"  - `{f}`")
    failure_text = _format_mutation_failure(_result_field(result, "failure", None))
    if failure_text is None:
        failure_text = _format_mutation_failure(_result_field(result, "primary", None))
    if failure_text:
        lines.append(f"- **Failure:** {failure_text}")
    if file_outcomes:
        lines.append(f"- **File outcomes:** {len(file_outcomes)}")
        for entry in file_outcomes:
            state = _result_field(entry, "state", "?")
            name = _result_field(entry, "file", "?")
            detail = _format_mutation_failure(_result_field(entry, "error", None))
            recovery = _result_field(entry, "recovery_path", None)
            text = f"  - `{name}` — {state}"
            if detail:
                text += f" ({detail})"
            if recovery:
                text += f" [recovery: `{recovery}`]"
            lines.append(text)
    if sync is not None and sync_state is not None:
        lines.append(f"- **Sync:** {sync_state}")
        for error in list(_result_field(sync, "errors", []) or [])[:5]:
            if isinstance(error, dict):
                lines.append(
                    f"  - `{error.get('file', '?')}` — "
                    f"{error.get('stage', '?')}/{error.get('code', '?')} — "
                    f"{error.get('message', '')}"
                )
            else:
                lines.append(f"  - {error}")
        for warning in list(_result_field(sync, "warnings", []) or [])[:5]:
            if isinstance(warning, dict):
                lines.append(
                    f"  - warning `{warning.get('file', '?')}` — "
                    f"{warning.get('stage', '?')}/{warning.get('code', '?')} — "
                    f"{warning.get('message', '')}"
                )
            else:
                lines.append(f"  - warning: {warning}")
    if syntax_errors:
        lines.append(f"- **Syntax errors:** {len(syntax_errors)}")
        for e in syntax_errors[:5]:
            if isinstance(e, dict):
                where = f"{e.get('file', '?')}:{e.get('line', 0)}:{e.get('column', 0)}"
                lines.append(f"  - `{where}` — {e.get('message', '')}")
            else:
                lines.append(f"  - {e}")
    recovery_paths: list[str] = []
    for entry in file_outcomes:
        recovery = _result_field(entry, "recovery_path", None)
        if recovery and recovery not in recovery_paths:
            recovery_paths.append(str(recovery))
    backup_path = _result_field(result, "backup_path", None)
    if backup_path and backup_path not in recovery_paths:
        recovery_paths.append(str(backup_path))
    if backup_path:
        lines.append(f"- **Backup:** `{backup_path}`")
    if recovery_paths and status in ("ApplyIncomplete", "RollbackIncomplete"):
        lines.append(f"- **Recovery paths:** {len(recovery_paths)}")
        for recovery in recovery_paths:
            lines.append(f"  - `{recovery}`")
    if not applied:
        lines.append("")
        if status == "RejectedStale":
            lines.append(
                "The file changed since planning — call the plan tool again to "
                "re-read the current content, then apply the fresh plan."
            )
        elif status == "ApplyIncomplete":
            lines.append(
                "The valid source was left in place, but graph or persistence "
                "synchronization did not complete. Repair the named sync problem "
                "with `coderadar_update_file`/`coderadar_reindex`; do not blindly "
                "apply the old plan."
            )
        elif status == "RollbackIncomplete":
            lines.append(
                "Compensation or restored-state synchronization could not be proven "
                "complete. Stop automatic retries, inspect the per-file states and "
                "retained recovery paths above, recover manually, then resync."
            )
        else:
            lines.append("No changes were kept. Address the reason above and re-plan.")
    if unverified_sites:
        lines.append("")
        lines.append(
            f"⚠️ **WARNING: {len(unverified_sites)} call site(s) could not be "
            f"verified/rewritten. Manual review required.**"
        )
        for site in unverified_sites[:10]:
            lines.append(f"- `{site}`")
    return "\n".join(lines)


# ── Index lifecycle ───────────────────────────────────────────────────────

def reindex(result: dict) -> str:
    stats = result["stats"]
    lines = [
        "## Reindex Complete",
        "",
        f"- **Files:** {stats.get('file_count', 0)}",
        f"- **Modules:** {stats.get('modules', 0)}",
        f"- **Classes:** {stats.get('classes', 0)}",
        f"- **Functions:** {stats.get('functions', 0)}",
        f"- **Call edges:** {stats.get('call_edges', 0)}",
    ]
    if "embeddings" in result:
        lines.append("")
        lines.append(f"- **Embeddings generated:** {result['embeddings'].get('generated', 0)}")
        lines.append(f"- **Embeddings cached:** {result['embeddings'].get('cached', 0)}")
    elif "embeddings_error" in result:
        lines.append("")
        lines.append(f"- **Embeddings:** failed — {result['embeddings_error']}")
    # H-12: the index is sound and the counts above are real, so this is a
    # warning rather than a failure — but it must be impossible to miss.
    if "edge_persist_error" in result:
        lines += [
            "",
            (
                "> **Edges are INCOMPLETE for this generation.** Edge "
                "persistence failed part way through, so some edges were "
                "never written (concepts and blobs are unaffected). "
                "Re-run the reindex."
            ),
            "",
            f"> Engine said: `{result['edge_persist_error']}`",
        ]
    return "\n".join(lines)


def update_file(file_path: str, report: Any, from_content: bool) -> str:
    if getattr(report, "removed", False):
        return (
            f"## File Removed\n\n"
            f"- **File:** `{file_path}`\n"
            f"- Not on disk any more: {report.entities_removed} entit"
            f"{'y' if report.entities_removed == 1 else 'ies'} dropped from the graph.\n"
        )
    if not report.fully_applied:
        # tree-sitter recovers rather than failing, so the graph did take
        # entities from the file — just not reliably the ones inside the
        # region it had to recover from.
        return (
            f"## Update Incomplete\n\n"
            f"- **File:** `{file_path}`\n"
            f"- **Parse quality:** {report.parse_quality}\n"
            f"- **Parse errors:** {report.parse_errors}\n"
            f"\nThe file was indexed from a recovered parse — entities in "
            f"the broken region may be missing or wrong. Fix the syntax "
            f"and update again.\n"
        )
    return (
        f"## File Updated\n\n"
        f"- **File:** `{file_path}`\n"
        f"- Graph refreshed from {'provided content' if from_content else 'disk'}.\n"
    )


def status(result: dict) -> str:
    lines = [f"## Project: `{result['root']}`", ""]
    config = result["config"]
    lines.append(f"- **Config:** `{config}`" if config else "- **Config:** none")
    store = result["store"]
    if store:
        fresh = result.get("store_fresh")
        state = "" if fresh is None else (" (fresh)" if fresh else
                                          " (older than some source files)")
        lines.append(f"- **Store:** `{store}`{state}")
    else:
        lines.append("- **Store:** none — run `coderadar init` to create one")
    stats = result.get("stats")
    if not result["loaded"] or stats is None:
        lines.append("- **Index:** not loaded")
        return "\n".join(lines)
    age = result.get("age_seconds")
    when = "" if age is None else (f", synced {age / 60:.0f} min ago" if age >= 60
                                   else ", synced just now")
    lines.append(f"- **Index:** loaded{when}")
    lines.append("")
    for key in ("file_count", "modules", "classes", "functions", "imports",
                "constants", "call_edges"):
        if key in stats:
            lines.append(f"- {key.replace('_', ' ')}: {stats[key]}")
    return "\n".join(lines)
