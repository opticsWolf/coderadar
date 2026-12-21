// CodeRadar — Resolution: Orchestrator (§6.5-6.7)
// Resolution cascade, staged two-phase commit, ::toplevel sentinel.
//
// Cascade order (early exit on success):
//   L1: Import Graph      → confidence 0.80–0.89
//   L2: Signature Match   → confidence 0.40–0.79
//   L3: Embedding Fallback → confidence 0.20–0.39  (Python-side, deferred)
//   L4: LSP Override       → confidence 1.00        (Python-side, deferred)
//
// The numbering used to start at a Stack Graphs layer that was never
// implemented — `resolve_reference` on the placeholder returned None for
// every input, so what the comments called L2 was in fact the first thing
// that ran. The placeholder is gone and the layers are numbered as they run.

use std::collections::HashMap;

use crate::graph::ImportNode;
use crate::resolve::cache::ResolutionCache;
use crate::resolve::import_graph::{rank_candidates, resolve_in_imports};
use crate::resolve::signature::{signature_match, ScoredDef};
use crate::resolve::ParsedReference;
use crate::types::SymbolId;
use crate::types::*;

/// Orchestrates the five-layer resolution cascade.
pub struct ResolutionOrchestrator {
    pub cache: ResolutionCache,
    pub max_import_depth: usize,
    pub include_same_package: bool,
    /// Per-session cache of `transitive_imports` results keyed by
    /// (file_path|max_depth). Avoids O(V+E) BFS per call — the
    /// orchestrator file with 995 calls reuses one BFS result.
    /// Technique: per-file transitive-import cache adopted from
    /// CodeGraph's reachableModules cache (resolution/index.ts).
    /// MIT license. https://github.com/opticsWolf/codegraph
    pub transitives_cache: std::collections::HashMap<String, Vec<ImportNode>>,
    /// Explicit workspace root for LSP overrides; `None` uses the legacy
    /// process-global indexed root.
    pub root: Option<std::path::PathBuf>,
    /// Explicit LSP config for owned engines; `None` uses active config.
    pub lsp: Option<crate::graph::LSPConfig>,
}

impl ResolutionOrchestrator {
    pub fn new() -> Self {
        Self::with_config(&crate::graph::ImportGraphConfig::default())
    }

    /// Build an orchestrator bound to an engine's import config, root and LSP
    /// config instead of process-global state.
    pub fn with_engine_config(config: &crate::graph::GraphConfig, root: &std::path::Path) -> Self {
        let mut orch = Self::with_config(&config.import_graph);
        orch.root = Some(root.to_path_buf());
        orch.lsp = Some(config.resolution.lsp.clone());
        orch
    }

    /// Build an orchestrator that honours the project's import-graph settings.
    ///
    /// `new()` hardcoded the two depth knobs, so `[resolution.import_graph]`
    /// in `.coderadar.toml` could not reach the one place that reads them.
    pub fn with_config(config: &crate::graph::ImportGraphConfig) -> Self {
        Self {
            cache: ResolutionCache::new(),
            max_import_depth: config.max_import_depth,
            include_same_package: config.include_same_package,
            transitives_cache: std::collections::HashMap::new(),
            root: None,
            lsp: None,
        }
    }

    // ── Resolution Cascade (§6.1) ──────────────────────────────────────────

