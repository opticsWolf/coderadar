// The engine loop (§6) + findings registry (§7, adapted to pure Rust — the
// Python-side `#[pyclass]` from the reference is replaced by a plain struct
// because the FFI surface in this codebase is `with_graph` + pyfunctions, not
// passing `ProjectedGraph` into Python; see reference §12).

use std::collections::{HashMap, HashSet};

use crate::types::{ByteSpan, Class, EntityId, Function, ProjectedGraph, ResolvedCall};

use super::profile::Strictness;
use super::rule::SmellRule;
use super::types::{EvalContext, Finding, GraphAnalyses, Scope};

/// Orchestrates rule evaluation over the resolved `ProjectedGraph`.
pub struct SmellEngine {
    rules: Vec<Box<dyn SmellRule>>,
}

impl SmellEngine {
    pub fn new() -> Self {
        Self {
            rules: vec![
                Box::new(super::rules::god_class::GodClass::default()),
                Box::new(super::rules::long_method::LongMethod::default()),
                Box::new(super::rules::long_parameter_list::LongParameterList::default()),
                Box::new(super::rules::deep_nesting::DeepNesting::default()),
                Box::new(super::rules::data_class::DataClass::default()),
                Box::new(
                    super::rules::high_cyclomatic_complexity::HighCyclomaticComplexity::default(),
                ),
                Box::new(super::rules::brain_method::BrainMethod::default()),
                Box::new(super::rules::excessive_returns::ExcessiveReturns::default()),
                Box::new(super::rules::too_many_fields::TooManyFields::default()),
                Box::new(super::rules::dead_code::DeadCode),
                Box::new(super::rules::intra_dead_statements::IntraDeadStatements),
                Box::new(super::rules::dead_branch::DeadBranch),
            ],
        }
    }

    /// Run all rules over the graph at Normal strictness.
    pub fn run(&self, graph: &ProjectedGraph) -> Vec<Finding> {
        self.run_with_strictness(graph, Strictness::Normal)
    }

    /// Run all rules over the graph at the given sensitivity. Rules are
    /// grouped by scope so the graph is iterated once per scope, not once per
    /// rule.
    ///
    /// Findings are deduplicated to one per (rule, entity) — stale + fresh
    /// versions of an entity can coexist in a snapshot under ID variants
    /// (different path prefixes or separators), which used to report the
    /// same violation two or three times (CODERADAR_BUGS_QUIRKS.md #9).
    pub fn run_with_strictness(
        &self,
        graph: &ProjectedGraph,
        strictness: Strictness,
    ) -> Vec<Finding> {
        let root = crate::INDEXED_ROOT.read().clone();
        let config = crate::active_config();
        self.run_with_context(graph, strictness, root.as_deref(), &config)
    }

