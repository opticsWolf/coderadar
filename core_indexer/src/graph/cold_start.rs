//! Projection statistics for load reports (OKFgraph migration Phase 3).
//!
//! Macrame cold-start reconstruction was removed. `load_snapshot` now rebuilds
//! the projection from Git/worktree + the disposable cache and reports the
//! same count fields through [`ColdStartStats`].

use crate::types::ProjectedGraph;

#[derive(Debug, Default)]
pub struct ColdStartStats {
    pub modules: usize,
    pub classes: usize,
    pub functions: usize,
    pub imports: usize,
    pub constants: usize,
    pub type_aliases: usize,
    pub routes: usize,
    pub resolved_call_pairs: usize,
    pub synthetic_edges: usize,
    pub skipped_field_concepts: usize,
    pub skipped_spine_concepts: usize,
}

impl ColdStartStats {
    pub fn from_projection(g: &ProjectedGraph) -> Self {
        let resolved_call_pairs = g.functions.values().map(|f| f.resolved_calls.len()).sum();
        Self {
            modules: g.modules.len(),
            classes: g.classes.len(),
            functions: g.functions.len(),
            imports: g.imports.len(),
            constants: g.constants.len(),
            type_aliases: g.type_aliases.len(),
            routes: g.routes.len(),
            resolved_call_pairs,
            synthetic_edges: g.synthetic_edges.len(),
            skipped_field_concepts: 0,
            skipped_spine_concepts: 0,
        }
    }
}
