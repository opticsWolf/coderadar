//! In-memory synthetic edge/route registration (OKFgraph migration Phase 3).
//!
//! Macrame edge/concept persistence was removed. Synthetic edges and routes
//! live only in the `ProjectedGraph`; the old persist methods remain as
//! no-op compatibility shims for callers that still report counts.

use super::CodeGraph;
use crate::cache::CachedRoute;
use crate::types::*;
use std::collections::HashSet;
use std::sync::Arc;

/// Mirror the in-memory synthetic route/edge state into `.coderadar/cache/graph.bin`
/// so a later cold load restores the same projection (Phase 3 live-update law).
fn persist_synthetic_cache(
    root: &std::path::Path,
    fingerprint: [u8; 32],
    projection: &ProjectedGraph,
) {
    if !root.is_dir() {
        return;
    }
    if crate::git_history::GitHistory::open(root).is_err() && !root.join(".coderadar").exists() {
        return;
    }
    let mut payload = crate::cache::load_with_fingerprint(root, fingerprint).unwrap_or_default();
    payload.routes = projection
        .routes
        .iter()
        .map(|(id, route)| {
            (
                id.clone(),
                CachedRoute {
                    id: route.id.clone(),
                    pattern: route.pattern.clone(),
                    file_path: route.file_path.clone(),
                    handler_id: route.handler_id.clone(),
                    methods: route.methods.clone(),
                    framework: route.framework.clone(),
                },
            )
        })
        .collect();
    payload.synthetic_edges = projection.synthetic_edges.iter().cloned().collect();
    let _ = crate::cache::write_with_fingerprint(root, &payload, fingerprint);
}

impl CodeGraph {
    /// Legacy persistence entry point: no ledger exists, so nothing is written.
    pub fn persist_entities(
        &self,
        _units: &[crate::types::ExtractedUnit],
        _file_path: &str,
        _language: &str,
    ) -> Result<usize, String> {
        Ok(0)
    }

    pub fn persist_entities_at(
        &self,
        _units: &[crate::types::ExtractedUnit],
        _file_path: &str,
        _language: &str,
        _valid_from: &str,
    ) -> Result<usize, String> {
        Ok(0)
    }

    pub fn persist_edges(&self, _projection: &ProjectedGraph) -> Result<usize, String> {
        Ok(0)
    }

    pub fn persist_edges_scoped(
        &self,
        _projection: &ProjectedGraph,
        _scope_file: Option<&str>,
    ) -> Result<usize, String> {
        Ok(0)
    }

    pub fn persist_edges_scoped_at(
        &self,
        _projection: &ProjectedGraph,
        _scope_file: Option<&str>,
        _valid_from: &str,
    ) -> Result<usize, String> {
        Ok(0)
    }

    /// Register a synthetic edge from a framework resolver.
    pub fn register_synthetic_edge(
        &self,
        source_id: &str,
        target_id: &str,
        kind: &str,
    ) -> Result<(), String> {
        self.register_synthetic_edge_at(source_id, target_id, kind, &crate::storage::now_iso8601())
    }

    pub fn register_synthetic_edge_at(
        &self,
        source_id: &str,
        target_id: &str,
        kind: &str,
        valid_from: &str,
    ) -> Result<(), String> {
        self.register_synthetic_edges_bulk_at(
            vec![(
                source_id.to_string(),
                target_id.to_string(),
                kind.to_string(),
            )],
            valid_from,
        )
        .map(|_| ())
    }

    /// Register many synthetic edges against a single projection clone.
    pub fn register_synthetic_edges_bulk(
        &self,
        edges: Vec<(String, String, String)>,
    ) -> Result<usize, String> {
        self.register_synthetic_edges_bulk_at(edges, &crate::storage::now_iso8601())
    }

    pub fn register_synthetic_edges_bulk_at(
        &self,
        edges: Vec<(String, String, String)>,
        _valid_from: &str,
    ) -> Result<usize, String> {
        if edges.is_empty() {
            return Ok(0);
        }
        let mut projection = (*self.snapshot()).clone();
        for (source_id, target_id, _kind) in &edges {
            projection
                .callees_by_caller
                .entry(source_id.clone())
                .or_default()
                .insert(target_id.clone());
            projection
                .callers_by_callee
                .entry(target_id.clone())
                .or_default()
                .insert(source_id.clone());
            projection
                .synthetic_edges
                .insert((source_id.clone(), target_id.clone()));
        }
        persist_synthetic_cache(&self.root, self.config_fingerprint, &projection);
        self.commit_projection(projection);
        Ok(edges.len())
    }