    /// Run all rules with an explicit project root and configuration.
    pub fn run_with_context(
        &self,
        graph: &ProjectedGraph,
        strictness: Strictness,
        root: Option<&std::path::Path>,
        config: &crate::graph::GraphConfig,
    ) -> Vec<Finding> {
        let mut findings = Vec::new();

        let mut rules_by_scope: HashMap<Scope, Vec<&Box<dyn SmellRule>>> = HashMap::new();
        for rule in &self.rules {
            rules_by_scope.entry(rule.scope()).or_default().push(rule);
        }

        // Whole-graph analyses, computed once per run and shared by every
        // rule (Stage 0.2). Reachability + entry points feed the dead-code
        // rule (Stage 1); harmonic centrality feeds triage signals (Stage 5).
        // The root comes from the process-global the analyze pipeline set:
        // test-path walking and pyproject entry points need it (plan §2.4).
        let root = root.map(std::path::Path::to_path_buf);
        let entries =
            crate::graph::deadcode::entry_points::detect_entry_points(graph, root.as_deref());
        let dead: HashMap<_, _> = crate::graph::deadcode::detect_dead(
            graph,
            crate::graph::deadcode::DeadCodeOptions {
                include_test_only: false,
                root,
            },
        )
        .into_iter()
        .map(|f| (f.entity_id.clone(), f))
        .collect();
        let centrality = crate::graph::centrality::harmonic_centrality(graph, 3);
        let analyses = GraphAnalyses {
            dead: Some(&dead),
            entry_points: Some(&entries.production),
            centrality: Some(&centrality),
        };

        // Method scope.
        // Stage 4 strangler: when `analysis.use_cfg_metrics` is enabled,
        // refine cyclomatic with CFG math and expose unreachable_blocks for
        // the intra-dead-statements rule. Cached per content_hash per run;
        // bodies that don't parse degrade silently to the AST numbers.
        let use_cfg = config.analysis.use_cfg_metrics;
        let mut cfg_cache: HashMap<u64, Option<CfgFacts>> = HashMap::new();
        if let Some(rules) = rules_by_scope.get(&Scope::Method) {
            for (id, f) in &graph.functions {
                let mut metrics = metrics_for_function(f);
                if use_cfg {
                    let refined = cfg_cache
                        .entry(f.content_hash)
                        .or_insert_with(|| refine_with_cfg(graph, f));
                    if let Some(facts) = refined {
                        metrics.insert("cyclomatic".to_string(), facts.cyclomatic as f64);
                        metrics.insert(
                            "unreachable_blocks".to_string(),
                            facts.unreachable_blocks as f64,
                        );
                        // Stage 6.2: statically-decided conditions ride the
                        // same parse; absent = nothing decided (no signal).
                        if let Some(n) = facts.dead_branches {
                            metrics.insert("dead_branches".to_string(), n as f64);
                        }
                    }
                }
                let ctx = EvalContext {
                    entity_id: id.as_str(),
                    entity_name: f.name.as_str(),
                    metrics: &metrics,
                    graph,
                    strictness,
                    analyses,
                };
                for rule in rules {
                    if let Some(finding) = rule.evaluate(&ctx) {
                        findings.push(finding);
                    }
                }
            }
        }

        // Class scope.
        if let Some(rules) = rules_by_scope.get(&Scope::Class) {
            // Both class metrics used to scan every function, so the pass was
            // O(classes × functions) twice over. One grouping serves both.
            let methods = methods_by_class(graph);
            for (id, c) in &graph.classes {
                let metrics = metrics_for_class(c, graph, &methods);
                let ctx = EvalContext {
                    entity_id: id.as_str(),
                    entity_name: c.name.as_str(),
                    metrics: &metrics,
                    graph,
                    strictness,
                    analyses,
                };
                for rule in rules {
                    if let Some(finding) = rule.evaluate(&ctx) {
                        findings.push(finding);
                    }
                }
            }
        }

        // File scope — no rules target it yet, but the routing is in place.

        // Dedupe: one finding per (rule, canonical entity identity), first
        // wins. See the run() doc comment for why this guard exists.
        let mut seen: HashSet<String> = HashSet::new();
        findings.retain(|f| seen.insert(finding_key(f)));

        findings
    }
}

impl Default for SmellEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Canonical dedupe key: `<rule>|<normalized-file>|<symbol>`.
///
/// Compares identities, not raw IDs: `.\a\b.py::f`, `./a/b.py::f` and any
/// absolute-prefix variant of the same entity collapse to one key.
fn finding_key(f: &Finding) -> String {
    let (file, sym) = match f.entity_id.rsplit_once("::") {
        Some((path, sym)) => (path, sym),
        None => (f.entity_id.as_str(), ""),
    };
    let file = file
        .trim_start_matches("./")
        .trim_start_matches(".\\")
        .replace('\\', "/")
        .to_lowercase();
    format!("{}|{}|{}", f.rule_id, file, sym)
}

// ── Metric resolution (Phase 4.1 class-level roll-ups) ─────────────────────

