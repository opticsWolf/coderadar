// CodeRadar Stage 2 — token-level clone detection (Types 1–3).
//
// Three-layer funnel, mirroring fossil's detector design
// ("Merkle hashing, MinHash+LSH, and SimHash") with the layers we need now:
//
//   A  exact RAW-token hash   → Type-1 groups          O(n)
//   B  exact NORM-token hash  → Type-2 groups          O(n)
//   C  MinHash + banded LSH   → Type-3 candidates      O(n) + O(candidates)
//   verify candidates by true shingle-set Jaccard (APTED lands in Stage 6)
//
// Budget note: this orchestration stays < 300 LOC on purpose — fossil's
// equivalent sprawls across 900+. Fingerprint memoization is keyed by
// `Function.content_hash` so incremental runs re-tokenize only changed
// bodies; the store is an in-memory CACHE (plan §4 principle 9), never a
// second source of truth.

pub mod apted;
pub mod lsh_index;
pub mod minhash;
pub mod tokens;

use std::collections::HashMap;
use std::sync::Arc;

use crate::scoring::{clone_confidence, tier_of, Tier};
use crate::types::{ByteSpan, EntityId, Language, ProjectedGraph};

use self::lsh_index::LshIndex;
use self::minhash::MinHash;
use self::tokens::{tokenize_body, Mode};

const SHINGLE_K: usize = 6;

/// Fingerprint memo: content-hash → (fp, tree-hash, minhash, shingles,
/// labeled tree, weight). Factored out for `type_complexity` (clippy 0).
type FingerprintMemo = std::collections::HashMap<
    u64,
    (
        u64,
        u64,
        Arc<MinHash>,
        Arc<std::collections::HashSet<u64>>,
        Arc<Option<apted::LabeledTree>>,
        f64,
    ),
>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneType {
    Type1,
    Type2,
    Type3,
}