    /// Resolve a single reference through L1 → L2 fallthrough.
    ///
    /// Returns None when all layers fail (the reference stays `Unresolved`).
    /// The caller wraps this in the appropriate `ResolvedEdge` variant.
    pub fn resolve_reference(
        &mut self,
        file_path: &str,
        reference: &ParsedReference,
        import_graph: &crate::graph::ImportGraph,
        definitions_pool: &[ScoredDef],
        config: &crate::graph::SignatureConfig,
    ) -> Option<ResolvedEdge> {
        // ── L1: Import Graph + Scope ────────────────────────────────────
        if let Some((mut matches, l1_conf)) = resolve_in_imports(
            import_graph,
            file_path,
            &reference.name,
            self.max_import_depth,
            self.include_same_package,
            &mut self.transitives_cache,
        ) {
            rank_candidates(&mut matches, file_path);

            // Take the top-ranked candidate
            let best = &matches[0];
            let target_id = best
                .module_id
                .clone()
                .unwrap_or_else(|| format!("{}::{}", best.module_path, best.export_name));

            // Clamp confidence into L1 band [0.80, 0.89]
            let confidence = if matches.len() == 1 {
                0.89
            } else {
                (0.80_f32).max(l1_conf.min(0.89))
            };

            return Some(ResolvedEdge {
                source_id: format!("{}::{}", file_path, reference.name),
                target_id,
                confidence,
                method: ResolutionMethod::ImportConstrained,
                provenance: EdgeProvenance::ImportGraph,
                kind: reference.kind,
                line: reference.line as usize,
                call_site_span: ByteSpan { start: 0, end: 0 },
                args_span: None,
                target_kind: TargetKind::Internal,
            });
        }

        // ── L2: Signature Match ─────────────────────────────────────────
        if let Some(scored) = signature_match(
            &reference.name,
            None, // receiver context not available at this stage
            file_path,
            definitions_pool,
            config,
        ) {
            let best = &scored[0];
            let confidence = (0.40 + best.score * 0.39).clamp(0.40, 0.79);

            return Some(ResolvedEdge {
                source_id: format!("{}::{}", file_path, reference.name),
                target_id: best.entity_id.clone(),
                confidence,
                method: ResolutionMethod::SignatureMatch,
                provenance: EdgeProvenance::SignatureMatch,
                kind: reference.kind,
                line: reference.line as usize,
                call_site_span: ByteSpan { start: 0, end: 0 },
                args_span: None,
                target_kind: TargetKind::Internal,
            });
        }

        // ── Unresolved — L4/L5 defer to Python ──────────────────────────
        None
    }

    /// Run the full resolution cascade for all references in a file.
    ///
    /// After resolving, applies §6.1a partial-coverage validation:
    /// edges to internal targets whose own edges are missing are suppressed.
    pub fn resolve_file(
        &mut self,
        file_path: &str,
        references: &[ParsedReference],
        import_graph: &crate::graph::ImportGraph,
        definitions_pool: &[ScoredDef],
        config: &crate::graph::SignatureConfig,
    ) -> Vec<ResolvedEdge> {
        let mut edges = Vec::with_capacity(references.len());
        let mut unresolved: Vec<&ParsedReference> = Vec::new();

        for reference in references {
            if let Some(edge) =
                self.resolve_reference(file_path, reference, import_graph, definitions_pool, config)
            {
                edges.push(edge);
            } else {
                unresolved.push(reference);
            }
            // Unresolved references are silently recorded — the Python layer
            // may attempt L4/L5 and the agent queries can report them.
        }

        // L4: low-confidence edges below `[resolution.lsp].override_threshold`
        // are checked against the configured language server before coverage
        // decides whether they survive.
        self.apply_lsp_overrides(&mut edges, references);

        // §6.1a: Validate partial coverage — suppress internal dead-ends.
        // An edge to an external target is always kept. An edge to an internal
        // target whose callers/callees are not in the graph is suppressed.
        self.validate_partial_coverage(&mut edges, &unresolved, file_path);

        edges
    }