/// Method metrics: LOC, param_count come from struct fields; cyclomatic,
/// nesting_depth and return_count come from the extraction-time AST pass
/// (`Function.metrics`).
pub fn metrics_for_function(f: &Function) -> HashMap<String, f64> {
    let mut m = HashMap::new();
    // Inclusive line count: (exit_line - line) + 1.
    m.insert(
        "LOC".to_string(),
        (f.exit_line.saturating_sub(f.line) + 1) as f64,
    );
    m.insert("param_count".to_string(), f.parameters.len() as f64);
    // Positional-or-keyword parameters only (plan §6.4): `*, a=1, b=2` is
    // the *remedy* for a long parameter list, not an instance of it, and
    // `*args`/`**kwargs` are one slot each however many values they carry.
    m.insert(
        "positional_param_count".to_string(),
        f.parameters
            .iter()
            .filter(|p| !p.is_keyword_only && !p.is_varargs && !p.is_kwargs)
            .count() as f64,
    );
    m.insert("cyclomatic".to_string(), f.metrics.cyclomatic as f64);
    m.insert("nesting_depth".to_string(), f.metrics.nesting_depth as f64);
    m.insert("return_count".to_string(), f.metrics.return_count as f64);
    m
}

/// `class id → its methods`, built once per pass.
pub type MethodsByClass<'a> = HashMap<&'a str, Vec<&'a Function>>;

/// Group every method under its class in one pass over `functions`.
pub fn methods_by_class(graph: &ProjectedGraph) -> MethodsByClass<'_> {
    let mut index: MethodsByClass = HashMap::new();
    for f in graph.functions.values() {
        if let Some(class_id) = &f.parent_class {
            index.entry(class_id.as_str()).or_default().push(f.as_ref());
        }
    }
    index
}

/// Class metrics: field_count from `fields`, WMC = Σ method cyclomatic,
/// max_method_cyclomatic = max over methods, CBO = distinct coupled classes.
///
/// `Class.methods` IS populated (2.7), but method membership is still recovered
/// by scanning `functions` for `parent_class == class.id` — keeping a single
/// source of truth and parity with the rest of the engine.
pub fn metrics_for_class(
    c: &Class,
    graph: &ProjectedGraph,
    methods: &MethodsByClass<'_>,
) -> HashMap<String, f64> {
    let mut m = HashMap::new();
    m.insert("field_count".to_string(), c.fields.len() as f64);

    let mut wmc = 0usize;
    let mut max_cyclo = 0usize;
    let mut type_files: HashSet<&str> = HashSet::new();
    let mut method_count = 0usize;
    for f in methods.get(c.id.as_str()).into_iter().flatten() {
        let cyc = f.metrics.cyclomatic;
        wmc += cyc;
        method_count += 1;
        if cyc > max_cyclo {
            max_cyclo = cyc;
        }
        type_files.insert(f.parent_module.as_str());
    }
    m.insert("WMC".to_string(), wmc as f64);
    m.insert("max_method_cyclomatic".to_string(), max_cyclo as f64);
    m.insert("type_methods".to_string(), method_count as f64);
    m.insert("type_files".to_string(), type_files.len() as f64);
    m.insert(
        "CBO".to_string(),
        coupling_between_objects(c, graph, methods) as f64,
    );

    m
}

/// Candidate type names inside a field annotation: identifiers and dotted
/// paths (`Customer`, `list[Customer]`, `dict[str, pkg.Item]`,
/// `Customer | None`, `"ForwardRef"`). Anything unresolvable is skipped
/// by the caller — no builtin list is needed because stdlib names have no
/// class candidates, exactly like external bases.
fn field_type_names(annotation: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut cur = String::new();
    for ch in annotation.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '.' {
            cur.push(ch);
        } else if !cur.is_empty() {
            names.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        names.push(cur);
    }
    names
}

