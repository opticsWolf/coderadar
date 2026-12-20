use std::sync::Arc;

use super::CodeGraph;
use crate::types::*;

impl CodeGraph {
    /// Store an embedding vector on any entity type.
    ///
    /// One call clones the whole projection, so embedding a project one entity
    /// at a time is O(N²) in Arc clones. Prefer [`set_embeddings_bulk`] for
    /// more than a handful of entities — this is the single-entity case of it.
    ///
    /// [`set_embeddings_bulk`]: CodeGraph::set_embeddings_bulk
    pub fn set_embedding(
        &self,
        entity_id: &str,
        embedding: &[f64],
        content_hash: &str,
    ) -> Result<(), String> {
        let entries = vec![(
            entity_id.to_string(),
            embedding.to_vec(),
            content_hash.to_string(),
        )];
        let (_, missing) = self.set_embeddings_bulk(entries)?;
        match missing.into_iter().next() {
            Some(id) => Err(format!("Entity not found: {}", id)),
            None => Ok(()),
        }
    }

    /// The vector dimension this projection already holds, if any.
    ///
    /// Derived from stored vectors (first non-empty wins) rather than kept
    /// as a field, so pre-gate stores report what they actually contain.
    /// `None` means no vectors yet — any dimension may write first.
    fn embedding_dimension(&self) -> Option<usize> {
        let snap = self.snapshot();
        let lens = snap.functions.values().map(|e| &e.embedding);
        let lens = lens.chain(snap.classes.values().map(|e| &e.embedding));
        let lens = lens.chain(snap.modules.values().map(|e| &e.embedding));
        let lens = lens.chain(snap.imports.values().map(|e| &e.embedding));
        let lens = lens.chain(snap.constants.values().map(|e| &e.embedding));
        let mut lens = lens.chain(snap.type_aliases.values().map(|e| &e.embedding));
        lens.find_map(|e| (!e.vec.is_empty()).then_some(e.vec.len()))
    }

    /// Store many embeddings against a single projection clone.
    ///
    /// Returns `(applied, missing_ids)`. `compute_embeddings` looped
    /// `set_embedding` over every entity, cloning the entire `ProjectedGraph`
    /// once per entity — 10,000 full clones on a 10k-entity project, which is
    /// the dominant cost of `coderadar init --with-embeddings`.
    ///
    /// DR-11 dimension gate: one projection holds one dimension. A
    /// configured-model switch would otherwise mix vector widths silently
    /// and every cosine would score 0.0 — ranked nonsense presented as
    /// results. Mismatched entries fail the whole batch with an explicit
    /// error (nothing is stored); recompute from clean instead.
    pub fn set_embeddings_bulk(
        &self,
        entries: Vec<(String, Vec<f64>, String)>,
    ) -> Result<(usize, Vec<String>), String> {
        if entries.is_empty() {
            return Ok((0, vec![]));
        }
        if let Some(expected) = self.embedding_dimension() {
            for (entity_id, embedding, _) in &entries {
                if embedding.len() != expected {
                    return Err(format!(
                        "embedding dimension mismatch for {entity_id}: got {}-dim vectors, \
                         store holds {expected}-dim vectors (model switch?). Recompute from clean: \
                         compute_embeddings(recompute=True).",
                        embedding.len()
                    ));
                }
            }
        }
        let mut projection = (*self.snapshot()).clone();
        let mut applied = 0usize;
        let mut missing = Vec::new();

        for (entity_id, embedding, content_hash) in entries {
            let emb = EmbeddingVec {
                vec: embedding,
                hash: content_hash,
            };
            if let Some(e) = projection.functions.get_mut(&entity_id) {
                Arc::make_mut(e).embedding = emb;
            } else if let Some(e) = projection.classes.get_mut(&entity_id) {
                Arc::make_mut(e).embedding = emb;
            } else if let Some(e) = projection.modules.get_mut(&entity_id) {
                Arc::make_mut(e).embedding = emb;
            } else if let Some(e) = projection.imports.get_mut(&entity_id) {
                Arc::make_mut(e).embedding = emb;
            } else if let Some(e) = projection.constants.get_mut(&entity_id) {
                Arc::make_mut(e).embedding = emb;
            } else if let Some(e) = projection.type_aliases.get_mut(&entity_id) {
                Arc::make_mut(e).embedding = emb;
            } else {
                missing.push(entity_id);
                continue;
            }
            applied += 1;
        }

        self.commit_projection(projection);
        Ok((applied, missing))
    }