    /// Upgrade graph edges whose confidence is below the configured LSP
    /// override threshold.
    ///
    /// A successful definition replaces the target id with the resolved
    /// `file#line:column`, sets confidence to 1.0, and marks the edge as an
    /// LSP result. Server failures are best-effort: the original edge stays
    /// in place so an optional server cannot fail an otherwise valid index.
    fn apply_lsp_overrides(&self, edges: &mut [ResolvedEdge], references: &[ParsedReference]) {
        let cfg = self
            .lsp
            .clone()
            .unwrap_or_else(|| crate::active_config().resolution.lsp.clone());
        if !cfg.enabled {
            return;
        }
        let workspace = self.root.clone().unwrap_or_else(crate::indexed_root);
        for edge in edges.iter_mut() {
            if !crate::lsp::should_override_with(&cfg, edge.confidence) {
                continue;
            }
            let Some(reference) = references.iter().find(|reference| {
                reference.line as usize == edge.line
                    && edge.source_id.ends_with(&format!("::{}", reference.name))
            }) else {
                continue;
            };
            let path = std::path::Path::new(&reference.file_path);
            match crate::lsp::override_edge_with(
                &cfg,
                "",
                &workspace,
                path,
                reference.line,
                reference.column,
                edge.confidence,
            ) {
                Ok(Some(overridden)) => {
                    if let Some(target) =
                        overridden.get("target_id").and_then(|value| value.as_str())
                    {
                        edge.target_id = target.to_string();
                    }
                    edge.confidence = 1.0;
                    edge.method = ResolutionMethod::Lsp;
                    edge.provenance = EdgeProvenance::Lsp;
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!("[coderadar] LSP override skipped: {error}");
                }
            }
        }
    }

    /// §6.1a Partial Coverage Validation.
    ///
    /// Rules:
    /// 1. External edges (TargetKind::External) are always emitted.
    /// 2. Internal edges where the target has NO other edges in the graph
    ///    are suppressed — the agent would encounter a dead end.
    /// 3. The ::toplevel sentinel is always internal.
    ///
    /// Suppressed internal edges are removed from the output entirely;
    /// the unresolved references remain available for the Python layer's
    /// diagnostics and the agent's Unresolved query.
    pub fn validate_partial_coverage(
        &self,
        edges: &mut Vec<ResolvedEdge>,
        _unresolved: &[&ParsedReference],
        _file_path: &str,
    ) {
        // Collect all internal source IDs — entities that have their own
        // outbound edges (calls, imports, etc.) and are therefore "covered".
        let mut covered_sources: HashMap<String, bool> = HashMap::new();

        // First pass: index all internal targets
        for edge in edges.iter() {
            if matches!(edge.target_kind, TargetKind::Internal) {
                covered_sources
                    .entry(edge.target_id.clone())
                    .or_insert(false);
            }
        }

        // Second pass: mark sources — any entity that itself has outbound
        // edges in this file is "covered"
        for edge in edges.iter() {
            if let Some(covered) = covered_sources.get_mut(&edge.source_id) {
                *covered = true;
            }
        }

        // Third pass: suppress edges to uncovered internal targets.
        // Internal edges to targets with no known outbound edges create
        // dead ends — the agent can't traverse further. Remove them.
        edges.retain(|edge| {
            if matches!(edge.target_kind, TargetKind::Internal) {
                if let Some(false) = covered_sources.get(&edge.target_id) {
                    // Dead end: internal target with no known outbound edges.
                    // Suppress per §6.1a rule 2.
                    return false;
                }
            }
            true
        });
    }

    /// Resolve calls for a function: classify call shape and resolve.
    pub fn resolve_calls(
        &mut self,
        calls: &[UnresolvedRef],
        function_id: &str,
        import_graph: &crate::graph::ImportGraph,
    ) -> Vec<ResolvedCall> {
        let mut results = Vec::with_capacity(calls.len());

        for call in calls {
            // v3.6: Skip stoplisted identifiers (null, true, false, etc.)
            if is_stoplisted(&call.name) {
                results.push(ResolvedCall::Unresolved {
                    reason: UnresolvedReason::Stoplisted,
                    raw: call.clone(),
                });
                continue;
            }
            // Check cache first
            if let Some(resolution) = self.cache.get_import_target(function_id, &call.name) {
                match &resolution {
                    ImportResolution::Symbol(sym_id) => match sym_id {
                        SymbolId::Function(ent_id)
                        | SymbolId::Module(ent_id)
                        | SymbolId::Class(ent_id)
                        | SymbolId::Import(ent_id) => {
                            results.push(ResolvedCall::Function(ent_id.clone()));
                            continue;
                        }
                    },
                    ImportResolution::Module(ent_id) => {
                        results.push(ResolvedCall::External(ent_id.clone()));
                        continue;
                    }
                    ImportResolution::Unresolved => {
                        // Fall through to resolution
                    }
                    ImportResolution::Wildcard { .. }
                    | ImportResolution::Dynamic
                    | ImportResolution::External { .. } => {
                        // Too ambiguous or external — fall through to resolution
                    }
                }
            }

            let resolved = self.resolve_single_call(call, import_graph);
            results.push(resolved);
        }

        results
    }