/// Coupling Between Objects: distinct other classes this class depends on,
/// via resolved bases, field-type annotations (§2.4), and resolved call
/// targets of its methods.
fn coupling_between_objects(
    c: &Class,
    graph: &ProjectedGraph,
    methods: &MethodsByClass<'_>,
) -> usize {
    let mut coupled: HashSet<EntityId> = HashSet::new();

    for b in &c.resolved_bases {
        if b != &c.id {
            coupled.insert(b.clone());
        }
    }

    // Field-type coupling: a field annotated with a class name couples to
    // that class (`customer: Customer` uses Customer). Candidates resolve
    // through the same tiers as bases (same-module → import-aware →
    // global-unique); stdlib names simply have no candidates and are
    // skipped, exactly like external bases. Ambiguous or self annotations
    // couple to nothing — CBO counts attributable coupling only.
    for f in &c.fields {
        if let Some(ann) = &f.annotation {
            for name in field_type_names(ann) {
                // Full dotted path first, then the leaf (`pkg.Customer`
                // resolves like a qualified base).
                let leaf = name.rsplit('.').next().unwrap_or(&name);
                let mut hit: Option<EntityId> = None;
                for cand in [name.as_str(), leaf] {
                    let mut xs =
                        crate::graph::CodeGraph::base_candidates(graph, cand, &c.parent_module);
                    xs.retain(|id| id != &c.id);
                    if xs.len() == 1 {
                        hit = Some(xs.into_iter().next().unwrap_or_default());
                        break;
                    }
                }
                if let Some(id) = hit {
                    if !id.is_empty() {
                        coupled.insert(id);
                    }
                }
            }
        }
    }

    for f in methods.get(c.id.as_str()).into_iter().flatten() {
        for call in &f.resolved_calls {
            if let Some(target_class) = target_class_of(call, graph) {
                if target_class != c.id {
                    coupled.insert(target_class);
                }
            }
        }
    }

    coupled.len()
}

fn target_class_of(call: &ResolvedCall, graph: &ProjectedGraph) -> Option<EntityId> {
    match call {
        ResolvedCall::Function(id) => graph.functions.get(id).and_then(|f| f.parent_class.clone()),
        ResolvedCall::Method { method, .. } => graph
            .functions
            .get(method)
            .and_then(|f| f.parent_class.clone()),
        ResolvedCall::Constructor(id) => Some(id.clone()),
        ResolvedCall::Builtin(_) | ResolvedCall::External(_) | ResolvedCall::Unresolved { .. } => {
            None
        }
    }
}

/// Stage 4 helper: build a CFG for `f` and return (cyclomatic, unreachable
/// blocks), or None when the body can't be located/parsed — the strangler's
/// silent fallback to AST numbers.
/// Stage 4/6.2 facts derived from one parsed function body.
pub(crate) struct CfgFacts {
    cyclomatic: usize,
    unreachable_blocks: usize,
    /// Count of statically-decided conditions; `None` = none found.
    dead_branches: Option<usize>,
}

fn refine_with_cfg(
    graph: &crate::types::ProjectedGraph,
    f: &crate::types::Function,
) -> Option<CfgFacts> {
    let module = graph.modules.get(&f.parent_module)?;
    // F14 follow-up: canonical module paths resolve via the indexed root.
    let src = crate::graph::module_resolution::read_project_file(&module.path.to_string_lossy());
    if src.is_empty() {
        return None;
    }
    let ts_lang = crate::graph::CodeGraph::ts_language(&module.language)?;
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_lang).ok()?;

    // Parse once per run per file is handled by the caller's content_hash
    // cache; here we parse the file and locate the body node by span.
    let tree = parser.parse(&src, None)?;
    let target = find_node_at_span(tree.root_node(), f.body_span)?;
    let cfg = crate::graph::cfg::ControlFlowGraph::build(&f.id, target, src.as_bytes());
    let dead_branches = crate::smells::const_eval::count_decided_conditions(target, &src);
    Some(CfgFacts {
        cyclomatic: cfg.cyclomatic(),
        unreachable_blocks: cfg.unreachable_blocks().len(),
        dead_branches,
    })
}

