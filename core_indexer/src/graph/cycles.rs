//! Native structural reports: SCC cycles and coupling/fan-in/fan-out.
//!
//! Ported from the Weave `spaghetti.py` audit algorithms (iterative Kosaraju
//! SCC over file-level call edges; per-type method/WMC aggregation; hub
//! thresholds) but computed over the in-memory `ProjectedGraph` so consumers
//! do not have to shell out to `query` and reimplement them.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Map, Value};

use crate::types::ProjectedGraph;

fn stamp(row: &mut Map<String, Value>) {
    row.insert(
        "schema_version".to_string(),
        json!(crate::api::JSON_SCHEMA_VERSION),
    );
}

fn file_of(graph: &ProjectedGraph, id: &str) -> Option<String> {
    if let Some(function) = graph.functions.get(id) {
        if let Some(module) = graph.modules.get(&function.parent_module) {
            return Some(module.path.to_string_lossy().replace('\\', "/"));
        }
    }
    if let Some(class) = graph.classes.get(id) {
        if let Some(module) = graph.modules.get(&class.parent_module) {
            return Some(module.path.to_string_lossy().replace('\\', "/"));
        }
    }
    if let Some(module) = graph.modules.get(id) {
        return Some(module.path.to_string_lossy().replace('\\', "/"));
    }
    let head = id.split("::").next().unwrap_or(id);
    (!head.is_empty() && head != "external").then(|| head.replace('\\', "/"))
}

fn type_node(graph: &ProjectedGraph, function_id: &str) -> String {
    graph
        .functions
        .get(function_id)
        .and_then(|f| f.parent_class.clone())
        .unwrap_or_else(|| function_id.to_string())
}

fn node_for(graph: &ProjectedGraph, level: &str, function_id: &str) -> Option<String> {
    match level {
        "file" => file_of(graph, function_id),
        "function" => Some(function_id.to_string()),
        "type" => Some(type_node(graph, function_id)),
        _ => None,
    }
}

/// Iterative Kosaraju SCC. Returns components of size >= `min_size`, sorted
/// widest first then lexicographically.
pub fn strongly_connected(
    adjacency: &BTreeMap<String, BTreeSet<String>>,
    min_size: usize,
) -> Vec<Vec<String>> {
    let mut nodes: BTreeSet<&String> = adjacency.keys().collect();
    for targets in adjacency.values() {
        nodes.extend(targets.iter());
    }
    let mut reverse: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (source, targets) in adjacency {
        for target in targets {
            reverse
                .entry(target.clone())
                .or_default()
                .insert(source.clone());
        }
    }

    // First pass: finishing order, iterative DFS.
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut order: Vec<String> = Vec::new();
    for start in &nodes {
        if visited.contains(*start) {
            continue;
        }
        let mut stack: Vec<(String, bool)> = vec![((*start).clone(), false)];
        while let Some((node, expanded)) = stack.pop() {
            if expanded {
                order.push(node);
                continue;
            }
            if !visited.insert(node.clone()) {
                continue;
            }
            stack.push((node.clone(), true));
            if let Some(targets) = adjacency.get(&node) {
                for target in targets.iter().rev() {
                    if !visited.contains(target) {
                        stack.push((target.clone(), false));
                    }
                }
            }
        }
    }

    // Second pass on the reversed graph in reverse finishing order.
    let mut assigned: BTreeSet<String> = BTreeSet::new();
    let mut components: Vec<Vec<String>> = Vec::new();
    for start in order.into_iter().rev() {
        if assigned.contains(&start) {
            continue;
        }
        let mut component = Vec::new();
        let mut stack = vec![start.clone()];
        assigned.insert(start);
        while let Some(node) = stack.pop() {
            component.push(node.clone());
            if let Some(sources) = reverse.get(&node) {
                for source in sources {
                    if assigned.insert(source.clone()) {
                        stack.push(source.clone());
                    }
                }
            }
        }
        if component.len() >= min_size.max(2) {
            component.sort();
            components.push(component);
        }
    }
    components.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a[0].cmp(&b[0])));
    components
}