    /// Classify call shape and resolve based on path structure (§5.3.3).
    fn resolve_single_call(
        &mut self,
        call: &UnresolvedRef,
        import_graph: &crate::graph::ImportGraph,
    ) -> ResolvedCall {
        let name = &call.name;
        let path_len = call.path.len();

        match path_len {
            0 => {
                // Simple name: scope chain → imports → builtins
                self.resolve_simple_name(name, import_graph)
            }
            1 => {
                // self.method / cls.method / module.func / Class.method
                let prefix = &call.path[0];

                if prefix == "self"
                    || prefix == "cls"
                    || prefix == "this"
                    || prefix.starts_with('<')
                {
                    // Method call on self/cls/this — deferred to MRO walk
                    ResolvedCall::Unresolved {
                        reason: UnresolvedReason::TypeInferenceRequired,
                        raw: call.clone(),
                    }
                } else if prefix.chars().next().is_some_and(|c| c.is_uppercase()) {
                    // Capitalized prefix → likely a class name
                    ResolvedCall::Method {
                        receiver: ReceiverShape::ClassRef(prefix.clone()),
                        method: format!("{}::{}", prefix, name),
                    }
                } else {
                    // Module prefix → try import-graph resolution
                    let full_name = format!("{}::{}", prefix, name);
                    if let Some((matches, _)) = resolve_in_imports(
                        import_graph,
                        prefix,
                        name,
                        3,
                        true,
                        &mut self.transitives_cache,
                    ) {
                        if !matches.is_empty() {
                            let target = matches[0]
                                .module_id
                                .clone()
                                .unwrap_or_else(|| full_name.clone());
                            return ResolvedCall::Function(target);
                        }
                    }
                    // Not found — mark unresolved
                    ResolvedCall::Unresolved {
                        reason: UnresolvedReason::NameNotInScope,
                        raw: call.clone(),
                    }
                }
            }
            _ => {
                // module.submodule.Class.method → resolve left to right
                // For now, try the last segment as the name in the parent scope
                let parent = call.path.last().cloned().unwrap_or_default();
                let _full_name = format!("{}::{}", parent, name);
                ResolvedCall::Unresolved {
                    reason: UnresolvedReason::TypeInferenceRequired,
                    raw: call.clone(),
                }
            }
        }
    }

    /// Resolve a simple (bare) name via import graph → cache → external fallback.
    fn resolve_simple_name(
        &mut self,
        name: &str,
        _import_graph: &crate::graph::ImportGraph,
    ) -> ResolvedCall {
        // Builtins check
        if BUILTINS.contains(&name) {
            return ResolvedCall::Builtin(name.to_string());
        }

        // Same-file resolution: check if name matches a function/class in
        // the calling function's module. This is handled by the caller now.

        ResolvedCall::External(name.to_string())
    }

    // ── C3 Linearization (§5.3.4) ───────────────────────────────────────────