/// Deepest node whose byte range equals `span` exactly.
fn find_node_at_span<'a>(
    node: tree_sitter::Node<'a>,
    span: ByteSpan,
) -> Option<tree_sitter::Node<'a>> {
    if node.start_byte() == span.start && node.end_byte() == span.end {
        return Some(node);
    }
    if node.end_byte() < span.end || node.start_byte() > span.start {
        return None;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(hit) = find_node_at_span(child, span) {
            return Some(hit);
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;

    use crate::smells::engine::SmellEngine;
    use crate::smells::profile::Strictness;
    use crate::smells::rule::SmellRule;
    use crate::smells::types::{EvalContext, GraphAnalyses, Severity};
    use crate::types::ProjectedGraph;

    pub(crate) fn empty_graph() -> ProjectedGraph {
        ProjectedGraph {
            modules: HashMap::new(),
            classes: HashMap::new(),
            functions: HashMap::new(),
            imports: HashMap::new(),
            constants: HashMap::new(),
            type_aliases: HashMap::new(),
            routes: HashMap::new(),
            file_to_modules: HashMap::new(),
            module_by_dotted_name: HashMap::new(),
            module_path_index: HashMap::new(),
            importers: HashMap::new(),
            imports_by_importer: HashMap::new(),
            callers_by_callee: HashMap::new(),
            callees_by_caller: HashMap::new(),
            call_evidence: HashMap::new(),
            call_confidence: HashMap::new(),
            subclasses: HashMap::new(),
            implementers: HashMap::new(),
            decorated_by: HashMap::new(),
            instantiated_by: HashMap::new(),
            referenced_by: HashMap::new(),
            path_maps: crate::graph::path_maps::PathMaps::default(),
            overridden_by: HashMap::new(),
            overrides_base: HashMap::new(),
            ambiguous_bases: Vec::new(),
            synthetic_edges: Default::default(),
        }
    }

    fn ctx<'a>(
        graph: &'a ProjectedGraph,
        id: &'a str,
        name: &'a str,
        metrics: &'a HashMap<String, f64>,
    ) -> EvalContext<'a> {
        EvalContext {
            entity_id: id,
            entity_name: name,
            metrics,
            graph,
            strictness: Strictness::Normal,
            analyses: GraphAnalyses::default(),
        }
    }

    #[test]
    fn strictness_monotonicity_strict_implies_normal_implies_loose() {
        // Stage 0.4 contract: findings(Strict) ⊇ findings(Normal) ⊇
        // findings(Loose), pinned at the LongMethod LOC boundary (50).
        let g = empty_graph();
        let rule = crate::smells::rules::long_method::LongMethod::default();
        let fires_at = |loc: usize, s: Strictness| {
            let m = HashMap::from([
                ("LOC".to_string(), loc as f64),
                ("cyclomatic".to_string(), 1.0),
            ]);
            let mut c = ctx(&g, "a", "f", &m);
            c.strictness = s;
            rule.evaluate(&c).is_some()
        };

        for loc in [35usize, 60, 100] {
            let (strict, normal, loose) = (
                fires_at(loc, Strictness::Strict),
                fires_at(loc, Strictness::Normal),
                fires_at(loc, Strictness::Loose),
            );
            assert!(
                strict >= normal && normal >= loose,
                "monotonicity broken at LOC={loc}: strict={strict} normal={normal} loose={loose}"
            );
        }
        // Spot-check the bands actually differ where they should.
        assert!(
            fires_at(35, Strictness::Strict),
            "LOC 35 < strict limit 30? no — fires"
        );
        assert!(!fires_at(35, Strictness::Normal));
        assert!(fires_at(60, Strictness::Normal), "LOC 60 ≥ normal limit 50");
        assert!(!fires_at(60, Strictness::Loose));
        assert!(fires_at(100, Strictness::Loose), "LOC 100 ≥ loose limit 90");
    }

    #[test]
    fn test_long_parameter_list_boundaries() {
        let g = empty_graph();
        let rule = crate::smells::rules::long_parameter_list::LongParameterList::default();

        let m4 = HashMap::from([("param_count".to_string(), 4.0)]);
        assert!(
            rule.evaluate(&ctx(&g, "a", "f", &m4)).is_none(),
            "4 params is the threshold, not above it"
        );

        let m5 = HashMap::from([("param_count".to_string(), 5.0)]);
        let f = rule
            .evaluate(&ctx(&g, "a", "f", &m5))
            .expect("5 params triggers");
        assert_eq!(f.rule_id, "long-parameter-list");
        assert_eq!(f.severity, Severity::Info);
    }

    #[test]
    fn keyword_only_parameters_are_the_remedy_not_the_smell() {
        // Plan §6.4: `def __init__(self, parent=None, *, a=…, b=…, c=…)`
        // counted 5+ and fired on every Qt-style constructor. Only
        // positional-or-keyword parameters count.
        let g = empty_graph();
        let rule = crate::smells::rules::long_parameter_list::LongParameterList::default();

        let keyword_only = HashMap::from([
            ("param_count".to_string(), 7.0),
            ("positional_param_count".to_string(), 2.0),
        ]);
        assert!(
            rule.evaluate(&ctx(&g, "a", "__init__", &keyword_only))
                .is_none(),
            "keyword-only defaults are the fix for a long parameter list"
        );

        let long_positional = HashMap::from([
            ("param_count".to_string(), 8.0),
            ("positional_param_count".to_string(), 6.0),
        ]);
        let f = rule
            .evaluate(&ctx(&g, "a", "build", &long_positional))
            .expect("6 positional params still trigger");
        assert_eq!(f.severity, Severity::Medium);
        // The message says both numbers, so the reader knows the shape.
        assert!(
            f.message.contains("6 positional parameters"),
            "{}",
            f.message
        );
        assert!(f.message.contains("8 total"), "{}", f.message);
        assert_eq!(f.signals["total_param_count"], 8.0);
    }

    #[test]
    fn test_too_many_fields_boundary() {
        let g = empty_graph();
        let rule = crate::smells::rules::too_many_fields::TooManyFields::default();

        let m9 = HashMap::from([("field_count".to_string(), 9.0)]);
        assert!(rule.evaluate(&ctx(&g, "c", "C", &m9)).is_none());

        let m10 = HashMap::from([("field_count".to_string(), 10.0)]);
        assert!(rule.evaluate(&ctx(&g, "c", "C", &m10)).is_some());
    }

    #[test]
    fn test_god_class_requires_both_signals() {
        let g = empty_graph();
        let rule = crate::smells::rules::god_class::GodClass::default();

        let low_cbo = HashMap::from([("WMC".to_string(), 50.0), ("CBO".to_string(), 3.0)]);
        assert!(rule.evaluate(&ctx(&g, "c", "C", &low_cbo)).is_none());

        let hit = HashMap::from([("WMC".to_string(), 50.0), ("CBO".to_string(), 6.0)]);
        let f = rule
            .evaluate(&ctx(&g, "c", "C", &hit))
            .expect("both thresholds met");
        assert_eq!(f.severity, Severity::Medium);
    }

    #[test]
    fn test_engine_empty_graph_has_no_findings() {
        let g = empty_graph();
        let engine = SmellEngine::new();
        assert!(engine.run(&g).is_empty());
    }

    #[test]
    fn finding_key_collapses_id_variants_of_one_entity() {
        // BUGS_QUIRKS #9: stale + fresh versions of an entity coexist under
        // ID variants; the dedupe key must treat them as one.
        use super::finding_key;
        use crate::smells::types::Finding;
        let mk = |entity_id: &str| Finding {
            rule_id: "long-method".into(),
            entity_id: entity_id.into(),
            severity: Severity::High,
            message: "m".into(),
            signals: HashMap::new(),
        };
        assert_eq!(
            finding_key(&mk(".\\src\\a.py::f")),
            finding_key(&mk("./src/a.py::f"))
        );
        assert_eq!(
            finding_key(&mk("./SRC/a.py::f")),
            finding_key(&mk("./src/a.py::f"))
        );
        assert_ne!(
            finding_key(&mk("./src/a.py::f")),
            finding_key(&mk("./src/a.py::g"))
        );
        assert_ne!(
            finding_key(&mk("./src/a.py::f")),
            finding_key(&mk("./src/b.py::f"))
        );
    }
}

