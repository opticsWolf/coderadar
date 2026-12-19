//! Text renderers for the data-only `ops` results.
//!
//! `py_agent/src/coderadar/render.py` renders these from data alone; the CLI
//! used to print their rows as JSON. The ports below follow the reference
//! exactly (same headings, widths and empty-state sentences) and are used by
//! both the CLI text output and the public `coderadar.render` surface.

use serde_json::Value;

use crate::render_remaining::{
    pad_left, pad_right, py_str, truncate_chars, truthy, value_i64, why_lines,
};

fn number_at(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn string_at(value: &Value, key: &str) -> Option<String> {
    value.get(key).map(py_str)
}

/// `Option<&Value>::filter` hands the predicate a `&&Value`; name the
/// deref so the call stays a function item (clippy rejects the closure form).
fn is_truthy(value: &&Value) -> bool {
    truthy(value)
}

fn joined(value: &Value, key: &str) -> Vec<Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn title_word(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Python's `f"{value:g}"` — 6 significant digits, trailing zeros trimmed.
fn py_g(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let exponent = value.abs().log10().floor() as i32;
    let text = if !(-4..6).contains(&exponent) {
        format!("{value:.5e}")
    } else {
        format!("{value:.*}", (5 - exponent).max(0) as usize)
    };
    let (mantissa, exponent) = match text.split_once('e') {
        Some((mantissa, exponent)) => (mantissa.to_string(), Some(exponent.to_string())),
        None => (text, None),
    };
    let mantissa = mantissa
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string();
    match exponent {
        Some(exponent) => format!("{mantissa}e{exponent}"),
        None => mantissa,
    }
}

/// `module_children` (`render.py:75`).
pub fn module_children(result: &Value) -> Result<String, String> {
    let categories = ["classes", "functions", "imports", "constants"];
    let total: usize = categories
        .iter()
        .map(|category| joined(result, category).len())
        .sum();
    let module_id = string_at(result, "module_id").unwrap_or_else(|| "?".to_string());
    let mut lines = vec![
        format!("## Module: `{module_id}`"),
        format!("{total} children"),
        String::new(),
    ];
    for category in categories {
        let items = joined(result, category);
        if items.is_empty() {
            continue;
        }
        lines.push(format!("### {} ({})", title_word(category), items.len()));
        for item in &items {
            let name = item
                .get("name")
                .map(py_str)
                .or_else(|| item.get("id").map(py_str))
                .unwrap_or_else(|| "?".to_string());
            let line_no = item
                .get("line")
                .or_else(|| item.get("start_line"))
                .filter(is_truthy)
                .map(py_str)
                .unwrap_or_default();
            let extra = if line_no.is_empty() {
                String::new()
            } else {
                format!(" (line {line_no})")
            };
            let id = item.get("id").map(py_str).unwrap_or_default();
            lines.push(format!("- `{name}`{extra} — `{id}`"));
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

/// `resolve` (`render.py:87`).
pub fn resolve(result: &Value, search: &str) -> Result<String, String> {
    let name = string_at(result, "name").unwrap_or_else(|| "?".to_string());
    let results = joined(result, "results");
    if result.get("mode").and_then(Value::as_str) == Some("route") {
        if results.is_empty() {
            return Ok(format!(
                "No handler found for route `{name}`. Try {search}."
            ));
        }
        let mut lines = vec![
            format!("## Route Resolution: `{name}`"),
            format!("Found {} handler(s)", results.len()),
            String::new(),
        ];
        for (index, row) in results.iter().enumerate() {
            lines.push(format!(
                "### {}. `{}` ({}) — confidence {:.2}",
                index + 1,
                row.get("name")
                    .map(py_str)
                    .unwrap_or_else(|| "?".to_string()),
                string_at(row, "kind").unwrap_or_else(|| "?".to_string()),
                number_at(row, "confidence"),
            ));
            let id = string_at(row, "id").unwrap_or_else(|| "?".to_string());
            lines.push(format!(
                "- **ID:** `{}`",
                crate::render_support::friendly_entity_id(&id)
            ));
            lines.push(format!(
                "- **File:** `{}`",
                string_at(row, "file_path").unwrap_or_else(|| "?".to_string())
            ));
            if let Some(route) = row.get("route").filter(|value| truthy(value)) {
                lines.push(format!(
                    "- **Route:** `{}`",
                    route
                        .get("name")
                        .map(py_str)
                        .unwrap_or_else(|| "?".to_string())
                ));
            }
            lines.push(String::new());
        }
        return Ok(lines.join("\n"));
    }
    if results.is_empty() {
        return Ok(format!(
            "No framework resolver claimed `{name}`. Try {search} for a broader search."
        ));
    }
    let mut lines = vec![
        format!("## Reference Resolution: `{name}`"),
        format!("Found {} result(s)", results.len()),
        String::new(),
    ];
    for (index, row) in results.iter().enumerate() {
        lines.push(format!(
            "### {}. `{}` ({}) — {} (confidence {:.2})",
            index + 1,
            row.get("name")
                .map(py_str)
                .unwrap_or_else(|| "?".to_string()),
            string_at(row, "kind").unwrap_or_else(|| "?".to_string()),
            string_at(row, "resolved_by").unwrap_or_else(|| "unknown".to_string()),
            number_at(row, "confidence"),
        ));
        let id = string_at(row, "id").unwrap_or_else(|| "?".to_string());
        lines.push(format!(
            "- **ID:** `{}`",
            crate::render_support::friendly_entity_id(&id)
        ));
        lines.push(format!(
            "- **File:** `{}`",
            string_at(row, "file_path").unwrap_or_else(|| "?".to_string())
        ));
        if let Some(signature) = row.get("signature").filter(|value| truthy(value)) {
            lines.push(format!("- **Signature:** `{}`", py_str(signature)));
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

/// `dead_code` (`render.py:123`).
pub fn dead_code(findings: &[Value], min_confidence: f64) -> Result<String, String> {
    if findings.is_empty() {
        return Ok(format!(
            "No dead code found at or above confidence {min_confidence:.2}. This is a clean \
             result for the current index — not an indexing failure."
        ));
    }
    let mut lines = vec![
        format!(
            "## Dead Code — {} finding(s) at confidence >= {min_confidence:.2}",
            findings.len()
        ),
        String::new(),
        "Ranked most-safely-deletable first. Verify each with `affected` before removal."
            .to_string(),
        String::new(),
    ];
    for finding in findings {
        let loc = string_at(finding, "file").unwrap_or_else(|| "?".to_string());
        let line = finding.get("line").map(value_i64).unwrap_or(0);
        let loc_str = if line != 0 {
            format!(" — `{loc}:{line}`")
        } else if loc != "?" {
            format!(" — `{loc}`")
        } else {
            String::new()
        };
        lines.push(format!(
            "- **{}** (`{}`) — {}, {} ({:.2}), ~{} lines{loc_str}",
            string_at(finding, "entity_name").unwrap_or_else(|| "?".to_string()),
            string_at(finding, "entity_id").unwrap_or_else(|| "?".to_string()),
            string_at(finding, "kind").unwrap_or_else(|| "?".to_string()),
            string_at(finding, "tier").unwrap_or_else(|| "?".to_string()),
            number_at(finding, "score"),
            finding.get("removable_lines").map(value_i64).unwrap_or(0),
        ));
        let mut why: Vec<String> = finding
            .get("evidence")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(py_str).collect())
            .unwrap_or_default();
        if let Some(distance) = finding
            .get("nearest_root_distance")
            .filter(|value| !value.is_null())
        {
            why.push(format!("{} hop(s) from a live root", value_i64(distance)));
        }
        if !why.is_empty() {
            lines.push(format!("  - why: {}", why.join("; ")));
        }
    }
    Ok(lines.join("\n"))
}

/// `get_smells` (`render.py:152`).
pub fn get_smells(
    findings: &[Value],
    entity_id: Option<&str>,
    rule_id: Option<&str>,
) -> Result<String, String> {
    if findings.is_empty() {
        let mut scope = Vec::new();
        if let Some(entity_id) = entity_id.filter(|value| !value.is_empty()) {
            scope.push(format!("entity `{entity_id}`"));
        }
        if let Some(rule_id) = rule_id.filter(|value| !value.is_empty()) {
            scope.push(format!("rule={rule_id}"));
        }
        let suffix = if scope.is_empty() {
            String::new()
        } else {
            format!(" for {}", scope.join(" and "))
        };
        return Ok(format!("## Code smells\n\nNo findings{suffix}."));
    }
    let mut lines = vec![
        "## Code smells".to_string(),
        format!("Found {} finding(s)", findings.len()),
        String::new(),
    ];
    for finding in findings {
        let name = finding
            .get("entity_name")
            .filter(is_truthy)
            .map(py_str)
            .or_else(|| finding.get("entity_id").map(py_str))
            .unwrap_or_else(|| "?".to_string());
        lines.push(format!(
            "- **[{}]** `{}` — {name}: {}",
            string_at(finding, "severity").unwrap_or_else(|| "?".to_string()),
            string_at(finding, "rule_id").unwrap_or_else(|| "?".to_string()),
            string_at(finding, "message").unwrap_or_default(),
        ));
        if let Some(signals) = finding.get("signals").and_then(Value::as_object) {
            if !signals.is_empty() {
                let pairs: Vec<String> = signals
                    .iter()
                    .map(|(key, value)| format!("{key}={}", py_g(value.as_f64().unwrap_or(0.0))))
                    .collect();
                lines.push(format!("  - signals: {}", pairs.join(", ")));
            }
        }
    }
    Ok(lines.join("\n"))
}

/// `find_clones` (`render.py:180`).
pub fn find_clones(
    groups: &[Value],
    min_lines: i64,
    min_similarity: f64,
) -> Result<String, String> {
    if groups.is_empty() {
        return Ok(format!(
            "No clone groups found at >= {min_similarity:.2} similarity and >= {min_lines} \
             lines. Clean result — not an indexing failure."
        ));
    }
    let mut lines = vec![
        format!("## Clone Groups — {} group(s)", groups.len()),
        String::new(),
    ];
    for (index, group) in groups.iter().enumerate() {
        lines.push(format!(
            "### Group {} — {}, similarity {:.2}, {}",
            index + 1,
            string_at(group, "clone_type").unwrap_or_else(|| "?".to_string()),
            number_at(group, "similarity"),
            string_at(group, "confidence_tier").unwrap_or_else(|| "?".to_string()),
        ));
        for instance in joined(group, "instances") {
            lines.push(format!(
                "- `{}` ({} @ lines {}-{}, bytes {}..{})",
                string_at(&instance, "entity_id").unwrap_or_else(|| "?".to_string()),
                string_at(&instance, "file").unwrap_or_else(|| "?".to_string()),
                instance.get("start_line").map(value_i64).unwrap_or(0),
                instance.get("end_line").map(value_i64).unwrap_or(0),
                instance.get("span_start").map(value_i64).unwrap_or(0),
                instance.get("span_end").map(value_i64).unwrap_or(0),
            ));
        }
        lines.push(String::new());
    }
    lines.push(
        "Consider extracting shared logic; verify each pair with `explore` before refactoring."
            .to_string(),
    );
    if groups
        .iter()
        .any(|group| group.get("reason").and_then(Value::as_str) == Some("literal-table"))
    {
        lines.push(
            "`literal-table` groups are key/value data that happens to share a shape — a shared \
             data source is usually the fix, not shared logic."
                .to_string(),
        );
    }
    Ok(lines.join("\n"))
}

const SCAFFOLD_ORDER: [&str; 4] = ["placeholder-body", "secret", "comment-marker", "temp-file"];

/// `find_scaffolding` (`render.py:213`).
pub fn find_scaffolding(findings: &[Value], include_secrets: bool) -> Result<String, String> {
    if findings.is_empty() {
        let secrets = if include_secrets {
            " (secrets included)"
        } else {
            ""
        };
        return Ok(format!(
            "No AI scaffolding signals found{secrets}. Clean result — not an indexing failure."
        ));
    }
    let mut sections: Vec<String> = Vec::new();
    let mut n_findings = 0usize;
    for kind in SCAFFOLD_ORDER {
        let items: Vec<&Value> = findings
            .iter()
            .filter(|finding| finding.get("kind").and_then(Value::as_str) == Some(kind))
            .collect();
        if items.is_empty() {
            continue;
        }
        n_findings += items.len();
        sections.push(format!(
            "### {} ({})",
            title_word(&kind.replace('-', " ")),
            items.len()
        ));
        for item in items.iter().take(25) {
            let line = item.get("line").map(value_i64).unwrap_or(0);
            let file = string_at(item, "file").unwrap_or_else(|| "?".to_string());
            let loc = if line != 0 {
                format!("{file}:{line}")
            } else {
                file
            };
            sections.push(format!(
                "- `{loc}` — {}: {}",
                string_at(item, "label").unwrap_or_default(),
                string_at(item, "snippet").unwrap_or_default(),
            ));
        }
        if items.len() > 25 {
            sections.push(format!("- … and {} more", items.len() - 25));
        }
        sections.push(String::new());
    }
    let mut out = vec![
        format!("## Scaffolding Signals — {n_findings} finding(s)"),
        String::new(),
    ];
    out.extend(sections);
    for finding in findings {
        if finding.get("kind").and_then(Value::as_str) == Some("scan-stats") {
            out.push(format!(
                "_{}_",
                string_at(finding, "label").unwrap_or_default()
            ));
        }
    }
    Ok(out.join("\n"))
}

/// `history_of` (`render.py:255`).
pub fn history_of(result: &Value) -> Result<String, String> {
    let versions = joined(result, "versions");
    let mut out = vec![
        format!(
            "file             {}",
            string_at(result, "file").unwrap_or_else(|| "?".to_string())
        ),
        format!(
            "versions         {}",
            value_i64(result.get("count").unwrap_or(&Value::Null))
        ),
        String::new(),
        format!(
            "{} {} {} {} {:>8}",
            pad_right("digest", 10),
            pad_right("valid_from", 28),
            pad_right("valid_to", 28),
            pad_right("parent", 10),
            "bytes"
        ),
    ];
    for version in &versions {
        let mark = if version.get("open").map(truthy).unwrap_or(false) {
            " (open)"
        } else {
            ""
        };
        let digest = string_at(version, "digest").unwrap_or_default();
        let parent = match version.get("parent_digest") {
            Some(Value::Null) | None => String::new(),
            Some(value) => py_str(value),
        };
        let parent = if parent.is_empty() {
            "-".to_string()
        } else {
            truncate_chars(&parent, 8)
        };
        out.push(format!(
            "{} {} {} {} {}{mark}",
            pad_right(&truncate_chars(&digest, 8), 10),
            pad_right(
                &truncate_chars(&string_at(version, "valid_from").unwrap_or_default(), 28),
                28
            ),
            pad_right(
                &truncate_chars(&string_at(version, "valid_to").unwrap_or_default(), 28),
                28
            ),
            pad_right(&parent, 10),
            pad_left(
                &value_i64(version.get("size_bytes").unwrap_or(&Value::Null)).to_string(),
                8
            ),
        ));
    }
    Ok(out.join("\n"))
}

/// `as_of` (`render.py:395`).
pub fn as_of(
    result: &Value,
    example: Option<&str>,
    query: &str,
    search: &str,
) -> Result<String, String> {
    let timestamp = string_at(result, "timestamp").unwrap_or_else(|| "?".to_string());
    let example = example.map(str::to_string).unwrap_or_else(|| {
        format!("coderadar_as_of(timestamp=\"{timestamp}\", symbols=[\"User\"])")
    });
    let names = joined(result, "names");
    if names.is_empty() {
        return Ok([
            format!("## Snapshot at `{timestamp}`"),
            String::new(),
            format!(
                "Pass `symbols` to look entities up as they were at this timestamp — for \
                 example {example}."
            ),
            String::new(),
            format!(
                "Only symbol lookup is reconstructed from the ledger. {query} and {search} \
                 always run against the current index."
            ),
        ]
        .join("\n"));
    }
    let mut lines = vec![format!("## Snapshot at `{timestamp}`"), String::new()];
    match result.get("basis").and_then(Value::as_str) {
        Some("git-history") => {
            let commit = truncate_chars(&string_at(result, "commit").unwrap_or_default(), 12);
            let horizon = string_at(result, "horizon").unwrap_or_default();
            lines.push(format!(
                "*From git history:* commit `{commit}`, the last one at or before this instant — \
                 it predates the store's horizon `{horizon}`, which is where recorded \
                 observation begins."
            ));
            lines.push(String::new());
        }
        Some("valid") => {
            lines.push(
                "*From the valid axis:* the ledger's own intervals, so this is what was true \
                 in the repository at this instant - no horizon and no commit index are \
                 involved."
                    .to_string(),
            );
            lines.push(String::new());
        }
        Some("recorded") => {
            if let Some(horizon) = result.get("horizon").filter(|value| truthy(value)) {
                lines.push(format!(
                    "*From the recorded ledger:* this instant is at or after the store's \
                     horizon `{}`, so the fold answers what was recorded by then.",
                    py_str(horizon)
                ));
                lines.push(String::new());
            }
        }
        _ => {}
    }
    let entities = result.get("entities").and_then(Value::as_object);
    for name_value in &names {
        let name = py_str(name_value);
        let entity = entities.and_then(|map| map.get(&name)).filter(is_truthy);
        match entity {
            Some(entity) => {
                lines.push(format!(
                    "**{}** ({})",
                    string_at(entity, "name").unwrap_or_else(|| name.clone()),
                    string_at(entity, "kind").unwrap_or_else(|| "?".to_string())
                ));
                lines.push(format!(
                    "- File: `{}`",
                    string_at(entity, "file_path").unwrap_or_else(|| "?".to_string())
                ));
                if let Some(signature) = entity.get("signature").filter(|value| truthy(value)) {
                    lines.push(format!("- Signature: `{}`", py_str(signature)));
                }
            }
            None => lines.push(format!("`{name}` — not found at {timestamp}")),
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

/// `verify_history` (`render.py:451`).
pub fn verify_history(result: &Value, offenders: i64) -> Result<String, String> {
    fn coverage(counts: &Value) -> f64 {
        let total: i64 = counts
            .as_object()
            .map(|map| map.values().map(value_i64).sum())
            .unwrap_or(0);
        if total == 0 {
            return 0.0;
        }
        value_i64(counts.get("ok").unwrap_or(&Value::Null)) as f64 / total as f64 * 100.0
    }

    let window = joined(result, "window");
    let mut out = vec![
        format!(
            "store            {}  (branch {})",
            string_at(result, "store").unwrap_or_else(|| "?".to_string()),
            string_at(result, "branch").unwrap_or_else(|| "?".to_string())
        ),
        format!(
            "window           {} .. {}",
            window.first().map(py_str).unwrap_or_default(),
            window.get(1).map(py_str).unwrap_or_default()
        ),
        format!(
            "generations      {} sampled of {}",
            value_i64(result.get("sampled").unwrap_or(&Value::Null)),
            value_i64(result.get("total_generations").unwrap_or(&Value::Null))
        ),
        String::new(),
        format!(
            "{} {} {} {} {} {} {}",
            pad_right("generation", 28),
            pad_left("files", 6),
            pad_left("ok", 6),
            pad_left("no_digest", 10),
            pad_left("unresolv", 9),
            pad_left("mismatch", 9),
            pad_left("cov%", 7)
        ),
    ];
    for generation in joined(result, "generations") {
        let counts = generation.get("counts").cloned().unwrap_or(Value::Null);
        out.push(format!(
            "{} {} {} {} {} {} {}%",
            pad_right(
                &truncate_chars(&string_at(&generation, "timestamp").unwrap_or_default(), 28),
                28
            ),
            pad_left(
                &value_i64(generation.get("modules").unwrap_or(&Value::Null)).to_string(),
                6
            ),
            pad_left(
                &value_i64(counts.get("ok").unwrap_or(&Value::Null)).to_string(),
                6
            ),
            pad_left(
                &value_i64(counts.get("no_digest").unwrap_or(&Value::Null)).to_string(),
                10
            ),
            pad_left(
                &value_i64(counts.get("unresolvable").unwrap_or(&Value::Null)).to_string(),
                9
            ),
            pad_left(
                &value_i64(counts.get("digest_mismatch").unwrap_or(&Value::Null)).to_string(),
                9
            ),
            pad_left(&format!("{:.1}", coverage(&counts)), 6),
        ));
    }
    let totals = result.get("totals").cloned().unwrap_or(Value::Null);
    out.extend([
        String::new(),
        format!(
            "totals (file-generations)  ok={}  no_digest={}  unresolvable={}  mismatch={}  \
             malformed={}",
            value_i64(totals.get("ok").unwrap_or(&Value::Null)),
            value_i64(totals.get("no_digest").unwrap_or(&Value::Null)),
            value_i64(totals.get("unresolvable").unwrap_or(&Value::Null)),
            value_i64(totals.get("digest_mismatch").unwrap_or(&Value::Null)),
            value_i64(totals.get("digest_malformed").unwrap_or(&Value::Null)),
        ),
        format!(
            "byte coverage              {:.1}%",
            number_at(result, "byte_coverage_pct")
        ),
        format!(
            "distinct digests checked   {}",
            value_i64(result.get("distinct_digests").unwrap_or(&Value::Null))
        ),
    ]);
    if offenders != 0 {
        let mut outcomes: Vec<(String, Vec<String>)> = Vec::new();
        if let Some(sample) = result.get("offender_sample").and_then(Value::as_object) {
            for (outcome, paths) in sample {
                let paths: Vec<String> = paths
                    .as_array()
                    .map(|items| items.iter().map(py_str).collect())
                    .unwrap_or_default();
                outcomes.push((outcome.clone(), paths));
            }
        }
        outcomes.sort_by(|left, right| left.0.cmp(&right.0));
        let distinct = result
            .get("offender_distinct")
            .cloned()
            .unwrap_or(Value::Null);
        for (outcome, paths) in outcomes {
            let total = value_i64(distinct.get(&outcome).unwrap_or(&Value::Null));
            let shown: Vec<&String> = paths.iter().take(offenders.max(0) as usize).collect();
            let shown_count = shown.len() as i64;
            out.push(format!("\n{outcome} ({total} distinct files):"));
            out.extend(shown.into_iter().map(|path| format!("  {path}")));
            if total > shown_count {
                out.push(format!("  ... and {} more", total - shown_count));
            }
        }
    }
    Ok(out.join("\n"))
}

/// `update_file` (`render.py:516`).
pub fn update_file(file_path: &str, report: &Value, from_content: bool) -> Result<String, String> {
    if report.get("removed").map(truthy).unwrap_or(false) {
        let removed = value_i64(report.get("entities_removed").unwrap_or(&Value::Null));
        let noun = if removed == 1 { "y" } else { "ies" };
        return Ok(format!(
            "## File Removed\n\n- **File:** `{file_path}`\n- Not on disk any more: {removed} \
             entit{noun} dropped from the graph.\n"
        ));
    }
    if !report.get("fully_applied").map(truthy).unwrap_or(false) {
        return Ok(format!(
            "## Update Incomplete\n\n- **File:** `{file_path}`\n- **Parse quality:** {}\n- \
             **Parse errors:** {}\n\nThe file was indexed from a recovered parse — entities in \
             the broken region may be missing or wrong. Fix the syntax and update again.\n",
            string_at(report, "parse_quality").unwrap_or_else(|| "?".to_string()),
            value_i64(report.get("parse_errors").unwrap_or(&Value::Null)),
        ));
    }
    Ok(format!(
        "## File Updated\n\n- **File:** `{file_path}`\n- Graph refreshed from {}.\n",
        if from_content {
            "provided content"
        } else {
            "disk"
        }
    ))
}

/// `search` (`render.py:44`).
///
/// The exact counterpart of the CLI-normalized `render::search`, which is
/// the CLI: this one renders friendly ids and the annotations that explain a
/// hit.
pub fn search(
    query: &str,
    kind: Option<&str>,
    results: &[Value],
    search_similar: &str,
    explore: &str,
) -> Result<String, String> {
    if results.is_empty() {
        return crate::render_remaining::search_miss(
            query.to_string(),
            kind.map(str::to_string),
            search_similar.to_string(),
            explore.to_string(),
        );
    }
    let mut lines = vec![
        format!("## Search: `{query}`"),
        format!("Found {} result(s)", results.len()),
        String::new(),
    ];
    for (index, entity) in results.iter().enumerate() {
        lines.push(format!(
            "### {}. `{}` ({})",
            index + 1,
            entity
                .get("name")
                .map(py_str)
                .unwrap_or_else(|| "?".to_string()),
            entity
                .get("kind")
                .map(py_str)
                .unwrap_or_else(|| "?".to_string()),
        ));
        let id = string_at(entity, "id").unwrap_or_else(|| "?".to_string());
        lines.push(format!(
            "- **ID:** `{}`",
            crate::render_support::friendly_entity_id(&id)
        ));
        lines.push(format!(
            "- **File:** `{}`",
            string_at(entity, "file_path").unwrap_or_else(|| "?".to_string())
        ));
        if let Some(start_line) = entity.get("start_line").filter(|value| truthy(value)) {
            lines.push(format!("- **Line:** {}", py_str(start_line)));
        }
        if let Some(doc) = entity.get("docstring").filter(|value| truthy(value)) {
            let text = py_str(doc);
            let shortened = truncate_chars(&text, 200);
            let ellipsis = if text.chars().count() > 200 {
                "..."
            } else {
                ""
            };
            lines.push(format!("- **Docstring:** {shortened}{ellipsis}"));
        }
        if let Some(signature) = entity.get("signature").filter(|value| truthy(value)) {
            lines.push(format!("- **Signature:** `{}`", py_str(signature)));
        }
        let notes = entity
            .get("notes")
            .and_then(Value::as_array)
            .cloned()
            .filter(|items| !items.is_empty());
        if let Some(notes) = notes {
            lines.extend(why_lines(&notes, "")?);
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

/// `query` (`render.py:100`). `limit` `None` prints every row.
pub fn query(query: &str, rows: &[Value], limit: Option<i64>) -> Result<String, String> {
    if rows.is_empty() {
        return Ok(format!("Query `{query}` returned no results."));
    }
    let shown: Vec<&Value> = match limit {
        None => rows.iter().collect(),
        Some(limit) => rows
            .iter()
            .take(usize::try_from(limit.max(0)).unwrap_or(0))
            .collect(),
    };
    let mut lines = vec![
        format!("## Query: `{query}`"),
        format!("Found {} result(s)", rows.len()),
        String::new(),
    ];
    for (index, row) in shown.iter().enumerate() {
        let name = row
            .get("name")
            .map(py_str)
            .or_else(|| row.get("id").map(py_str))
            .unwrap_or_else(|| "?".to_string());
        let kind = row
            .get("kind")
            .map(py_str)
            .or_else(|| row.get("entity_type").map(py_str))
            .unwrap_or_else(|| "?".to_string());
        let file = crate::render_support::display_file(row)?;
        let id = row
            .get("id")
            .map(py_str)
            .or_else(|| row.get("entity_id").map(py_str))
            .unwrap_or_default();
        let start_line = row
            .get("start_line")
            .or_else(|| row.get("line"))
            .filter(|value| truthy(value))
            .map(py_str)
            .unwrap_or_default();
        lines.push(format!("{}. `{name}` ({kind}) — `{file}`", index + 1));
        if !id.is_empty() {
            lines.push(format!("   ID: `{id}`"));
        }
        if !start_line.is_empty() {
            lines.push(format!("   Line: {start_line}"));
        }
        if let Some(signature) = row.get("signature").filter(|value| truthy(value)) {
            lines.push(format!("   Signature: `{}`", py_str(signature)));
        }
    }
    if rows.len() > shown.len() {
        lines.push(format!("... and {} more", rows.len() - shown.len()));
    }
    Ok(lines.join("\n"))
}

/// One row per caller/callee result (`render.py:_caller_rows`).
fn caller_rows(results: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    for row in results {
        let rid = row
            .get("id")
            .map(py_str)
            .or_else(|| row.get("entity_id").map(py_str))
            .unwrap_or_else(|| "?".to_string());
        if rid.starts_with("external::") {
            lines.push(format!("- `{rid}` (external)"));
            continue;
        }
        let file = ["file", "file_path", "path"]
            .iter()
            .filter_map(|key| row.get(*key))
            .find(|value| truthy(value))
            .map(py_str)
            .or_else(|| {
                rid.split_once("::")
                    .map(|(head, _)| head.to_string())
                    .filter(|head| !head.is_empty())
            })
            .unwrap_or_else(|| "?".to_string());
        let line = row
            .get("line")
            .map(py_str)
            .unwrap_or_else(|| "?".to_string());
        lines.push(format!("- `{rid}` (`{file}`:{line})"));
    }
    lines
}

/// `callers` (`render.py:14`).
pub fn callers(entity_id: &str, results: &[Value]) -> String {
    let mut lines = vec![
        format!("## Callers of `{entity_id}` ({})", results.len()),
        String::new(),
    ];
    lines.extend(caller_rows(results));
    lines.join("\n")
}

/// `callees` (`render.py:21`).
pub fn callees(entity_id: &str, results: &[Value]) -> String {
    let mut lines = vec![
        format!("## Callees from `{entity_id}` ({})", results.len()),
        String::new(),
    ];
    lines.extend(caller_rows(results));
    lines.join("\n")
}

/// `node` (`render.py:49`).
pub fn node(entity: &Value) -> Result<String, String> {
    let id = string_at(entity, "id").unwrap_or_else(|| "?".to_string());
    let mut lines = vec![
        format!(
            "## {}",
            string_at(entity, "name").unwrap_or_else(|| "?".to_string())
        ),
        String::new(),
        format!(
            "- **ID:** `{}`",
            crate::render_support::friendly_entity_id(&id)
        ),
        format!(
            "- **Kind:** {}",
            string_at(entity, "kind").unwrap_or_else(|| "?".to_string())
        ),
        format!(
            "- **File:** `{}`",
            string_at(entity, "file_path").unwrap_or_else(|| "?".to_string())
        ),
    ];
    let start = entity.get("start_line").filter(|value| truthy(value));
    let end = entity.get("end_line").filter(|value| truthy(value));
    if let (Some(start), Some(end)) = (start, end) {
        lines.push(format!(
            "- **Lines:** {}–{} ({} lines)",
            py_str(start),
            py_str(end),
            value_i64(end) - value_i64(start) + 1
        ));
    }
    if let Some(docstring) = entity.get("docstring").filter(|value| truthy(value)) {
        lines.push(format!("\n```\n{}\n```", py_str(docstring)));
    }
    if let Some(signature) = entity.get("signature").filter(|value| truthy(value)) {
        lines.push(format!("\n**Signature:** `{}`", py_str(signature)));
    }
    if let Some(decorators) = entity.get("decorators").and_then(Value::as_array) {
        if !decorators.is_empty() {
            let joined = decorators
                .iter()
                .map(|decorator| format!("`{}`", py_str(decorator)))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("\n**Decorators:** {joined}"));
        }
    }
    if let Some(grammar) = entity.get("grammar_kind").filter(|value| truthy(value)) {
        lines.push(format!("\n**Grammar kind:** `{}`", py_str(grammar)));
    }
    for (key, title) in [("callers", "Callers"), ("callees", "Callees")] {
        let items: Vec<Value> = entity
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            continue;
        }
        lines.push(format!("\n## {title} ({})", items.len()));
        for item in items.iter().take(15) {
            let name = item
                .get("name")
                .map(py_str)
                .or_else(|| item.get("id").map(py_str))
                .unwrap_or_else(|| "?".to_string());
            lines.push(format!(
                "- `{name}` ({})",
                string_at(item, "kind").unwrap_or_else(|| "?".to_string())
            ));
        }
    }
    Ok(lines.join("\n"))
}

/// `affected` (`render.py:74`).
pub fn affected(entity_id: &str, result: &Value) -> Result<String, String> {
    let depths = result
        .get("depths")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let central: Vec<String> = result
        .get("central_ids")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(py_str).collect())
        .unwrap_or_default();
    let mut ordered: Vec<(i64, Vec<Value>)> = depths
        .iter()
        .map(|(key, value)| {
            (
                key.parse::<i64>().unwrap_or(0),
                value.as_array().cloned().unwrap_or_default(),
            )
        })
        .collect();
    ordered.sort_by_key(|(depth, _)| *depth);
    let total: usize = ordered.iter().map(|(_, rows)| rows.len()).sum();
    let mut lines = vec![
        format!(
            "## Affected by `{}`",
            result
                .get("entity")
                .and_then(|entity| entity.get("name"))
                .map(py_str)
                .unwrap_or_else(|| "?".to_string())
        ),
        String::new(),
        format!(
            "Transitive impact for `{entity_id}` (max depth: {})",
            value_i64(result.get("max_depth").unwrap_or(&Value::Null))
        ),
        format!("**Total dependents:** {total}"),
        String::new(),
    ];
    if total == 0 {
        lines.push("No dependents found. Nothing calls this entity.".to_string());
        return Ok(lines.join("\n"));
    }
    for (depth, rows) in ordered {
        let indent = "  ".repeat(usize::try_from(depth.max(0)).unwrap_or(0));
        lines.push(format!("**Depth {depth}** ({}):", rows.len()));
        for row in rows.iter().take(20) {
            let id = string_at(row, "id").unwrap_or_else(|| "?".to_string());
            let friendly = crate::render_support::friendly_entity_id(&id);
            let mark = if central.iter().any(|central| central == &friendly) {
                " ⭐"
            } else {
                ""
            };
            lines.push(format!(
                "{indent}- `{}` ({}) — `{friendly}`{mark}",
                string_at(row, "name").unwrap_or_else(|| "?".to_string()),
                string_at(row, "kind").unwrap_or_else(|| "?".to_string())
            ));
        }
        if rows.len() > 20 {
            lines.push(format!("{indent}  ... and {} more", rows.len() - 20));
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

/// `explore` (`render.py:600`).
pub fn explore(result: &Value) -> Result<String, String> {
    let mut lines: Vec<String> = Vec::new();
    let stale = result
        .get("stale_files")
        .cloned()
        .filter(truthy)
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let referenced: Vec<String> = stale
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("path").map(py_str))
                .collect()
        })
        .unwrap_or_default();
    let banner = crate::render_remaining::stale_banner(stale, referenced)?;
    if !banner.is_empty() {
        lines.push(banner);
    }
    for file in joined(result, "files") {
        let entities = file
            .get("entities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let names = entities
            .iter()
            .take(10)
            .map(|entity| {
                format!(
                    "{}({})",
                    string_at(entity, "name").unwrap_or_else(|| "?".to_string()),
                    string_at(entity, "kind").unwrap_or_else(|| "?".to_string())
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "**{}** — {names}",
            string_at(&file, "file_path").unwrap_or_else(|| "?".to_string())
        ));
        lines.push(String::new());
        for entity in &entities {
            if let Some(source) = entity.get("source").filter(|value| truthy(value)) {
                lines.push(py_str(source));
                lines.push(String::new());
            }
        }
    }
    let mut relations = Vec::new();
    for relationship in joined(result, "relationships") {
        let other = string_at(&relationship, "other_name").unwrap_or_else(|| "?".to_string());
        let entity = string_at(&relationship, "entity_name").unwrap_or_else(|| "?".to_string());
        if relationship.get("kind").and_then(Value::as_str) == Some("caller") {
            relations.push(format!("- `{other}` ←\u{2500}\u{2500}[caller] `{entity}`"));
        } else {
            relations.push(format!("- `{entity}` \u{2500}\u{2500}→[callee] `{other}`"));
        }
    }
    if !relations.is_empty() {
        lines.push("## Relationships".to_string());
        lines.extend(relations);
    }
    crate::render_remaining::apply_output_budget(lines, None, None)
}

/// `traverse` (`render.py:644`).
pub fn traverse(result: &Value) -> Result<String, String> {
    let entity = result.get("entity").cloned().unwrap_or(Value::Null);
    let entity_id = string_at(result, "entity_id").unwrap_or_else(|| "?".to_string());
    let title = format!(
        "## Traverse from `{}`",
        entity
            .get("name")
            .map(py_str)
            .unwrap_or_else(|| entity_id.clone())
    );
    let rows = joined(result, "results");
    let depth = value_i64(result.get("max_depth").unwrap_or(&Value::Null));
    let direction = string_at(result, "direction").unwrap_or_else(|| "?".to_string());
    if rows.is_empty() {
        return Ok(format!(
            "{title}\n\nNo neighbors found (direction={direction}, max_depth={depth})"
        ));
    }
    let mut by_depth: Vec<(i64, Vec<Value>)> = Vec::new();
    for row in rows {
        let row_depth = row.get("depth").map(value_i64).unwrap_or(1);
        match by_depth.iter_mut().find(|(key, _)| *key == row_depth) {
            Some((_, items)) => items.push(row),
            None => by_depth.push((row_depth, vec![row])),
        }
    }
    by_depth.sort_by_key(|(key, _)| *key);
    let edge_kinds = match result.get("edge_kinds") {
        Some(Value::Array(items)) if !items.is_empty() => {
            items.iter().map(py_str).collect::<Vec<_>>().join(", ")
        }
        _ => "all".to_string(),
    };
    let total: usize = by_depth.iter().map(|(_, items)| items.len()).sum();
    let mut lines = vec![
        title,
        format!("Direction: {direction}, max depth: {depth}, edge kinds: {edge_kinds}"),
        format!("Found {total} reachable entities"),
        String::new(),
    ];
    let unresolved = value_i64(result.get("unresolved").unwrap_or(&Value::Null));
    if unresolved > 0 {
        lines.push(format!(
            "⚠️ Traversal incomplete: {unresolved} outgoing target(s) could not be resolved and \
             were excluded from the walk."
        ));
    }
    for (depth, items) in by_depth {
        lines.push(format!("### Depth {depth} ({})", items.len()));
        for item in items.iter().take(15) {
            let name = item
                .get("name")
                .map(py_str)
                .or_else(|| item.get("id").map(py_str))
                .or_else(|| item.get("entity_id").map(py_str))
                .unwrap_or_else(|| "?".to_string());
            let kind = item
                .get("kind")
                .map(py_str)
                .or_else(|| item.get("edge_type").map(py_str))
                .unwrap_or_else(|| "?".to_string());
            let id = item
                .get("id")
                .map(py_str)
                .or_else(|| item.get("entity_id").map(py_str))
                .unwrap_or_default();
            let file = crate::render_support::display_file(item)?;
            let file_str = if !file.is_empty() && file != "?" {
                format!(" — `{file}`")
            } else {
                String::new()
            };
            let id_str = if !id.is_empty() && id != name {
                format!(" — `{id}`")
            } else {
                String::new()
            };
            lines.push(format!("- `{name}` ({kind}){file_str}{id_str}"));
        }
        if items.len() > 15 {
            lines.push(format!("  ... and {} more", items.len() - 15));
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}