impl CloneType {
    pub fn as_str(self) -> &'static str {
        match self {
            CloneType::Type1 => "type-1",
            CloneType::Type2 => "type-2",
            CloneType::Type3 => "type-3",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CloneInstance {
    pub entity_id: EntityId,
    pub span: ByteSpan,
    /// File path the body lives in (for review links).
    pub file: String,
}

#[derive(Clone, Debug)]
pub struct CloneGroup {
    pub clone_type: CloneType,
    /// 1.0 for Types 1–2; for Type-3: average pairwise similarity — TED
    /// where both trees verified, shingle Jaccard otherwise.
    pub similarity: f64,
    pub instances: Vec<CloneInstance>,
    pub confidence_tier: Tier,
    /// Why this group is worth a second look before refactoring — visible
    /// rather than silently suppressed (plan §6.3). Currently
    /// `"literal-table"`: every instance is mostly literals, so identical
    /// *shape* does not imply duplicated logic.
    pub reason: Option<&'static str>,
}

#[derive(Clone, Copy, Debug)]
pub struct CloneOptions {
    pub min_lines: usize,
    pub min_similarity: f64,
}

impl Default for CloneOptions {
    fn default() -> Self {
        Self {
            min_lines: 10,
            min_similarity: 0.8,
        }
    }
}

/// One fingerprinted function body.
struct Fp {
    entity_id: EntityId,
    file: String,
    span: ByteSpan,
    lines: usize,
    raw_hash: u64,
    norm_hash: u64,
    sig: MinHash,
    shingles: std::collections::HashSet<u64>,
    /// Share of normalized tokens that are string/number literals.
    literal_density: f64,
}

/// Above this share of literal tokens a body is a *table*: dict/list literals
/// mapping keys to values. Distinct tables look identical after identifier
/// normalization (plan §6.3), so shape alone must not make them clones.
const LITERAL_TABLE_DENSITY: f64 = 0.5;

/// Whether two fingerprints are a parent/child pair: same file, one body
/// span strictly containing the other.
///
/// A parent's body text contains its nested function's, so shingle
/// similarity sees them as near-copies — `gallery._spin` and its inner
/// `draw` were reported as a clone pair (plan §6.2). Nesting is
/// composition, not duplication. Layers A and B cannot produce such a pair
/// (equal bodies cannot nest), so this guards the similarity layer.
fn nested(a: &Fp, b: &Fp) -> bool {
    if a.file != b.file {
        return false;
    }
    (a.span.start <= b.span.start && b.span.end <= a.span.end)
        || (b.span.start <= a.span.start && a.span.end <= b.span.end)
}

/// Share of normalized tokens that are string/number literals (plan §6.3).
fn literal_density(norm: &[u32]) -> f64 {
    if norm.is_empty() {
        return 0.0;
    }
    let literals = norm
        .iter()
        .filter(|t| **t == tokens::TOK_STR || **t == tokens::TOK_NUM)
        .count();
    literals as f64 / norm.len() as f64
}

/// Whether every member of a group is a literal table.
fn all_literal_tables(fps: &[Fp], members: &[usize]) -> bool {
    !members.is_empty()
        && members
            .iter()
            .all(|&i| fps[i].literal_density >= LITERAL_TABLE_DENSITY)
}

/// Verification threshold (plan §11.1): candidate pairs at or above this
/// shingle Jaccard get a second opinion from exact ordered tree-edit
/// distance, which sees statement order that bag-of-shingles misses.
const TED_VERIFY_FLOOR: f64 = 0.85;

fn xxh_tokens(tokens: &[u32]) -> u64 {
    let mut buf = Vec::with_capacity(tokens.len() * 4);
    for t in tokens {
        buf.extend_from_slice(&t.to_le_bytes());
    }
    xxhash_rust::xxh3::xxh3_64(&buf)
}

/// Detect clone groups across every function in the projection.
/// Memoizes tokenization by `content_hash` within this run.
pub fn detect_clones(graph: &ProjectedGraph, options: CloneOptions) -> Vec<CloneGroup> {
    let root = crate::indexed_root();
    detect_clones_with_root(graph, options, &root)
}

/// Clone detection bound to an explicit project root.
pub fn detect_clones_with_root(
    graph: &ProjectedGraph,
    options: CloneOptions,
    root: &std::path::Path,
) -> Vec<CloneGroup> {
    // Module sources read once each; language per module.
    let mut sources: HashMap<&EntityId, String> = HashMap::new();
    let mut languages: HashMap<&EntityId, Language> = HashMap::new();
    let mut paths: HashMap<&EntityId, String> = HashMap::new();
    for (mid, m) in &graph.modules {
        // F14 follow-up: module paths are canonical root-relative ids —
        // resolve against the indexed root, not the CWD.
        if let Ok(src) =
            std::fs::read_to_string(crate::graph::module_resolution::disk_path_for_with_root(
                &m.path.to_string_lossy(),
                root,
            ))
        {
            sources.insert(mid, src);
        }
        languages.insert(mid, m.language);
        paths.insert(mid, m.path.to_string_lossy().to_string());
    }

    // Fingerprint pass (memoized by content_hash within this run). The tree
    // memo shares the key: `None` = unverifiable (parse failure or size cap).
    let mut memo: FingerprintMemo = HashMap::new();
    let mut fps: Vec<Fp> = Vec::new();
    let mut trees: HashMap<EntityId, Arc<Option<apted::LabeledTree>>> = HashMap::new();
    let mut assigned: std::collections::HashSet<EntityId> = std::collections::HashSet::new();

    for (id, f) in &graph.functions {
        let lines = f.exit_line.saturating_sub(f.line).saturating_add(1);
        if lines < options.min_lines {
            continue;
        }
        let Some(src) = sources.get(&f.parent_module) else {
            continue;
        };
        let Some(body) = src.get(f.body_span.start..f.body_span.end) else {
            continue;
        };
        if body.trim().is_empty() {
            continue;
        }
        let lang = languages
            .get(&f.parent_module)
            .copied()
            .unwrap_or(Language::Python);

        let (raw_hash, norm_hash, sig, shingle_set, struct_tree, literal_density) =
            match memo.get(&f.content_hash) {
                Some(hit) => hit.clone(),
                None => {
                    let raw = tokenize_body(body, lang, Mode::Raw);
                    let norm = tokenize_body(body, lang, Mode::Normalized);
                    let rh = xxh_tokens(&raw);
                    let nh = xxh_tokens(&norm);
                    let shingle_set: std::collections::HashSet<u64> =
                        tokens::shingles(&norm, SHINGLE_K).collect();
                    let sig = MinHash::of(shingle_set.iter().copied());
                    let t = Arc::new(apted::structural_tree(src, lang, f.body_span));
                    let density = literal_density(&norm);
                    let hit = (rh, nh, Arc::new(sig), Arc::new(shingle_set), t, density);
                    memo.insert(f.content_hash, hit.clone());
                    hit
                }
            };

        trees.insert(id.clone(), Arc::clone(&struct_tree));

        fps.push(Fp {
            entity_id: id.clone(),
            file: paths.get(&f.parent_module).cloned().unwrap_or_default(),
            span: f.body_span,
            lines,
            raw_hash,
            norm_hash,
            sig: (*sig).clone(),
            shingles: (*shingle_set).clone(),
            literal_density,
        });
    }

    // §0.2 (DR-12): canonical fingerprint order BEFORE every layer (see
    // `cmp_fps`). Bucket/pair iteration stays HashMap-ordered — provably
    // output-irrelevant once members and groups are totally ordered.
    fps.sort_by(cmp_fps);

    // ── Layer A: Type-1 groups ────────────────────────────────────────
    let mut groups: Vec<CloneGroup> = Vec::new();
    let mut by_raw: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, fp) in fps.iter().enumerate() {
        by_raw.entry(fp.raw_hash).or_default().push(i);
    }
    for (_, members) in by_raw {
        if members.len() < 2 {
            continue;
        }
        members.iter().for_each(|i| {
            assigned.insert(fps[*i].entity_id.clone());
        });
        groups.push(build_group(CloneType::Type1, 1.0, &fps, &members));
    }

    // ── Layer B: Type-2 groups over the remainder ────────────────────
    // Match against ALL bodies — a renamed copy of a Type-1 pair is itself
    // a Type-2 clone even though its partners were classified first.
    let mut by_norm: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, fp) in fps.iter().enumerate() {
        by_norm.entry(fp.norm_hash).or_default().push(i);
    }
    for (_, members) in by_norm {
        // A lone unassigned body whose normalized stream matches already-
        // classified partners is STILL a Type-2 clone of them — require
        // ≥ 2 total matches, not ≥ 2 unassigned.
        let unassigned: Vec<usize> = members
            .iter()
            .copied()
            .filter(|i| !assigned.contains(&fps[*i].entity_id))
            .collect();
        if members.len() < 2 || unassigned.is_empty() {
            continue;
        }
        unassigned.iter().for_each(|i| {
            assigned.insert(fps[*i].entity_id.clone());
        });
        groups.push(build_group(CloneType::Type2, 1.0, &fps, &unassigned));
    }