    /// Clear every stored embedding vector (DR-11 model-switch story).
    ///
    /// Keyed dedup hashes make a model switch regenerate everything, but
    /// the dimension gate rejects the mixed batch first — so switching
    /// models recomputes from clean via `compute_embeddings(recompute=True)`,
    /// which calls this before regenerating. Returns the cleared count.
    pub fn clear_all_embeddings(&self) -> usize {
        let mut projection = (*self.snapshot()).clone();
        let mut cleared = 0usize;
        let mut sweep = |emb: &mut EmbeddingVec| {
            if !emb.vec.is_empty() {
                *emb = EmbeddingVec::default();
                cleared += 1;
            }
        };
        for e in projection.functions.values_mut() {
            sweep(&mut Arc::make_mut(e).embedding);
        }
        for e in projection.classes.values_mut() {
            sweep(&mut Arc::make_mut(e).embedding);
        }
        for e in projection.modules.values_mut() {
            sweep(&mut Arc::make_mut(e).embedding);
        }
        for e in projection.imports.values_mut() {
            sweep(&mut Arc::make_mut(e).embedding);
        }
        for e in projection.constants.values_mut() {
            sweep(&mut Arc::make_mut(e).embedding);
        }
        for e in projection.type_aliases.values_mut() {
            sweep(&mut Arc::make_mut(e).embedding);
        }
        self.commit_projection(projection);
        cleared
    }

    /// Clear embedding vectors for all entities in a file.
    /// Called after mutation to invalidate stale embeddings. Returns the
    /// number of in-memory vectors actually cleared.
    pub fn clear_embeddings_for_file(&self, file_path: &str) -> usize {
        // Canonical ids are forward-slash root-relative (§5.1); the dot-prefixed
        // and backslashed spellings are kept as lookup fallbacks for stores
        // written before the migration.
        let canonical =
            super::module_resolution::canonical_file_form_with_root(file_path, &self.root);
        let normalized = file_path.replace(['\\', '/'], "/");
        let normalized = normalized.trim_start_matches("./").to_string();
        let module_id_a = format!("{canonical}::module");
        let module_id_b = format!("./{normalized}::module");
        let module_id_c = format!(".\\{}::module", normalized.replace('/', "\\"));
        let candidates = [&module_id_a, &module_id_b, &module_id_c];
        let mut projection = (*self.snapshot()).clone();
        let mut cleared = 0usize;
        let mut sweep = |embedding: &mut EmbeddingVec| {
            if !embedding.vec.is_empty() {
                *embedding = EmbeddingVec::default();
                cleared += 1;
            }
        };
        for candidate in &candidates {
            if let Some(module) = projection.modules.get(*candidate) {
                let ids: Vec<String> = module
                    .functions
                    .iter()
                    .chain(module.classes.iter())
                    .chain(module.imports.iter())
                    .chain(module.constants.iter())
                    .chain(module.type_aliases.iter())
                    .cloned()
                    .collect();
                for id in &ids {
                    if let Some(f) = projection.functions.get_mut(id) {
                        sweep(&mut std::sync::Arc::make_mut(f).embedding);
                    }
                    if let Some(c) = projection.classes.get_mut(id) {
                        sweep(&mut std::sync::Arc::make_mut(c).embedding);
                    }
                    if let Some(i) = projection.imports.get_mut(id) {
                        sweep(&mut std::sync::Arc::make_mut(i).embedding);
                    }
                    if let Some(c) = projection.constants.get_mut(id) {
                        sweep(&mut std::sync::Arc::make_mut(c).embedding);
                    }
                    if let Some(ta) = projection.type_aliases.get_mut(id) {
                        sweep(&mut std::sync::Arc::make_mut(ta).embedding);
                    }
                }
                break;
            }
        }
        self.commit_projection(projection);
        cleared
    }

    /// v0.5: Set a module's `__all__` star-export names list.
    /// Called from Python after static `__all__` analysis (exports.py).
    /// Enables resolution of `from X import *` wildcard imports.
    pub fn set_module_star_exports(&self, module_id: &str, names: Vec<String>) {
        self.set_module_star_exports_bulk(vec![(module_id.to_string(), names)]);
    }

    /// Set `__all__` for many modules against a single projection clone.
    ///
    /// `analyze()` calls this once per module with `__all__`; one clone per
    /// module is the same O(N²) shape as [`set_embeddings_bulk`].
    ///
    /// [`set_embeddings_bulk`]: CodeGraph::set_embeddings_bulk
    pub fn set_module_star_exports_bulk(&self, entries: Vec<(String, Vec<String>)>) -> usize {
        if entries.is_empty() {
            return 0;
        }
        let mut projection = (*self.snapshot()).clone();
        let mut applied = 0usize;
        for (module_id, names) in entries {
            // Accept any spelling the caller has (absolute, native
            // separators, legacy dot prefix): ids are canonical since the
            // plan-5.1 migration and callers should not have to know.
            let module_id = crate::canonical_lookup_id(&module_id);
            if let Some(module) = projection.modules.get_mut(&module_id) {
                Arc::make_mut(module).star_exports = Some(names);
                applied += 1;
            }
        }
        self.commit_projection(projection);
        applied
    }
}