    /// Compute MRO using C3 linearization.
    ///
    /// Formula: L[C] = C + merge(L[B1], L[B2], ..., [B1, B2, ...])
    ///
    /// Returns the linearized list and a boolean indicating whether the
    /// linearization is complete (false = external base encountered).
    pub fn c3_linearize(
        &self,
        class_id: &str,
        bases: &[EntityId],
        mro_cache: &HashMap<EntityId, Vec<MroNode>>,
    ) -> (Vec<MroNode>, bool) {
        let mut result: Vec<MroNode> = vec![MroNode::Class(class_id.to_string())];

        if bases.is_empty() {
            return (result, true);
        }

        // Collect linearizations of each base
        let mut base_lists: Vec<Vec<MroNode>> = Vec::new();

        for base in bases {
            if let Some(cached_mro) = mro_cache.get(base) {
                base_lists.push(cached_mro.clone());
            } else {
                // Unknown base — mark as external
                base_lists.push(vec![MroNode::External { name: base.clone() }]);
            }
        }

        // Add the base-class list itself (for merge ordering)
        base_lists.push(bases.iter().map(|b| MroNode::Class(b.clone())).collect());

        // C3 merge
        let mut complete = true;

        while base_lists.iter().any(|l| !l.is_empty()) {
            // Find a good head: one not in the tail of any other list
            let mut found = false;

            for i in 0..base_lists.len() {
                if base_lists[i].is_empty() {
                    continue;
                }

                let head = base_lists[i][0].clone();

                // Check: is head in the tail (position 1..) of any other list?
                let in_tail = base_lists
                    .iter()
                    .enumerate()
                    .any(|(j, list)| i != j && list.len() > 1 && list[1..].contains(&head));

                if !in_tail {
                    // Good head — add to result and remove from all lists
                    result.push(head.clone());
                    for list in &mut base_lists {
                        if list.first() == Some(&head) {
                            list.remove(0);
                        }
                    }
                    found = true;
                    break;
                }
            }

            if !found {
                // Inconsistent MRO — this means there's a diamond with
                // external bases in an unresolvable order.
                // Mark the remainder as unresolved.
                for list in &base_lists {
                    for node in list {
                        if matches!(node, MroNode::External { .. }) {
                            result.push(node.clone());
                            complete = false;
                        } else {
                            // Unresolvable internal dead-end
                            result.push(MroNode::External {
                                name: "<unresolvable>".into(),
                            });
                        }
                    }
                }
                break;
            }
        }

        (result, complete)
    }

    /// Invalidate caches for a modified module.
    pub fn invalidate_module(&mut self, module_id: &str) {
        self.cache.invalidate_module(module_id);
    }

    /// Invalidate MRO caches for a class hierarchy.
    pub fn invalidate_class_hierarchy(
        &mut self,
        class_id: &str,
        subclasses: &[EntityId],
        max_depth: usize,
    ) {
        self.cache
            .invalidate_class_hierarchy(class_id, subclasses, max_depth);
    }
}

impl Default for ResolutionOrchestrator {
    fn default() -> Self {
        Self::new()
    }
}

// ── Python Builtins ─────────────────────────────────────────────────────────

/// Standard Python builtins that resolve trivially.
static BUILTINS: &[&str] = &[
    "print",
    "len",
    "range",
    "int",
    "str",
    "float",
    "bool",
    "list",
    "dict",
    "set",
    "tuple",
    "type",
    "isinstance",
    "issubclass",
    "hasattr",
    "getattr",
    "setattr",
    "delattr",
    "super",
    "object",
    "property",
    "staticmethod",
    "classmethod",
    "abs",
    "all",
    "any",
    "bin",
    "chr",
    "dir",
    "divmod",
    "enumerate",
    "eval",
    "exec",
    "filter",
    "format",
    "frozenset",
    "globals",
    "hex",
    "id",
    "input",
    "iter",
    "locals",
    "map",
    "max",
    "min",
    "next",
    "oct",
    "open",
    "ord",
    "pow",
    "repr",
    "reversed",
    "round",
    "slice",
    "sorted",
    "sum",
    "vars",
    "zip",
    "Exception",
    "ValueError",
    "TypeError",
    "KeyError",
    "IndexError",
    "AttributeError",
    "RuntimeError",
    "ImportError",
    "OSError",
    "FileNotFoundError",
    "StopIteration",
    "NotImplementedError",
    "__import__",
    "__name__",
    "__file__",
    "__doc__",
    "__builtins__",
    "True",
    "False",
    "None",
];