    /// Register framework routes as projection nodes + synthetic edges.
    ///
    /// Returns `(routes_upserted, routes_retired, pairs_retired)`.
    pub fn register_synthetic_routes(
        &self,
        nodes: Vec<(String, String, String, String, Vec<String>, String)>,
        edges: Vec<(String, String, String)>,
        scope: &str,
    ) -> Result<(usize, usize, usize), String> {
        let ts_now = crate::storage::now_iso8601();
        self.register_synthetic_routes_at(nodes, edges, scope, &ts_now)
    }

    pub fn register_synthetic_routes_at(
        &self,
        nodes: Vec<(String, String, String, String, Vec<String>, String)>,
        edges: Vec<(String, String, String)>,
        scope: &str,
        _valid_from: &str,
    ) -> Result<(usize, usize, usize), String> {
        let new_ids: HashSet<&str> = nodes.iter().map(|n| n.0.as_str()).collect();
        let _new_pairs: HashSet<(&str, &str, &str)> = edges
            .iter()
            .map(|e| (e.0.as_str(), e.1.as_str(), e.2.as_str()))
            .collect();
        let mut projection = (*self.snapshot()).clone();

        // In-scope route ids include existing projection routes.
        let mut scope_ids: HashSet<String> = new_ids.iter().map(|s| s.to_string()).collect();
        for route in projection.routes.values() {
            if scope == "full" || route.file_path == scope {
                scope_ids.insert(route.id.clone());
            }
        }
        let ghosts: Vec<String> = scope_ids
            .iter()
            .filter(|id| !new_ids.contains(id.as_str()))
            .cloned()
            .collect();

        let mut changed = false;
        let mut uploaded = 0usize;
        for (id, pattern, file, handler, methods, framework) in &nodes {
            let route = Arc::new(Route {
                id: id.clone(),
                pattern: pattern.clone(),
                file_path: file.clone(),
                handler_id: handler.clone(),
                methods: methods.clone(),
                framework: framework.clone(),
            });
            if projection.routes.get(id) != Some(&route) {
                projection.routes.insert(id.clone(), route);
                uploaded += 1;
                changed = true;
            }
        }
        for id in &ghosts {
            if projection.routes.remove(id).is_some() {
                changed = true;
            }
        }

        let drop_pair = |projection: &mut ProjectedGraph, source: &str, target: &str| {
            if let Some(targets) = projection.callees_by_caller.get_mut(source) {
                targets.remove(target);
            }
            if let Some(callers) = projection.callers_by_callee.get_mut(target) {
                callers.remove(source);
            }
            projection
                .synthetic_edges
                .remove(&(source.to_string(), target.to_string()));
        };

        let mut index_stale = 0usize;
        for source in &scope_ids {
            let targets: Vec<String> = projection
                .callees_by_caller
                .get(source)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            for target in targets {
                if !projection
                    .synthetic_edges
                    .contains(&(source.clone(), target.clone()))
                {
                    continue;
                }
                if edges.iter().any(|(s, t, _)| s == source && t == &target) {
                    continue;
                }
                drop_pair(&mut projection, source, &target);
                index_stale += 1;
            }
        }
        for (source, target, _kind) in &edges {
            let pair_new = !projection
                .callees_by_caller
                .get(source)
                .is_some_and(|s| s.contains(target));
            projection
                .callees_by_caller
                .entry(source.clone())
                .or_default()
                .insert(target.clone());
            projection
                .callers_by_callee
                .entry(target.clone())
                .or_default()
                .insert(source.clone());
            projection
                .synthetic_edges
                .insert((source.clone(), target.clone()));
            changed |= pair_new;
        }
        changed |= index_stale > 0;
        if changed {
            persist_synthetic_cache(&self.root, self.config_fingerprint, &projection);
            self.commit_projection(projection);
        }
        Ok((uploaded, ghosts.len(), index_stale))
    }
}