#[cfg(test)]
mod field_cbo_tests {
    use super::*;
    use crate::types::{EffectiveClass, Field, ParseQuality, SourceType};
    use std::sync::Arc;

    fn test_class(id: &str, name: &str, module: &str, fields: Vec<Field>) -> Class {
        Class {
            id: id.into(),
            name: name.into(),
            grammar_kind: "class_definition".into(),
            parent_module: module.into(),
            parent_class: None,
            bases: vec![],
            resolved_bases: vec![],
            resolved_interfaces: vec![],
            resolved_decorators: vec![],
            mro: vec![],
            mro_error: false,
            methods: vec![],
            fields,
            source: SourceType::Impl,
            decorators: vec![],
            effective: EffectiveClass::Plain,
            is_type_checking_only: false,
            line: 1,
            exit_line: 2,
            docstring: None,
            parse_quality: ParseQuality::Clean,
            content_hash: 0,
            span: ByteSpan { start: 0, end: 10 },
            name_span: ByteSpan { start: 0, end: 4 },
            body_span: ByteSpan { start: 10, end: 10 },
            decorators_span: None,
            embedding: crate::types::EmbeddingVec::default(),
        }
    }

    fn field(annotation: &str) -> Field {
        Field {
            name: "x".into(),
            annotation: Some(annotation.into()),
            source: SourceType::Impl,
            default_value: None,
            is_class_var: false,
            span: ByteSpan { start: 0, end: 1 },
            name_span: ByteSpan { start: 0, end: 1 },
        }
    }