    // ── Layer C: LSH candidates → verified Type-3 groups ─────────────
    let pool: Vec<usize> = fps
        .iter()
        .enumerate()
        .filter(|(_, fp)| !assigned.contains(&fp.entity_id))
        .map(|(i, _)| i)
        .collect();
    let mut lsh = LshIndex::new(16, 8);
    for (slot, i) in pool.iter().enumerate() {
        lsh.insert(slot as u32, fps[*i].sig.clone());
    }

    let mut uf: Vec<usize> = (0..pool.len()).collect();
    fn find(uf: &mut [usize], x: usize) -> usize {
        debug_assert!(
            x < uf.len(),
            "find: slot {} out of bounds (len {})",
            x,
            uf.len()
        );
        let mut x = x;
        while uf[x] != x {
            uf[x] = uf[uf[x]];
            x = uf[x];
        }
        x
    }
    for (a, b) in lsh.candidate_pairs() {
        // Union-find operates in SLOT space; fps indexes come after mapping.
        // F1 fix: bounds-checked mapping — a stale slot skips the pair
        // instead of panicking the worker thread and wedging the session.
        let (Some(&ia), Some(&ib)) = (pool.get(a as usize), pool.get(b as usize)) else {
            continue;
        };
        // A literal table only pairs with a table that is the *same* table
        // (identical after identifier normalization): distinct key/value
        // maps share their shape, which is not duplicated logic (§6.3).
        let table_pair = fps[ia].literal_density >= LITERAL_TABLE_DENSITY
            && fps[ib].literal_density >= LITERAL_TABLE_DENSITY;
        let sim = jaccard(&fps[ia].shingles, &fps[ib].shingles);
        let literal_ok = !table_pair || fps[ia].norm_hash == fps[ib].norm_hash;
        if sim >= options.min_similarity && literal_ok && !nested(&fps[ia], &fps[ib]) {
            // Stage 6.1 verification: strong shingle candidates must also
            // survive ordered TED. Unverifiable trees (no parser / over cap)
            // fall back to trusting the shingles — never guess.
            let verified = if sim >= TED_VERIFY_FLOOR {
                match (
                    trees.get(&fps[ia].entity_id).and_then(|t| (**t).as_ref()),
                    trees.get(&fps[ib].entity_id).and_then(|t| (**t).as_ref()),
                ) {
                    (Some(ta), Some(tb)) => {
                        apted::apted_similarity(ta, tb) >= options.min_similarity
                    }
                    _ => true,
                }
            } else {
                true
            };
            if verified {
                // Slots come from candidate_pairs (always < pool.len()),
                // but guard anyway: a panic here wedges the MCP session.
                if (a as usize) >= uf.len() || (b as usize) >= uf.len() {
                    continue;
                }
                let ra = find(&mut uf, a as usize);
                let rb = find(&mut uf, b as usize);
                if ra != rb {
                    uf[ra] = rb;
                }
            }
        }
    }
    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    // F1 fix: `uf` is indexed in SLOT space (0..pool.len()); `pool` holds
    // FPS indexes, which can exceed uf.len() once Type-1/Type-2 layers
    // filter the pool. The old `find(&mut uf, i)` used an fps index as a
    // uf index — panic (index == len) plus silent mis-clustering.
    for (slot, &i) in pool.iter().enumerate() {
        clusters.entry(find(&mut uf, slot)).or_default().push(i);
    }
    for (_, members) in clusters {
        if members.len() < 2 {
            continue;
        }
        // Group similarity: average of pairwise scores. Where both trees
        // verify (Stage 6.1), TED similarity is the more honest number;
        // otherwise the shingle Jaccard stands.
        let mut sum = 0.0;
        let mut pairs = 0usize;
        for x in 0..members.len() {
            for y in x + 1..members.len() {
                if nested(&fps[members[x]], &fps[members[y]]) {
                    continue; // composition, not duplication
                }
                let ja = jaccard(&fps[members[x]].shingles, &fps[members[y]].shingles);
                let score = if ja >= TED_VERIFY_FLOOR {
                    match (
                        trees
                            .get(&fps[members[x]].entity_id)
                            .and_then(|t| (**t).as_ref()),
                        trees
                            .get(&fps[members[y]].entity_id)
                            .and_then(|t| (**t).as_ref()),
                    ) {
                        (Some(ta), Some(tb)) => apted::apted_similarity(ta, tb),
                        _ => ja,
                    }
                } else {
                    ja
                };
                sum += score;
                pairs += 1;
            }
        }
        let sim = if pairs > 0 { sum / pairs as f64 } else { 0.0 };
        groups.push(build_group(CloneType::Type3, sim, &fps, &members));
    }