/// Call-edge SCCs at `file`, `function`, or `type` granularity.
pub fn cycles(graph: &ProjectedGraph, level: &str, min_size: usize) -> Result<Vec<Value>, String> {
    if !matches!(level, "file" | "function" | "type") {
        return Err(format!(
            "InvalidRequest: unknown level `{level}` (expected: file | function | type)"
        ));
    }
    let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (caller, targets) in &graph.callees_by_caller {
        if caller.starts_with("external::") {
            continue;
        }
        let Some(source) = node_for(graph, level, caller) else {
            continue;
        };
        adjacency.entry(source.clone()).or_default();
        for callee in targets {
            if callee.starts_with("external::") {
                continue;
            }
            let Some(target) = node_for(graph, level, callee) else {
                continue;
            };
            if target != source {
                adjacency.entry(source.clone()).or_default().insert(target);
            }
        }
    }
    let components = strongly_connected(&adjacency, min_size);
    Ok(components
        .into_iter()
        .map(|members| {
            let mut row = Map::new();
            row.insert("level".to_string(), json!(level));
            row.insert("size".to_string(), json!(members.len()));
            row.insert("members".to_string(), json!(members));
            stamp(&mut row);
            Value::Object(row)
        })
        .collect())
}

/// Per-function and per-type coupling metrics with hub thresholds.
pub fn coupling(
    graph: &ProjectedGraph,
    min_fanout: usize,
    min_complexity: usize,
    type_filter: &[String],
) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();

    // Per-function rows.
    let mut function_rows: Vec<Value> = Vec::new();
    for (id, function) in &graph.functions {
        let fan_in = graph.callers_by_callee.get(id).map_or(0, |set| set.len());
        let fan_out = graph.callees_by_caller.get(id).map_or(0, |set| set.len());
        let complexity = function.metrics.cyclomatic;
        if fan_out < min_fanout && complexity < min_complexity {
            continue;
        }
        let file = file_of(graph, id).unwrap_or_default();
        let mut row = Map::new();
        row.insert("kind".to_string(), json!("function"));
        row.insert("id".to_string(), json!(id));
        row.insert("name".to_string(), json!(function.name));
        row.insert("file".to_string(), json!(file));
        if let Some(parent) = &function.parent_class {
            row.insert("parent_class".to_string(), json!(parent));
        }
        row.insert("fan_in".to_string(), json!(fan_in));
        row.insert("fan_out".to_string(), json!(fan_out));
        row.insert("complexity".to_string(), json!(complexity));
        row.insert(
            "line_count".to_string(),
            json!(function.exit_line.saturating_sub(function.line) + 1),
        );
        row.insert(
            "is_hub".to_string(),
            json!(fan_out >= min_fanout && complexity >= min_complexity),
        );
        stamp(&mut row);
        function_rows.push(Value::Object(row));
    }
    function_rows.sort_by(|a, b| {
        let key = |v: &Value| {
            (
                -(v.get("fan_out").and_then(Value::as_u64).unwrap_or(0) as i64),
                -(v.get("complexity").and_then(Value::as_u64).unwrap_or(0) as i64),
                v.get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            )
        };
        key(a).cmp(&key(b))
    });
    rows.extend(function_rows);

    // Per-type rows: aggregate methods sharing a parent_class across files.
    #[derive(Default)]
    struct TypeStats {
        methods: usize,
        wmc: usize,
        files: BTreeSet<String>,
        fan_in: usize,
        fan_out: usize,
        max_method_cyclomatic: usize,
    }
    let mut by_type: HashMap<String, TypeStats> = HashMap::new();
    for (id, function) in &graph.functions {
        let Some(parent) = &function.parent_class else {
            continue;
        };
        let stats = by_type.entry(parent.clone()).or_default();
        stats.methods += 1;
        stats.wmc += function.metrics.cyclomatic;
        stats.max_method_cyclomatic = stats.max_method_cyclomatic.max(function.metrics.cyclomatic);
        if let Some(file) = file_of(graph, id) {
            stats.files.insert(file);
        }
        stats.fan_in += graph.callers_by_callee.get(id).map_or(0, |set| set.len());
        stats.fan_out += graph.callees_by_caller.get(id).map_or(0, |set| set.len());
    }
    let wanted = |name: &str| type_filter.is_empty() || type_filter.iter().any(|w| w == name);
    let mut type_rows: Vec<Value> = Vec::new();
    for (type_id, stats) in by_type {
        let name = graph
            .classes
            .get(&type_id)
            .map(|c| c.name.clone())
            .or_else(|| {
                type_id
                    .rsplit("::")
                    .next()
                    .map(|s| s.rsplit('.').next().unwrap_or(s).to_string())
            })
            .unwrap_or_else(|| type_id.clone());
        if !wanted(&name) && !wanted(&type_id) {
            continue;
        }
        let mut row = Map::new();
        row.insert("kind".to_string(), json!("type"));
        row.insert("id".to_string(), json!(type_id));
        row.insert("name".to_string(), json!(name));
        row.insert("method_count".to_string(), json!(stats.methods));
        row.insert("wmc".to_string(), json!(stats.wmc));
        row.insert("file_count".to_string(), json!(stats.files.len()));
        row.insert(
            "max_method_cyclomatic".to_string(),
            json!(stats.max_method_cyclomatic),
        );
        row.insert("fan_in".to_string(), json!(stats.fan_in));
        row.insert("fan_out".to_string(), json!(stats.fan_out));
        stamp(&mut row);
        type_rows.push(Value::Object(row));
    }
    type_rows.sort_by(|a, b| {
        let key = |v: &Value| {
            (
                -(v.get("method_count").and_then(Value::as_u64).unwrap_or(0) as i64),
                -(v.get("wmc").and_then(Value::as_u64).unwrap_or(0) as i64),
                v.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            )
        };
        key(a).cmp(&key(b))
    });
    rows.extend(type_rows);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strongly_connected_finds_cycles_and_orders_widest_first() {
        let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (from, to) in [("a", "b"), ("b", "c"), ("c", "a"), ("d", "e"), ("e", "d")] {
            adjacency
                .entry(from.to_string())
                .or_default()
                .insert(to.to_string());
        }
        let sccs = strongly_connected(&adjacency, 2);
        assert_eq!(
            sccs,
            vec![
                vec!["a".to_string(), "b".to_string(), "c".to_string()],
                vec!["d".to_string(), "e".to_string()],
            ]
        );
        assert!(strongly_connected(&adjacency, 4).is_empty());
    }

    #[test]
    fn coupling_reports_hubs_and_type_metrics() {
        let graph = crate::smells::engine::tests::empty_graph();
        let mut g = graph;
        let mut main = crate::graph::deadcode::tests::func("m.py::main", "main", "m.py::module");
        main.metrics.cyclomatic = 10;
        let mut target = crate::graph::deadcode::tests::func("m.py::work", "work", "m.py::module");
        target.parent_class = Some("m.py::Worker".to_string());
        target.metrics.cyclomatic = 3;
        g.functions
            .insert("m.py::main".into(), std::sync::Arc::new(main));
        g.functions
            .insert("m.py::work".into(), std::sync::Arc::new(target));
        g.callees_by_caller
            .entry("m.py::main".into())
            .or_default()
            .insert("m.py::work".into());
        g.callers_by_callee
            .entry("m.py::work".into())
            .or_default()
            .insert("m.py::main".into());
        let rows = coupling(&g, 1, 8, &[]);
        assert!(rows.iter().all(|r| r["schema_version"] == 1));
        assert!(rows
            .iter()
            .any(|r| r["kind"] == "function" && r["id"] == "m.py::main" && r["is_hub"] == true));
        assert!(rows.iter().any(|r| r["kind"] == "type"
            && r["name"] == "Worker"
            && r["method_count"] == 1
            && r["wmc"] == 3
            && r["fan_in"] == 1));
    }

    #[test]
    fn cycles_rows_carry_schema_version_and_level() {
        let mut g = crate::smells::engine::tests::empty_graph();
        for (from, to) in [("m.py::a", "m.py::b"), ("m.py::b", "m.py::a")] {
            let name = from.rsplit("::").next().unwrap();
            let mut f = crate::graph::deadcode::tests::func(from, name, "m.py::module");
            f.parent_class = None;
            g.functions.insert(from.into(), std::sync::Arc::new(f));
            g.callees_by_caller
                .entry(from.into())
                .or_default()
                .insert(to.into());
        }
        let rows = cycles(&g, "function", 2).expect("cycles");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["level"], "function");
        assert_eq!(rows[0]["size"], 2);
        assert_eq!(rows[0]["schema_version"], 1);
        assert!(cycles(&g, "bogus", 2).is_err());
    }
}