    #[test]
    fn test_cbo_counts_resolvable_field_types() {
        // §2.4: `customer: Customer` couples Order to Customer; stdlib
        // names, self-annotations and ambiguous names couple to nothing.
        let mut g = super::tests::empty_graph();
        let customer = test_class("a.py::Customer", "Customer", "a.py::module", vec![]);
        let other = test_class("b.py::Customer", "Customer", "b.py::module", vec![]);
        let order = test_class(
            "a.py::Order",
            "Order",
            "a.py::module",
            vec![
                field("Customer"),
                field("list[Customer] | None"),
                field("str"),
                field("Order"),
            ],
        );
        for c in [customer, other, order.clone()] {
            g.classes.insert(c.id.clone(), Arc::new(c));
        }
        let methods: MethodsByClass = Default::default();
        // Same-module Customer is the unique hit; the b.py namesake makes
        // the global fallback ambiguous — but same-module tier wins first,
        // so Order couples exactly once.
        assert_eq!(coupling_between_objects(&order, &g, &methods), 1);
    }

    #[test]
    fn test_cbo_ignores_ambiguous_and_unknown_field_types() {
        let mut g = super::tests::empty_graph();
        // Two same-named classes in DIFFERENT modules, user in a third:
        // no tier yields a unique hit.
        let c1 = test_class("a.py::Item", "Item", "a.py::module", vec![]);
        let c2 = test_class("b.py::Item", "Item", "b.py::module", vec![]);
        let user = test_class(
            "c.py::Cart",
            "Cart",
            "c.py::module",
            vec![field("Item"), field("NoSuchType"), field("dict[str, int]")],
        );
        for c in [c1, c2, user.clone()] {
            g.classes.insert(c.id.clone(), Arc::new(c));
        }
        let methods: MethodsByClass = Default::default();
        assert_eq!(coupling_between_objects(&user, &g, &methods), 0);
    }
}