    groups.sort_by(cmp_groups);
    groups
}

fn jaccard(a: &std::collections::HashSet<u64>, b: &std::collections::HashSet<u64>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    inter as f64 / union as f64
}

/// §0.2 (DR-12): canonical fingerprint order — the plan's
/// `(file, span.start, span.end, entity_id)`. Every downstream list (bucket
/// members, pool slots, union-find input, group members) inherits whatever
/// order `fps` has, and `fps` is built from `graph.functions`, a HashMap
/// whose iteration order varies per process (RandomState).
fn cmp_fps(a: &Fp, b: &Fp) -> std::cmp::Ordering {
    (&a.file, a.span.start, a.span.end, &a.entity_id).cmp(&(
        &b.file,
        b.span.start,
        b.span.end,
        &b.entity_id,
    ))
}

/// §0.2 (DR-12): total order over groups — the observable boundary before
/// the `max_groups` cut. Exact duplicates tie on (size, similarity) by
/// construction; ties break on clone type, then the canonical member-id
/// list, so truncation keeps the same groups on every run. (`f64` has no
/// `Ord`; similarities live in [0,1], never NaN — `Equal` is unreachable.)
fn cmp_groups(a: &CloneGroup, b: &CloneGroup) -> std::cmp::Ordering {
    b.instances
        .len()
        .cmp(&a.instances.len())
        .then(
            b.similarity
                .partial_cmp(&a.similarity)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
        .then(a.clone_type.as_str().cmp(b.clone_type.as_str()))
        .then(cmp_instances(&a.instances, &b.instances))
}

fn cmp_instances(a: &[CloneInstance], b: &[CloneInstance]) -> std::cmp::Ordering {
    a.iter()
        .map(|i| (&i.file, i.span.start, i.span.end, &i.entity_id))
        .cmp(
            b.iter()
                .map(|i| (&i.file, i.span.start, i.span.end, &i.entity_id)),
        )
}

fn build_group(ty: CloneType, similarity: f64, fps: &[Fp], members: &[usize]) -> CloneGroup {
    let min_lines = members.iter().map(|&i| fps[i].lines).min().unwrap_or(0);
    // Belt: members arrive in canonical order already (sorted `fps`), but
    // re-sort here so `build_group` is output-canonical whatever order a
    // future layer hands it — bucket/pair iteration order is then provably
    // output-irrelevant (union-find connectivity never depended on it).
    let mut ordered: Vec<usize> = members.to_vec();
    ordered.sort_by(|&x, &y| cmp_fps(&fps[x], &fps[y]));
    CloneGroup {
        clone_type: ty,
        similarity,
        confidence_tier: tier_of(clone_confidence(similarity, min_lines)),
        // Visible, not silently suppressed: a group of data tables is a real
        // finding with a different remedy (shared data, not shared logic).
        reason: all_literal_tables(fps, members).then_some("literal-table"),
        instances: ordered
            .iter()
            .map(|&i| CloneInstance {
                entity_id: fps[i].entity_id.clone(),
                span: fps[i].span,
                file: fps[i].file.clone(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Function, ParseQuality};

    #[test]
    fn normalization_makes_renames_equivalent() {
        let a = tokenize_body("def f(x):\n    return x + 1", Language::Python, Mode::Raw);
        let b = tokenize_body("def g(y):\n    return y + 2", Language::Python, Mode::Raw);
        let na = tokenize_body(
            "def f(x):\n    return x + 1",
            Language::Python,
            Mode::Normalized,
        );
        let nb = tokenize_body(
            "def g(y):\n    return y + 2",
            Language::Python,
            Mode::Normalized,
        );
        assert_ne!(a, b, "raw streams keep identifier text");
        assert_eq!(na, nb, "normalized streams collapse renames");
        // Comments never participate.
        let c = tokenize_body(
            "def f(x):\n    # note\n    return x + 1",
            Language::Python,
            Mode::Raw,
        );
        assert_eq!(a, c);
    }

    #[test]
    fn minhash_estimates_jaccard() {
        let s1: Vec<u64> = (0..200).map(|i| (i as u64) * 2654435761u64).collect();
        let s2: Vec<u64> = s1.iter().map(|v| v + 7).collect(); // fully disjoint
        let m1 = MinHash::of(s1.iter().copied());
        let m2 = MinHash::of(s2.iter().copied());
        let m3 = MinHash::of(s1.iter().copied()); // identical
        assert!(m1.estimate_jaccard(&m3) == 1.0);
        assert!(m1.estimate_jaccard(&m2) < 0.05);
    }

    #[test]
    fn lsh_collides_identical_signatures() {
        let mut idx = LshIndex::new(16, 8);
        let sig = MinHash::of(0..500);
        idx.insert(0, sig.clone());
        idx.insert(1, sig.clone());
        let pairs = idx.candidate_pairs();
        assert!(pairs.contains(&(0, 1)), "identical signatures must collide");
    }

    #[test]
    fn layer_c_ted_verification_upgrades_similarity() {
        let dir = tempfile::tempdir().unwrap();
        // extended appends ONE extra statement to a long pipeline: the
        // normalized stream differs (so Types 1–2 cannot claim it), but the
        // token multiset barely moves, so shingle Jaccard clears the 0.85
        // verification floor and the pair rides into Layer C.
        let stmts: Vec<String> = (0..12)
            .map(|i| format!("    total = stage_{i}(total, x)"))
            .collect();
        let body_of = |extra: bool| {
            let mut v = stmts.clone();
            if extra {
                v.insert(6, "    total = audit_extra(total)".into());
            }
            format!(
                "    total = 0
{}
    return finish(total)
",
                v.join(
                    "
"
                )
            )
        };
        let src = format!(
            "def plain(x):
{}
def extended(x):
{}",
            body_of(false),
            body_of(true)
        );
        let src_path = dir.path().join("pipes.py");
        std::fs::write(&src_path, &src).unwrap();

        let mut g = crate::smells::engine::tests::empty_graph();
        let mut module = mk_module("pipes.py::module", &src_path);
        module.language = Language::Python;
        g.modules
            .insert("pipes.py::module".into(), Arc::new(module));

        // body_span covers the BODY ONLY (after the signature line) —
        // matching real extraction.
        let span_of = |name: &str| {
            let start = src.find(&format!("def {name}")).unwrap();
            let colon = src[start..]
                .find(
                    ":
",
                )
                .map(|rel| start + rel + 2)
                .unwrap();
            let end = src[colon..]
                .find(
                    "
def ",
                )
                .map(|rel| colon + rel)
                .unwrap_or(src.len());
            ByteSpan { start: colon, end }
        };
        for name in ["plain", "extended"] {
            let mut f = func_fp(name);
            f.id = format!("pipes.py::{name}");
            f.parent_module = "pipes.py::module".into();
            f.body_span = span_of(name);
            f.line = 1;
            f.exit_line = 20; // long enough to clear min_lines
            f.content_hash = xxhash_rust::xxh3::xxh3_64(name.as_bytes());
            g.functions.insert(format!("pipes.py::{name}"), Arc::new(f));
        }

        let groups = detect_clones(
            &g,
            CloneOptions {
                min_lines: 10,
                min_similarity: 0.8,
            },
        );
        let t3: Vec<_> = groups
            .iter()
            .filter(|grp| grp.clone_type == CloneType::Type3)
            .collect();
        assert_eq!(
            t3.len(),
            1,
            "plain vs extended must form exactly one Type-3 group, got {groups:?}"
        );

        // Both trees parse here and shingle Jaccard clears the 0.85 floor,
        // so the group similarity must be the TED value: below 1.0 (the
        // extra statement is real structural divergence) but above the
        // acceptance floor.
        let sim = t3[0].similarity;
        assert!(
            (0.8..1.0).contains(&sim),
            "TED must refine the estimate below exact equality, got {sim}"
        );
        assert_eq!(t3[0].instances.len(), 2);
    }

    #[test]
    fn detect_finds_type1_and_type2_on_fixture_dir() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("dup.py");
        let src: &str = "def clone_a(x):
    total = 0
    for i in range(20):
        total += i * x
    return total

def clone_b(x):
    total = 0
    for i in range(20):
        total += i * x
    return total

def clone_c(y):
    acc = 0
    for j in range(99):
        acc += j * y
    return acc

def unrelated(q):
    return sorted({k: v for k, v in q.items()}, reverse=True)[0]
";
        std::fs::write(&src_path, src).unwrap();

        // Build the projection by hand: one module record pointing at the
        // file, four functions whose body spans cover their bodies.
        let mut g = crate::smells::engine::tests::empty_graph();
        let mut module = mk_module("dup.py::module", &src_path);
        module.language = Language::Python;
        g.modules.insert("dup.py::module".into(), Arc::new(module));

        // body_span covers the BODY ONLY (after the signature line) —
        // matching real extraction, where spans start at the first body
        // token. Including the def line would make same-body clones differ
        // by their function name in RAW mode.
        let span_of = |name: &str| {
            let start = src.find(&format!("def {name}")).unwrap();
            let colon = src[start..].find(":\n").map(|rel| start + rel + 2).unwrap();
            let end = src[colon..]
                .find("\n\ndef ")
                .map(|rel| colon + rel)
                .unwrap_or(src.len());
            ByteSpan { start: colon, end }
        };
        let lines_of = |name: &str| src[span_of(name).start..span_of(name).end].lines().count();
        for name in ["clone_a", "clone_b", "clone_c", "unrelated"] {
            let mut f = func_fp(name);
            f.body_span = span_of(name);
            f.line = 1;
            f.exit_line = f.line + lines_of(name) - 1;
            f.content_hash = xxhash_rust::xxh3::xxh3_64(name.as_bytes());
            g.functions.insert(format!("dup.py::{name}"), Arc::new(f));
        }

        let groups = detect_clones(
            &g,
            CloneOptions {
                min_lines: 4,
                min_similarity: 0.7,
            },
        );

        let type_of = |name: &str| {
            groups
                .iter()
                .find(|grp| {
                    grp.instances
                        .iter()
                        .any(|inst| inst.entity_id.contains(&format!("::{name}")))
                })
                .map(|grp| grp.clone_type)
        };
        assert_eq!(
            type_of("clone_a"),
            Some(CloneType::Type1),
            "identical bodies form a Type-1 group"
        );
        assert_eq!(type_of("clone_b"), Some(CloneType::Type1));
        assert_eq!(
            type_of("clone_c"),
            Some(CloneType::Type2),
            "renamed body lands in a Type-2 group"
        );
        assert!(
            type_of("unrelated").is_none(),
            "dissimilar bodies must not be grouped"
        );
    }

    #[test]
    fn nested_functions_are_not_a_clone_pair() {
        // Plan §6.2: `gallery._spin` and its inner `draw` were reported as a
        // clone pair — a parent's body text contains the child's, so shingle
        // similarity sees near-copies. Nesting is composition.
        let src = "def outer(n):
    total = 0
    def inner(k):
        acc = k * 2
        acc += k * 3
        return acc
    for i in range(n):
        total += inner(i)
    return total
";
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("nested.py");
        std::fs::write(&src_path, src).unwrap();

        let mut g = crate::smells::engine::tests::empty_graph();
        let mut module = mk_module("nested.py::module", &src_path);
        module.language = Language::Python;
        g.modules
            .insert("nested.py::module".into(), Arc::new(module));

        // The inner span sits inside the outer one, as extraction records it.
        let outer_start = src.find(":\n").unwrap() + 2;
        let inner_start = src.find("def inner").unwrap();
        let inner_end = src.find("\n    for i in").unwrap();
        for (name, span) in [
            (
                "outer",
                ByteSpan {
                    start: outer_start,
                    end: src.len(),
                },
            ),
            (
                "inner",
                ByteSpan {
                    start: inner_start,
                    end: inner_end,
                },
            ),
        ] {
            let mut f = func_fp(name);
            f.body_span = span;
            f.content_hash = xxhash_rust::xxh3::xxh3_64(name.as_bytes());
            g.functions
                .insert(format!("nested.py::{name}"), Arc::new(f));
        }

        let groups = detect_clones(
            &g,
            CloneOptions {
                min_lines: 3,
                min_similarity: 0.5,
            },
        );
        assert!(
            groups.is_empty(),
            "a function and its nested child are not clones: {groups:?}"
        );
    }

    #[test]
    fn distinct_literal_tables_are_not_clones_but_identical_ones_are() {
        // Plan §6.3: two dict-literal tables with different keys share their
        // *shape* after identifier normalization — that is data, not
        // duplicated logic. Identical tables are still a real finding, and
        // say why.
        let src = "THEME_A = {\n    \"bg\": \"#101010\",\n    \"fg\": \"#e0e0e0\",\n    \"accent\": \"#4f9\",\n    \"border\": \"#333\",\n}\n\nTHEME_B = {\n    \"bg\": \"#ffffff\",\n    \"fg\": \"#000000\",\n    \"accent\": \"#06c\",\n    \"border\": \"#ccc\",\n}\n\nTHEME_C = {\n    \"bg\": \"#101010\",\n    \"fg\": \"#e0e0e0\",\n    \"accent\": \"#4f9\",\n    \"border\": \"#333\",\n}\n";
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("themes.py");
        std::fs::write(&src_path, src).unwrap();

        let mut g = crate::smells::engine::tests::empty_graph();
        let mut module = mk_module("themes.py::module", &src_path);
        module.language = Language::Python;
        g.modules
            .insert("themes.py::module".into(), Arc::new(module));

        let span_of = |name: &str| {
            let start = src.find(name).unwrap();
            let open = src[start..].find('{').map(|r| start + r + 1).unwrap();
            let end = src[open..].find('}').map(|r| open + r).unwrap();
            ByteSpan { start: open, end }
        };
        for name in ["THEME_A", "THEME_B", "THEME_C"] {
            let mut f = func_fp(name);
            f.id = format!("themes.py::{name}");
            f.parent_module = "themes.py::module".into();
            f.body_span = span_of(name);
            f.line = 1;
            f.exit_line = 6;
            f.content_hash = xxhash_rust::xxh3::xxh3_64(name.as_bytes());
            g.functions
                .insert(format!("themes.py::{name}"), Arc::new(f));
        }

        let groups = detect_clones(
            &g,
            CloneOptions {
                min_lines: 4,
                min_similarity: 0.6,
            },
        );
        let members_of = |groups: &[CloneGroup]| -> Vec<Vec<String>> {
            groups
                .iter()
                .map(|grp| {
                    let mut names: Vec<String> = grp
                        .instances
                        .iter()
                        .map(|i| i.entity_id.rsplit("::").next().unwrap().to_string())
                        .collect();
                    names.sort();
                    names
                })
                .collect()
        };
        let found = members_of(&groups);
        assert!(
            !found.iter().any(|m| m == &["THEME_A", "THEME_B"]),
            "different tables must not pair on shape alone: {found:?}"
        );
        let identical = groups
            .iter()
            .find(|grp| {
                let names = members_of(std::slice::from_ref(grp));
                names.first().map(|m| m == &["THEME_A", "THEME_C"]) == Some(true)
            })
            .expect("identical tables still group");
        assert_eq!(identical.reason, Some("literal-table"));
    }

    fn func_fp(name: &str) -> Function {
        Function {
            id: format!("dup.py::{name}"),
            name: name.into(),
            parent_module: "dup.py::module".into(),
            parent_class: None,
            parameters: vec![],
            return_type: None,
            calls: vec![],
            resolved_calls: vec![],
            decorators: vec![],
            setter_of: None,
            bindings: Vec::new(),
            refs: Vec::new(),
            resolved_refs: Vec::new(),
            resolved_decorators: vec![],
            trait_impl: None,
            line: 1,
            exit_line: 5,
            docstring: None,
            kind: crate::types::FunctionKind::Free,
            is_async: false,
            is_generator: false,
            source: crate::types::SourceType::Impl,
            signature_hash: 0,
            body_hash: 0,
            metrics: Default::default(),
            is_type_checking_only: false,
            parse_quality: ParseQuality::Clean,
            content_hash: 0,
            span: ByteSpan { start: 0, end: 10 },
            name_span: ByteSpan { start: 0, end: 1 },
            params_span: ByteSpan { start: 0, end: 1 },
            body_span: ByteSpan { start: 0, end: 10 },
            decorators_span: None,
            embedding: crate::types::EmbeddingVec {
                vec: vec![],
                hash: String::new(),
            },
        }
    }

    fn mk_module(id: &str, path: &std::path::Path) -> crate::types::Module {
        crate::types::Module {
            id: id.into(),
            name: id.into(),
            path: path.to_path_buf(),
            language: Language::Python,
            package: None,
            exports: vec![],
            star_exports: None,
            uses: Vec::new(),
            resolved_uses: Vec::new(),
            attr_reads: Vec::new(),
            classes: vec![],
            functions: vec![],
            imports: vec![],
            constants: vec![],
            type_aliases: vec![],
            parse_quality: ParseQuality::Clean,
            file_version: 1,
            content_hash: 0,
            embedding: crate::types::EmbeddingVec {
                vec: vec![],
                hash: String::new(),
            },
        }
    }
}