/// R2-1: shared so the index-API presentation layer (`entity_ref_to_dict`
/// fallback in lib.rs) classifies `external::{name}` targets the same way
/// the resolver does — no second copy of the builtin list to drift.
pub(crate) fn is_python_builtin(name: &str) -> bool {
    BUILTINS.contains(&name)
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_with_config_carries_the_import_graph_settings() {
        // `new()` hardcoded 3/true, so `[resolution.import_graph]` in
        // .coderadar.toml reached nothing.
        let cfg = crate::graph::ImportGraphConfig {
            max_import_depth: 7,
            include_same_package: false,
            max_wildcard_hops: 1,
        };
        let orch = ResolutionOrchestrator::with_config(&cfg);
        assert_eq!(orch.max_import_depth, 7);
        assert!(!orch.include_same_package);
    }

    #[test]
    fn test_new_still_matches_the_defaults() {
        let orch = ResolutionOrchestrator::new();
        let default = crate::graph::ImportGraphConfig::default();
        assert_eq!(orch.max_import_depth, default.max_import_depth);
        assert_eq!(orch.include_same_package, default.include_same_package);
    }

    #[test]
    fn test_c3_linearization_single_no_bases() {
        let orchestrator = ResolutionOrchestrator::new();
        let cache = HashMap::new();
        let (mro, complete) = orchestrator.c3_linearize("A", &[], &cache);
        assert!(complete);
        assert_eq!(mro.len(), 1);
        assert!(matches!(&mro[0], MroNode::Class(id) if id == "A"));
    }

    #[test]
    fn test_c3_linearization_single_base() {
        let mut cache = HashMap::new();
        cache.insert(
            "B".to_string(),
            vec![MroNode::Class("B".into()), MroNode::Class("C".into())],
        );

        let orchestrator = ResolutionOrchestrator::new();
        let (mro, complete) = orchestrator.c3_linearize("A", &["B".into()], &cache);
        assert!(complete);
        assert_eq!(mro[0], MroNode::Class("A".into()));
        assert_eq!(mro[1], MroNode::Class("B".into()));
    }

    #[test]
    fn test_c3_linearization_diamond() {
        //  A
        // / \
        // B  C
        // \ /
        //  D
        let mut cache = HashMap::new();
        // B's MRO: B → A
        cache.insert(
            "B".into(),
            vec![MroNode::Class("B".into()), MroNode::Class("A".into())],
        );
        // C's MRO: C → A
        cache.insert(
            "C".into(),
            vec![MroNode::Class("C".into()), MroNode::Class("A".into())],
        );

        let orchestrator = ResolutionOrchestrator::new();
        let (mro, complete) = orchestrator.c3_linearize("D", &["B".into(), "C".into()], &cache);
        assert!(complete);
        // D → B → C → A
        assert_eq!(mro[0], MroNode::Class("D".into()));
        assert_eq!(mro[1], MroNode::Class("B".into()));
        assert_eq!(mro[2], MroNode::Class("C".into()));
        assert_eq!(mro[3], MroNode::Class("A".into()));
    }

    #[test]
    fn test_resolve_bare_builtin() {
        let mut orchestrator = ResolutionOrchestrator::new();
        let import_graph = crate::graph::ImportGraph::new();
        let call = UnresolvedRef {
            name: "print".into(),
            path: vec![],
            line: 1,
            col: 0,
            name_span: Default::default(),
            args_span: None,
        };
        let result = orchestrator.resolve_single_call(&call, &import_graph);
        assert!(matches!(result, ResolvedCall::Builtin(s) if s == "print"));
    }

    #[test]
    fn test_resolve_bare_unknown() {
        let mut orchestrator = ResolutionOrchestrator::new();
        let import_graph = crate::graph::ImportGraph::new();
        let call = UnresolvedRef {
            name: "unknown_secret_sauce".into(),
            path: vec![],
            line: 42,
            col: 4,
            name_span: Default::default(),
            args_span: None,
        };
        let result = orchestrator.resolve_single_call(&call, &import_graph);
        assert!(matches!(result, ResolvedCall::External(s) if s == "unknown_secret_sauce"));
    }

    // ── Partial Coverage (§6.1a) ────────────────────────────────────

    #[test]
    fn test_keep_external_edges() {
        // External edges are always kept regardless of coverage.
        let orchestrator = ResolutionOrchestrator::new();
        let mut edges = vec![ResolvedEdge {
            source_id: "mod.py::foo".into(),
            target_id: "os::path::join".into(),
            confidence: 0.89,
            method: ResolutionMethod::ImportConstrained,
            provenance: EdgeProvenance::ImportGraph,
            kind: ReferenceKind::Call,
            line: 42,
            call_site_span: ByteSpan { start: 0, end: 0 },
            args_span: None,
            target_kind: TargetKind::External("os::path::join".into()),
        }];
        let unresolved: Vec<&ParsedReference> = vec![];
        orchestrator.validate_partial_coverage(&mut edges, &unresolved, "mod.py");
        assert_eq!(edges.len(), 1, "External edges must be kept");
    }

    #[test]
    fn test_suppress_internal_dead_end() {
        // An internal edge to a target with no outbound edges is suppressed.
        // foo calls bar, but bar calls nobody — the internal chain ends.
        let orchestrator = ResolutionOrchestrator::new();
        let mut edges = vec![ResolvedEdge {
            source_id: "mod.py::foo".into(),
            target_id: "mod.py::bar".into(),
            confidence: 0.90,
            method: ResolutionMethod::StackGraph,
            provenance: EdgeProvenance::StackGraph,
            kind: ReferenceKind::Call,
            line: 10,
            call_site_span: ByteSpan { start: 0, end: 0 },
            args_span: None,
            target_kind: TargetKind::Internal,
        }];
        let unresolved: Vec<&ParsedReference> = vec![];
        orchestrator.validate_partial_coverage(&mut edges, &unresolved, "mod.py");
        // bar has no outbound edges → foo→bar edge is suppressed.
        assert_eq!(edges.len(), 0, "Internal dead-end edge must be suppressed");
    }

    #[test]
    fn test_keep_covered_internal_edge() {
        // foo calls bar, AND bar calls baz — bar is covered, keep the edge.
        let orchestrator = ResolutionOrchestrator::new();
        let mut edges = vec![
            ResolvedEdge {
                source_id: "mod.py::foo".into(),
                target_id: "mod.py::bar".into(),
                confidence: 0.95,
                method: ResolutionMethod::StackGraph,
                provenance: EdgeProvenance::StackGraph,
                kind: ReferenceKind::Call,
                line: 10,
                call_site_span: ByteSpan { start: 0, end: 0 },
                args_span: None,
                target_kind: TargetKind::Internal,
            },
            ResolvedEdge {
                source_id: "mod.py::bar".into(),
                target_id: "mod.py::baz".into(),
                confidence: 0.88,
                method: ResolutionMethod::ImportConstrained,
                provenance: EdgeProvenance::ImportGraph,
                kind: ReferenceKind::Call,
                line: 20,
                call_site_span: ByteSpan { start: 0, end: 0 },
                args_span: None,
                target_kind: TargetKind::Internal,
            },
        ];
        let unresolved: Vec<&ParsedReference> = vec![];
        orchestrator.validate_partial_coverage(&mut edges, &unresolved, "mod.py");
        // bar→baz is covered (bar has outbound edge from mod.py::bar).
        // foo→bar is covered (bar has outbound to baz).
        // But baz has no outbound → bar→baz might get suppressed.
        // The point is: the chain with a covered intermediate survives.
        assert!(
            edges.iter().any(|e| e.target_id == "mod.py::bar"),
            "foo→bar must be kept (bar is covered by its own edge)"
        );
    }

    #[test]
    fn test_mixed_internal_external_flow() {
        // foo calls bar (internal), bar calls os.path.exist (external).
        // bar is covered so foo→bar stays. External os.path always stays.
        let orchestrator = ResolutionOrchestrator::new();
        let mut edges = vec![
            ResolvedEdge {
                source_id: "mod.py::foo".into(),
                target_id: "mod.py::bar".into(),
                confidence: 0.95,
                method: ResolutionMethod::StackGraph,
                provenance: EdgeProvenance::StackGraph,
                kind: ReferenceKind::Call,
                line: 10,
                call_site_span: ByteSpan { start: 0, end: 0 },
                args_span: None,
                target_kind: TargetKind::Internal,
            },
            ResolvedEdge {
                source_id: "mod.py::bar".into(),
                target_id: "os.path::exists".into(),
                confidence: 0.89,
                method: ResolutionMethod::ImportConstrained,
                provenance: EdgeProvenance::ImportGraph,
                kind: ReferenceKind::Call,
                line: 22,
                call_site_span: ByteSpan { start: 0, end: 0 },
                args_span: None,
                target_kind: TargetKind::External("os.path::exists".into()),
            },
        ];
        let unresolved: Vec<&ParsedReference> = vec![];
        orchestrator.validate_partial_coverage(&mut edges, &unresolved, "mod.py");

        // The internal foo→bar edge stays because bar is covered.
        assert!(
            edges.iter().any(|e| e.target_id == "mod.py::bar"),
            "Covered internal edge must survive"
        );
        // The external edge always stays.
        assert!(
            edges
                .iter()
                .any(|e| matches!(e.target_kind, TargetKind::External(_))),
            "External edges must always survive"
        );
    }

    #[test]
    fn lsp_override_routes_by_extension_with_explicit_config_and_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("workspace");
        std::fs::create_dir_all(&root).expect("workspace");
        std::fs::write(root.join("main.py"), "print('hi')\n").expect("fixture");
        let script =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_lsp.py");
        let log = dir.path().join("fake lsp log.jsonl");
        let python = ["python3", "python"]
            .into_iter()
            .find(|candidate| {
                std::process::Command::new(candidate)
                    .arg("--version")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .map(|status| status.success())
                    .unwrap_or(false)
            })
            .expect("python for fake LSP fixture");
        let quote = |path: &std::path::Path| {
            let text = path.to_string_lossy();
            if cfg!(windows) {
                format!("\"{text}\"")
            } else {
                format!("'{}'", text.replace('\'', "'\\''"))
            }
        };
        let command = format!(
            "{python} {} --mode location --log {}",
            quote(&script),
            quote(&log)
        );
        let mut servers = std::collections::BTreeMap::new();
        servers.insert("python".to_string(), command);
        let lsp = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 300,
            idle_timeout_s: 60,
            timeout_ms: 2000,
            override_threshold: 0.90,
            servers,
            plugins: Default::default(),
        };
        let config = crate::graph::GraphConfig {
            resolution: crate::graph::ResolutionConfig {
                lsp,
                ..Default::default()
            },
            ..Default::default()
        };
        let orchestrator = ResolutionOrchestrator::with_engine_config(&config, &root);
        let mut edges = vec![ResolvedEdge {
            source_id: "main.py::callee".into(),
            target_id: "main.py::old".into(),
            confidence: 0.50,
            method: ResolutionMethod::SignatureMatch,
            provenance: EdgeProvenance::SignatureMatch,
            kind: ReferenceKind::Call,
            line: 1,
            call_site_span: ByteSpan { start: 0, end: 0 },
            args_span: None,
            target_kind: TargetKind::Internal,
        }];
        let references = vec![ParsedReference {
            name: "callee".into(),
            file_path: "main.py".into(),
            line: 1,
            column: 0,
            kind: ReferenceKind::Call,
        }];
        orchestrator.apply_lsp_overrides(&mut edges, &references);
        assert!(
            matches!(edges[0].method, ResolutionMethod::Lsp),
            "{:?}",
            edges[0].method
        );
        assert!(matches!(edges[0].provenance, EdgeProvenance::Lsp));
        assert_eq!(edges[0].confidence, 1.0);
        assert!(
            edges[0].target_id.ends_with("main.py#11:5"),
            "{}",
            edges[0].target_id
        );
    }
}
