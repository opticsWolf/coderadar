use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use super::module_resolution::{find_module_by_dotted_name, normalize_path_str};
use super::CodeGraph;
use crate::types::*;

/// Where a file diff's retirements land (P5d, B1).
///
/// Three states, and they are a sum rather than a bool plus an optional
/// name: the branch ingest collects removed ids and retires them on its
/// own lineage, the trunk retires its own, and a projection-only pass
/// (the branch sweep's staging) retires nothing. Spelling the third state
/// "false" and the second "true, None" left the combination (false,
/// Some(_)) constructible and meaningless.
#[derive(Clone, Copy)]
pub enum RetireScope<'a> {
    /// Projection-only: the caller retires later, on its own act.
    Skip,
    /// The trunk's own row space.
    Trunk,
    /// A branch's row space (P5d B1's lineage routing).
    Branch(&'a str),
}

impl CodeGraph {
    /// Close removed entities in the persistent ledger and report failures.
    ///
    /// Best-effort by design: the projection is the source of truth for
    /// queries, and a ledger write that fails must not fail the update. It is
    /// reported, not swallowed. `valid_from` is the retirement stamp — the
    /// clock on the live path, commit time on the P5 ingest path (DR-41).
    /// [`Self::retire_in_store_on`] without the warning: close removed
    /// entities in the ledger and report failures (P5d slice B adds the
    /// lineage — a branch observation's removed entities retire on that
    /// branch, through the branch's own act; `None` keeps the trunk's).
    pub(crate) fn try_retire_in_store_on<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a EntityId>,
        valid_from: &str,
        lineage: Option<&str>,
    ) -> Option<String> {
        let store = self.store.as_ref()?;
        let ids: Vec<String> = ids.into_iter().cloned().collect();
        if ids.is_empty() {
            return None;
        }
        let lineage = lineage.unwrap_or("main");
        if let Err(e) = store.retire_entities_for_lineage_at(&ids, lineage, valid_from) {
            return Some(format!(
                "could not retire {} removed entities: {:?}",
                ids.len(),
                e
            ));
        }
        None
    }

    pub(crate) fn retire_in_store_on<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a EntityId>,
        valid_from: &str,
        lineage: Option<&str>,
    ) {
        if let Some(message) = self.try_retire_in_store_on(ids, valid_from, lineage) {
            eprintln!("Warning: {message}");
        }
    }

    /// Remove all entities belonging to a file from the projection.
    /// Returns set of entity IDs that were removed (for downstream resolution).
    pub fn remove_file_entities(
        &self,
        projection: &mut ProjectedGraph,
        file_path: &str,
        valid_from: &str,
        lineage: Option<&str>,
    ) -> BTreeSet<EntityId> {
        let mut removed = BTreeSet::new();

        // Normalize the lookup path for cross-platform consistency
        let lookup = normalize_path_str(file_path);

        // Find all module IDs for this file — try both raw and normalized
        let module_ids: Vec<EntityId> = projection
            .file_to_modules
            .get(&PathBuf::from(&lookup))
            .or_else(|| projection.file_to_modules.get(&PathBuf::from(file_path)))
            .cloned()
            .unwrap_or_default();

        if module_ids.is_empty() {
            // Fallback: entity IDs start with file_path, find them by prefix
            // scan. R2-4: ids are canonical (`x/y.py::f`) since F14, so the
            // bare normalized prefix never matches -- try the canonical form
            // too, or this whole branch silently keeps everything. The legacy
            // dot-prefixed spellings are included so a store written before
            // the migration still converges on the first update. Collect
            // across ALL entity maps (functions/classes alone left constants,
            // aliases, imports and the module itself behind).
            let canon = super::module_resolution::canonical_file_form(file_path);
            let legacy = lookup.trim_start_matches("./").trim_start_matches(".\\");
            let prefixes = [
                format!("{}::", lookup),
                format!("{}::", canon),
                format!("./{}::", legacy),
                format!(".\\{}::", legacy.replace('/', "\\")),
            ];
            let matches = |id: &str| prefixes.iter().any(|p| id.starts_with(p.as_str()));
            for func_id in projection.functions.keys() {
                if matches(func_id) && !removed.contains(func_id) {
                    removed.insert(func_id.clone());
                }
            }
            for class_id in projection.classes.keys() {
                if matches(class_id) && !removed.contains(class_id) {
                    removed.insert(class_id.clone());
                }
            }
            for id in projection.constants.keys() {
                if matches(id) && !removed.contains(id) {
                    removed.insert(id.clone());
                }
            }
            for id in projection.type_aliases.keys() {
                if matches(id) && !removed.contains(id) {
                    removed.insert(id.clone());
                }
            }
            for id in projection.imports.keys() {
                if matches(id) && !removed.contains(id) {
                    removed.insert(id.clone());
                }
            }
            for id in projection.modules.keys() {
                if matches(id) && !removed.contains(id) {
                    removed.insert(id.clone());
                }
            }
            // §1.3: routes match by id prefix (file-prefixed ids) or by
            // the struct's file_path.
            for (id, r) in projection.routes.iter() {
                if (matches(id) || r.file_path == file_path || r.file_path == lookup)
                    && !removed.contains(id)
                {
                    removed.insert(id.clone());
                }
            }
            // Remove entities directly without module lookup
            for id in &removed.clone() {
                projection.functions.remove(id);
                projection.classes.remove(id);
                projection.imports.remove(id);
                projection.constants.remove(id);
                projection.type_aliases.remove(id);
                projection.modules.remove(id);
                projection.routes.remove(id);
                projection.callers_by_callee.remove(id);
                projection.callees_by_caller.remove(id);
                projection.subclasses.remove(id);
                projection.overridden_by.remove(id);
            }
            // Clean up stale entries
            projection.callers_by_callee.retain(|_, callees| {
                callees.retain(|cid| !removed.contains(cid));
                !callees.is_empty()
            });
            projection.callees_by_caller.retain(|_, callers| {
                callers.retain(|cid| !removed.contains(cid));
                !callers.is_empty()
            });
            projection
                .synthetic_edges
                .retain(|(s, t)| !removed.contains(s) && !removed.contains(t));
            self.retire_in_store_on(removed.iter(), valid_from, lineage);
            return removed;
        }

        for module_id in &module_ids {
            removed.insert(module_id.clone());

            // Collect entity IDs to remove by checking parent_module
            let funcs_to_remove: Vec<EntityId> = projection
                .functions
                .iter()
                .filter(|(_, f)| &f.parent_module == module_id)
                .map(|(id, _)| id.clone())
                .collect();

            let classes_to_remove: Vec<EntityId> = projection
                .classes
                .iter()
                .filter(|(_, c)| &c.parent_module == module_id)
                .map(|(id, _)| id.clone())
                .collect();

            let imports_to_remove: Vec<EntityId> = projection
                .imports
                .iter()
                .filter(|(id, _)| id.starts_with(&format!("{}::", file_path)))
                .map(|(id, _)| id.clone())
                .collect();

            let constants_to_remove: Vec<EntityId> = projection
                .constants
                .iter()
                .filter(|(id, _)| id.starts_with(&format!("{}::", file_path)))
                .map(|(id, _)| id.clone())
                .collect();

            let aliases_to_remove: Vec<EntityId> = projection
                .type_aliases
                .iter()
                .filter(|(id, _)| id.starts_with(&format!("{}::", file_path)))
                .map(|(id, _)| id.clone())
                .collect();

            // Remove entities and their edge entries
            for id in &funcs_to_remove {
                projection.functions.remove(id);
                projection.callers_by_callee.remove(id);
                projection.callees_by_caller.remove(id);
                removed.insert(id.clone());
            }
            for id in &classes_to_remove {
                projection.classes.remove(id);
                projection.callers_by_callee.remove(id);
                projection.callees_by_caller.remove(id);
                projection.subclasses.remove(id);
                projection.overridden_by.remove(id);
                removed.insert(id.clone());
            }
            for id in &imports_to_remove {
                projection.imports.remove(id);
                removed.insert(id.clone());
            }
            for id in &constants_to_remove {
                projection.constants.remove(id);
                removed.insert(id.clone());
            }
            for id in &aliases_to_remove {
                projection.type_aliases.remove(id);
                removed.insert(id.clone());
            }

            // Remove the module itself
            projection.modules.remove(module_id);
        }

        // §1.3: routes are file-keyed but not module members, so neither
        // sweep above finds them. Match on the struct's file_path (plus id
        // prefixes for pre-canonical spellings); the shared cleanup below
        // scrubs their index pairs and the ledger retire covers concepts.
        let route_prefixes = [format!("{}::", file_path), format!("{}::", lookup)];
        let routes_to_remove: Vec<EntityId> = projection
            .routes
            .iter()
            .filter(|(id, r)| {
                r.file_path == file_path
                    || r.file_path == lookup
                    || route_prefixes.iter().any(|p| id.starts_with(p.as_str()))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &routes_to_remove {
            projection.routes.remove(id);
            projection.callers_by_callee.remove(id);
            projection.callees_by_caller.remove(id);
            removed.insert(id.clone());
        }

        // Clean up callers_by_callee entries that reference removed entities
        projection.callers_by_callee.retain(|_, callees| {
            callees.retain(|cid| !removed.contains(cid));
            !callees.is_empty()
        });
        projection.callees_by_caller.retain(|_, callers| {
            callers.retain(|cid| !removed.contains(cid));
            !callers.is_empty()
        });
        // ... and the synthetic pair registry (keyed by pair, not endpoint).
        projection
            .synthetic_edges
            .retain(|(s, t)| !removed.contains(s) && !removed.contains(t));

        self.retire_in_store_on(removed.iter(), valid_from, lineage);
        removed
    }

    /// Drop a deleted file from the graph entirely.
    ///
    /// `update_file` cannot express this: it re-reads the file, and a file
    /// that is gone has no content to diff against. Without this the watcher
    /// had nothing to call on a deletion, so removed files stayed in the
    /// projection, in the ledger, and in every query result until the next
    /// full `analyze`.
    ///
    /// Returns the ids that went away.
    pub fn remove_file(&self, file_path: &str) -> Vec<EntityId> {
        self.remove_file_on(file_path, None)
    }

    /// A deletion observation on a named lineage (P5d slice B): the same
    /// removal, retiring on the lineage the deletion was seen on.
    pub fn remove_file_on(&self, file_path: &str, lineage: Option<&str>) -> Vec<EntityId> {
        let normalized = normalize_path_str(file_path);
        let mut projection = (*self.snapshot()).clone();
        let removed = self.remove_file_entities(
            &mut projection,
            &normalized,
            &crate::storage::now_iso8601(),
            lineage,
        );
        // The file→module mapping outlives the module otherwise, and a
        // recreated file would resolve to an id that is no longer there.
        projection
            .file_to_modules
            .remove(&PathBuf::from(&normalized));
        projection.file_to_modules.remove(&PathBuf::from(file_path));
        // Keep the dotted-name index honest — a deleted module left in it
        // would resolve imports to an id that no longer exists.
        super::module_resolution::rebuild_module_path_index(&mut projection);
        self.commit_projection(projection);
        removed.into_iter().collect()
    }

    /// Diff-based incremental update: compare new units against existing projection
    /// entities and only insert/remove entities that actually changed. Unchanged
    /// entities (same ID + same content hashes) are left in place, avoiding
    /// unnecessary hashmap churn and edge recalculation.
    /// Returns (inserted_count, removed_count, removed_ids,
    /// retirement_error). The retire lands where `retire` says: the
    /// caller decides, because a branch collect retires on its own
    /// lineage later and the trunk retires its own here.
    pub fn apply_diff_update(
        &self,
        projection: &mut ProjectedGraph,
        units: &[ExtractedUnit],
        file_path: &str,
        language: &Language,
        valid_from: &str,
        retire: RetireScope<'_>,
    ) -> (usize, usize, Vec<EntityId>, Option<String>) {
        // 1. Collect old entity hashes from projection.
        //    Normalize entity IDs for cross-platform prefix matching.
        let normalized_file_path = normalize_path_str(file_path);

        let mut inserted = 0usize;
        let mut removed = 0usize;
        // Kept so the ledger can be told what went away; the counter alone
        // says how many, which is not enough to retire them.
        let mut removed_ids: Vec<EntityId> = Vec::new();

        // F14 convergence (one-time per entity): fresh units mint the
        // canonical spelling while the projection may still hold a pre-fix
        // one (`tests/x.py::f`, rooted-walk `sub\x.py::f`). Normalized ids
        // match, so without this the stale spelling would survive next to
        // the canonical insert — the duplication the `canonical()` reuse
        // below used to paper over by pinning the old spelling forever.
        // Drop stale spellings up front; step 4 inserts the canonical ones
        // (counted as removed + added exactly once).
        let new_spellings: std::collections::HashMap<EntityId, EntityId> = units
            .iter()
            .map(|u| (normalize_path_str(&u.entity_id()), u.entity_id()))
            .collect();
        {
            let mut respelled: Vec<EntityId> = Vec::new();
            let mut note = |id: &EntityId| {
                let normalized = normalize_path_str(id);
                if !normalized.starts_with(&normalized_file_path) {
                    return;
                }
                if let Some(canon) = new_spellings.get(&normalized) {
                    if canon != id {
                        respelled.push(id.clone());
                    }
                }
            };
            for id in projection.functions.keys() {
                note(id);
            }
            for id in projection.classes.keys() {
                note(id);
            }
            for id in projection.imports.keys() {
                note(id);
            }
            for id in projection.constants.keys() {
                note(id);
            }
            for id in projection.type_aliases.keys() {
                note(id);
            }
            for id in projection.modules.keys() {
                note(id);
            }
            for id in respelled {
                projection.functions.remove(&id);
                projection.classes.remove(&id);
                projection.imports.remove(&id);
                projection.constants.remove(&id);
                projection.type_aliases.remove(&id);
                projection.modules.remove(&id);
                projection.callers_by_callee.remove(&id);
                projection.callees_by_caller.remove(&id);
                projection.subclasses.remove(&id);
                projection.overridden_by.remove(&id);
                removed_ids.push(id);
                removed += 1;
            }
        }

        // Map normalized id → the exact spelling the projection already stores.
        //
        // `analyze` walks with OS separators and records `.\p.py::f`; this path
        // normalizes first and extracts `p.py::f`. Inserting under the extracted
        // spelling left the walker's entry untouched, so every updated entity
        // was duplicated and its id — the handle agents hold across calls —
        // silently forked. Reuse the stored spelling instead.
        let mut existing_ids: std::collections::HashMap<EntityId, EntityId> =
            std::collections::HashMap::new();
        {
            let mut note = |id: &EntityId| {
                let normalized = normalize_path_str(id);
                if normalized.starts_with(&normalized_file_path) {
                    existing_ids.entry(normalized).or_insert_with(|| id.clone());
                }
            };
            for id in projection.functions.keys() {
                note(id);
            }
            for id in projection.classes.keys() {
                note(id);
            }
            for id in projection.imports.keys() {
                note(id);
            }
            for id in projection.constants.keys() {
                note(id);
            }
            for id in projection.type_aliases.keys() {
                note(id);
            }
            for id in projection.modules.keys() {
                note(id);
            }
        }
        let canonical = |id: &str| -> EntityId {
            existing_ids
                .get(&normalize_path_str(id))
                .cloned()
                .unwrap_or_else(|| id.to_string())
        };

        // Keyed by normalized id so the lookup in step 4 can find it — it was
        // keyed raw and looked up normalized, so every function missed and was
        // re-inserted, defeating the diff.
        let old_hashes: std::collections::HashMap<EntityId, (EntityId, u64, u64)> = projection
            .functions
            .iter()
            .filter(|(id, _)| normalize_path_str(id).starts_with(&normalized_file_path))
            .map(|(id, f)| {
                (
                    normalize_path_str(id),
                    (id.clone(), f.signature_hash, f.body_hash),
                )
            })
            .collect();

        // Keyed by NORMALIZED id (like `old_hashes` above). The raw stored
        // spelling (OS separators) never matches the normalized new id, so
        // with raw keys every unchanged entity in the file looked "new" and
        // was re-inserted on every update — module `imports` membership
        // duplicated and `entities_added` inflated.
        let old_classes: std::collections::BTreeSet<EntityId> = projection
            .classes
            .keys()
            .filter(|id| normalize_path_str(id).starts_with(&normalized_file_path))
            .map(|id| normalize_path_str(id))
            .collect();
        let old_imports: std::collections::BTreeSet<EntityId> = projection
            .imports
            .keys()
            .filter(|id| normalize_path_str(id).starts_with(&normalized_file_path))
            .map(|id| normalize_path_str(id))
            .collect();
        let old_constants: std::collections::BTreeSet<EntityId> = projection
            .constants
            .keys()
            .filter(|id| normalize_path_str(id).starts_with(&normalized_file_path))
            .map(|id| normalize_path_str(id))
            .collect();
        let old_aliases: std::collections::BTreeSet<EntityId> = projection
            .type_aliases
            .keys()
            .filter(|id| normalize_path_str(id).starts_with(&normalized_file_path))
            .map(|id| normalize_path_str(id))
            .collect();

        // 2. Build new entity ID sets (normalized for cross-platform matching).
        let normalize_id = |id: &str| normalize_path_str(id);
        let new_funcs: std::collections::BTreeSet<EntityId> = units
            .iter()
            .filter_map(|u| match u {
                ExtractedUnit::Function(f) => Some(normalize_id(&f.id)),
                _ => None,
            })
            .collect();
        let new_classes: std::collections::BTreeSet<EntityId> = units
            .iter()
            .filter_map(|u| match u {
                ExtractedUnit::Class(c) => Some(normalize_id(&c.id)),
                _ => None,
            })
            .collect();
        let new_imports: std::collections::BTreeSet<EntityId> = units
            .iter()
            .filter_map(|u| match u {
                ExtractedUnit::Import(i) => Some(normalize_id(&i.id)),
                _ => None,
            })
            .collect();
        let new_constants: std::collections::BTreeSet<EntityId> = units
            .iter()
            .filter_map(|u| match u {
                ExtractedUnit::Constant(c) => Some(normalize_id(&c.id)),
                _ => None,
            })
            .collect();
        let new_aliases: std::collections::BTreeSet<EntityId> = units
            .iter()
            .filter_map(|u| match u {
                ExtractedUnit::TypeAlias(t) => Some(normalize_id(&t.id)),
                _ => None,
            })
            .collect();

        // (`inserted`/`removed`/`removed_ids` are declared up top — the F14
        // respell pass in §1 already counted its one-time removals.)

        // 3. Remove entities that don't exist in new units
        let remove_entity = |id: &str,
                             proj: &mut ProjectedGraph,
                             removed: &mut usize,
                             removed_ids: &mut Vec<EntityId>| {
            proj.functions.remove(id);
            proj.classes.remove(id);
            proj.imports.remove(id);
            proj.constants.remove(id);
            proj.type_aliases.remove(id);
            proj.modules.remove(id);
            proj.callers_by_callee.remove(id);
            proj.callees_by_caller.remove(id);
            proj.subclasses.remove(id);
            proj.overridden_by.remove(id);
            removed_ids.push(id.to_string());
            *removed += 1;
        };

        let module_id = canonical(&format!("{}::module", file_path));

        for (_, (stored_id, _, _)) in old_hashes.iter().filter(|(n, _)| !new_funcs.contains(*n)) {
            remove_entity(stored_id, projection, &mut removed, &mut removed_ids);
        }
        // `id` is normalized; map back to the stored spelling before removing
        // (removing a spelling that is not there leaves a duplicate behind).
        for id in old_classes.iter().filter(|id| !new_classes.contains(*id)) {
            remove_entity(&canonical(id), projection, &mut removed, &mut removed_ids);
        }
        for id in old_imports.iter().filter(|id| !new_imports.contains(*id)) {
            remove_entity(&canonical(id), projection, &mut removed, &mut removed_ids);
        }
        for id in old_constants
            .iter()
            .filter(|id| !new_constants.contains(*id))
        {
            remove_entity(&canonical(id), projection, &mut removed, &mut removed_ids);
        }
        for id in old_aliases.iter().filter(|id| !new_aliases.contains(*id)) {
            remove_entity(&canonical(id), projection, &mut removed, &mut removed_ids);
        }

        // 4. Insert new entities + re-insert changed ones (hash mismatch)
        // F14: the Module unit is upserted too — previously only members
        // were, so a file added via update_file had functions but no
        // module: module lookups (slop scan, file_to_modules, parent
        // resolution) went blind on every update-ingested file.
        let mut member_ids: std::collections::HashMap<&str, Vec<EntityId>> =
            std::collections::HashMap::new();
        for unit in units {
            let (kind, id) = match unit {
                ExtractedUnit::Function(f) => ("f", f.id.clone()),
                ExtractedUnit::Class(c) => ("c", c.id.clone()),
                ExtractedUnit::Import(i) => ("i", i.id.clone()),
                ExtractedUnit::Constant(k) => ("k", k.id.clone()),
                ExtractedUnit::TypeAlias(t) => ("t", t.id.clone()),
                _ => continue,
            };
            let canon = canonical(&id);
            member_ids.entry(kind).or_default().push(canon);
        }
        for unit in units {
            let id = unit.entity_id();
            let canon_id = canonical(&id);
            // An edit above an untouched entity moves its line and byte spans.
            // The content hash still matches, so skipping it would leave every
            // reader (`read-source`, `replace_body`, `node`) pointing at the
            // old bytes. Refresh moved entities in place without counting them
            // as added.
            let position_stale = match unit {
                ExtractedUnit::Function(f) => {
                    projection.functions.get(&canon_id).is_some_and(|old| {
                        old.line != f.line
                            || old.exit_line != f.exit_line
                            || old.span != f.span
                            || old.name_span != f.name_span
                            || old.params_span != f.params_span
                            || old.body_span != f.body_span
                            || old.decorators_span != f.decorators_span
                    })
                }
                ExtractedUnit::Class(c) => projection.classes.get(&canon_id).is_some_and(|old| {
                    old.line != c.line
                        || old.exit_line != c.exit_line
                        || old.span != c.span
                        || old.name_span != c.name_span
                        || old.body_span != c.body_span
                        || old.decorators_span != c.decorators_span
                }),
                ExtractedUnit::Constant(k) => projection
                    .constants
                    .get(&canon_id)
                    .is_some_and(|old| old.span != k.span || old.name_span != k.name_span),
                ExtractedUnit::TypeAlias(t) => projection
                    .type_aliases
                    .get(&canon_id)
                    .is_some_and(|old| old.span != t.span || old.name_span != t.name_span),
                _ => false,
            };
            let content_changed = match unit {
                ExtractedUnit::Function(f) => old_hashes
                    .get(&normalize_id(&f.id))
                    .is_none_or(|(_, sig, body)| f.signature_hash != *sig || f.body_hash != *body),
                ExtractedUnit::Class(_) => !old_classes.contains(&normalize_id(&id)),
                // R2-17: import ids are line-stable (`file::import@N`), so a
                // binding edit on the same line (`combine` -> `combine_r2`)
                // keeps its id and an ID-presence check would keep the stale
                // names forever. Functions compare content hashes; imports
                // carry none, so always replace (same id, fresh content).
                ExtractedUnit::Import(_) => true,
                ExtractedUnit::Constant(_) => !old_constants.contains(&normalize_id(&id)),
                ExtractedUnit::TypeAlias(_) => !old_aliases.contains(&normalize_id(&id)),
                ExtractedUnit::Module(m) => match projection.modules.get(&module_id) {
                    // Unchanged module: skip the upsert so clean updates
                    // stay (0, 0). Anything else (missing, re-parsed
                    // quality/content change) rewrites it below.
                    Some(existing)
                        if existing.content_hash == m.content_hash
                            && existing.parse_quality == m.parse_quality =>
                    {
                        false
                    }
                    _ => true,
                },
                ExtractedUnit::Field(_) => true,
            };
            let needs_insert = content_changed || position_stale;

            if !needs_insert {
                continue;
            }

            // Remove the old version first (for modified entities). Use the id
            // the projection actually stores it under, not the normalized one —
            // removing a spelling that is not there leaves a duplicate behind.
            let norm_id = canonical(&id);
            projection.functions.remove(&norm_id);
            projection.classes.remove(&norm_id);
            projection.imports.remove(&norm_id);
            projection.constants.remove(&norm_id);
            projection.type_aliases.remove(&norm_id);
            projection.callers_by_callee.remove(&norm_id);
            projection.callees_by_caller.remove(&norm_id);
            projection.subclasses.remove(&norm_id);
            projection.overridden_by.remove(&norm_id);

            match unit {
                ExtractedUnit::Function(f) => {
                    let entity_id = canonical(&f.id);
                    let func = Function::from_extracted(
                        f,
                        entity_id.clone(),
                        module_id.clone(),
                        f.parent_class.as_deref().map(canonical),
                    );
                    projection.functions.insert(entity_id, Arc::new(func));
                    if content_changed {
                        inserted += 1;
                    }
                }
                ExtractedUnit::Class(c) => {
                    let entity_id = canonical(&c.id);
                    let class = Class::from_extracted(
                        c,
                        entity_id.clone(),
                        module_id.clone(),
                        c.parent_class.as_deref().map(canonical),
                    );
                    projection.classes.insert(entity_id, Arc::new(class));
                    if content_changed {
                        inserted += 1;
                    }
                }
                ExtractedUnit::Import(i) => {
                    let entity_id = canonical(&i.id);
                    let import = Import {
                        id: entity_id.clone(),
                        raw: i.raw.clone(),
                        kind: i.kind.clone(),
                        resolution: ImportResolution::Unresolved,
                        line: i.line,
                        is_type_only: i.is_type_only,
                        name_span: i.name_span,
                        embedding: EmbeddingVec::default(),
                    };
                    projection
                        .imports
                        .insert(entity_id.clone(), Arc::new(import));
                    if let Some(mod_arc) = projection.modules.get(&module_id) {
                        let mut m = (**mod_arc).clone();
                        // R2-17: imports re-insert on every update (line-stable
                        // ids must refresh bindings), so push must dedupe —
                        // otherwise the membership accumulates one entry per
                        // update and planners visit the same import N times
                        // (duplicate edits at one span corrupt the file).
                        if !m.imports.contains(&entity_id) {
                            m.imports.push(entity_id);
                        }
                        projection.modules.insert(module_id.clone(), Arc::new(m));
                    }
                    // Build import graph edges
                    let src_mod: Option<String> = match &i.kind {
                        ImportKind::FromImport { module, .. }
                        | ImportKind::ModuleImport { module, .. }
                        | ImportKind::StarImport { module, .. } => Some(module.clone()),
                        ImportKind::RelativeImport { module, .. } => module.clone(),
                        _ => None,
                    };
                    if let Some(src_mod) = src_mod {
                        if let Some(target_module_id) =
                            find_module_by_dotted_name(projection, &src_mod, &module_id)
                        {
                            if let Some(target_mod) = projection.modules.get(&target_module_id) {
                                let target_path = target_mod.path.to_string_lossy().to_string();
                                let mut ig = self.import_graph.write();
                                ig.add_file(file_path, Some(module_id.clone()), *language);
                                ig.add_file(&target_path, Some(target_module_id), *language);
                                ig.add_import_edge(file_path, &target_path);
                            }
                        }
                    }
                    if content_changed {
                        inserted += 1;
                    }
                }
                ExtractedUnit::Constant(k) => {
                    let entity_id = canonical(&k.id);
                    let constant = Constant {
                        id: entity_id.clone(),
                        name: k.name.clone(),
                        annotation: k.annotation.clone(),
                        source: k.source,
                        default_value: k.default_value.clone(),
                        span: k.span,
                        name_span: k.name_span,
                        embedding: EmbeddingVec::default(),
                    };
                    projection.constants.insert(entity_id, Arc::new(constant));
                    if content_changed {
                        inserted += 1;
                    }
                }
                ExtractedUnit::TypeAlias(ta) => {
                    let entity_id = canonical(&ta.id);
                    let alias = TypeAlias {
                        id: entity_id.clone(),
                        name: ta.name.clone(),
                        target: ta.target.clone(),
                        source: ta.source,
                        span: ta.span,
                        name_span: ta.name_span,
                        embedding: EmbeddingVec::default(),
                    };
                    projection.type_aliases.insert(entity_id, Arc::new(alias));
                    if content_changed {
                        inserted += 1;
                    }
                }
                ExtractedUnit::Module(m) => {
                    let file_stem = std::path::Path::new(file_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("unknown");
                    let module = Module {
                        id: module_id.clone(),
                        name: file_stem.to_string(),
                        path: std::path::PathBuf::from(file_path),
                        language: *language,
                        package: None,
                        exports: vec![],
                        star_exports: None,
                        uses: m.uses.clone(),
                        resolved_uses: Vec::new(),
                        attr_reads: m.attr_reads.clone(),
                        classes: member_ids.get("c").cloned().unwrap_or_default(),
                        functions: member_ids.get("f").cloned().unwrap_or_default(),
                        imports: member_ids.get("i").cloned().unwrap_or_default(),
                        constants: member_ids.get("k").cloned().unwrap_or_default(),
                        type_aliases: member_ids.get("t").cloned().unwrap_or_default(),
                        parse_quality: m.parse_quality,
                        file_version: 1,
                        content_hash: m.content_hash,
                        embedding: EmbeddingVec::default(),
                    };
                    projection
                        .modules
                        .insert(module_id.clone(), Arc::new(module));
                    // Normalized join key (see build_fragment) — closes the
                    // gap where update-added files were never mapped.
                    let key = std::path::PathBuf::from(normalize_path_str(file_path));
                    let entry = projection.file_to_modules.entry(key).or_default();
                    if !entry.contains(&module_id) {
                        entry.push(module_id.clone());
                    }
                    // Deliberately uncounted: the module row is bookkeeping
                    // for lookups, not an entity the caller changed. Counting
                    // it would report "2 added" for every 1-function edit.
                }
                _ => {}
            }
        }

        // Issue 8: prune synthetic pairs touching removed entities so the
        // tracking set cannot outlive its endpoints (deletions, respells).
        if !removed_ids.is_empty() {
            let gone: std::collections::HashSet<&EntityId> = removed_ids.iter().collect();
            projection
                .synthetic_edges
                .retain(|(s, t)| !gone.contains(s) && !gone.contains(t));
        }

        // The M6-g review: the diff's own retire stays the CALLER's choice
        // - the branch ingest collects `removed_ids` and retires them on
        // its own lineage through the branch sweep; retiring here would
        // close an inherited id's trunk row for a branch-local delete.
        let retirement_error = match retire {
            RetireScope::Skip => None,
            RetireScope::Trunk => self.try_retire_in_store_on(removed_ids.iter(), valid_from, None),
            RetireScope::Branch(lineage) => {
                self.try_retire_in_store_on(removed_ids.iter(), valid_from, Some(lineage))
            }
        };

        (inserted, removed, removed_ids.clone(), retirement_error)
    }

    /// Update a single file in-place: re-index and diff against the current graph.
    ///
    /// The report used to be fabricated at the FFI boundary — `parse_quality:
    /// "clean"`, `parse_errors: 0`, `elapsed_ms: 0.0` regardless of what
    /// happened — which made the Python and MCP failure branches keyed off
    /// `parse_quality` dead code. It is measured here now.
    /// Single-file update with no surface behind it: a bare observation
    /// write (`source: "update"`). The wrapper keeps the spelling the graph
    /// tests and pre-P5d callers use.
    pub fn update_file(
        &self,
        file_path: &str,
        content: Option<&str>,
        force: Option<bool>,
    ) -> Result<UpdateOutcome, String> {
        self.update_file_observed(
            file_path,
            content,
            force,
            &crate::storage::ObservationSource::new(crate::storage::ObservationSource::BARE),
        )
    }

    /// Update one file as an **observation write** (P5d, §3.1.3; A-7/INV-17):
    /// the caller names where the rows came from, and every row of the flush
    /// carries that source.
    ///
    /// One instant stamps the whole write on both axes — the moment the
    /// writer saw this tree. Opening an interval at `observed_at` closes the
    /// live one (P5b.1's law, now Macrame's one-write supersession) and turns
    /// the previous commit's content into history; nothing is retracted.
    ///
    /// **Which lineage** (P5d slice B): the source's explicit name, else the
    /// store's recorded checkout, else `main`. A branch observation writes
    /// the branch's belief — its own mint (W1) or an overlay row over the
    /// inherited one (W2) — and never the trunk's row.
    pub fn update_file_observed(
        &self,
        file_path: &str,
        content: Option<&str>,
        _force: Option<bool>,
        observation: &crate::storage::ObservationSource<'_>,
    ) -> Result<UpdateOutcome, String> {
        let started = std::time::Instant::now();
        // One clock read per write: two would split one observed event into
        // two generations and let the diff's close and the flush's open
        // disagree about the instant.
        let observed_at = crate::storage::now_iso8601();
        let lineage = match self.store.as_ref() {
            Some(store) => store.observation_lineage(observation.lineage),
            None => "main".to_string(),
        };
        // F14: mint the SAME form `analyze` writes (project-relative dot
        // prefix, native separators) — not `normalize_path_str`'s
        // forward-slash form, which forked every updated entity's id.
        // The canonical form is an ID spelling, not a disk path: reads go
        // through `disk_path` (indexed root first, CWD fallback) so
        // `content=None` updates resolve wherever the caller stands.
        let raw_input = file_path.to_string();
        let disk_path = {
            let p = std::path::Path::new(&raw_input);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                let root = crate::indexed_root();
                let cand = root.join(p);
                if cand.exists() {
                    cand
                } else {
                    std::env::current_dir().unwrap_or(root).join(p)
                }
            }
        };
        let canonical = super::module_resolution::canonical_file_form(file_path);
        let file_path = canonical.as_str();
        let lang = Language::from_extension(
            std::path::Path::new(file_path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("py"),
        );

        let ts_lang = Self::ts_language(&lang)
            .ok_or_else(|| format!("No tree-sitter grammar for {:?}", lang))?;
        let compiled_query = crate::extract::tagger::CompiledQuery::new(lang, &ts_lang)
            .ok_or_else(|| format!("Failed to compile query for {:?}", lang))?;

        // Read source (or use provided content)
        let source = match content {
            Some(c) => c.to_string(),
            None => std::fs::read_to_string(&disk_path)
                .map_err(|e| format!("Failed to read file: {e}"))?,
        };
        let source_hash = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(source.as_bytes()));

        // §1.9 put-then-assert: the file's bytes hit the blob store BEFORE
        // the v2 flush below asserts any digest (same ordering guarantee
        // as the analyze path; degrade-with-eprintln on put failure).
        let mut digests = crate::storage::SourceBlobDigests::new();
        // Per-file report fields (0/1 + bytes); cumulative counters update
        // inside `put_source_blob` regardless.
        let (mut blob_stored, mut blob_oversize, mut blob_excluded, mut blob_bytes) =
            (0u64, 0u64, 0u64, 0u64);
        let mut blob_error: Option<String> = None;
        if let Some(ref store) = self.store {
            match store.put_source_blob(file_path, source.as_bytes()) {
                Ok(crate::storage::BlobOutcome::Stored { digest, bytes }) => {
                    digests.insert(file_path.to_string(), digest);
                    blob_stored = 1;
                    blob_bytes = bytes;
                }
                Ok(crate::storage::BlobOutcome::SkippedOversize { .. }) => {
                    blob_oversize = 1;
                }
                Ok(crate::storage::BlobOutcome::SkippedExcluded) => {
                    blob_excluded = 1;
                }
                Ok(crate::storage::BlobOutcome::Disabled) => {}
                Err(e) => {
                    blob_error = Some(format!("source blob put failed for {file_path}: {e:?}"));
                    eprintln!(
                        "[diag] blob put failed for {file_path}: {e:?} — continuing without blob"
                    );
                }
            }
        }

        // Phase 1-2: Parse and extract
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&ts_lang)
            .map_err(|e| format!("Failed to set language: {}", e))?;
        let tree = parser
            .parse(&source, None)
            .ok_or_else(|| "Failed to parse source".to_string())?;
        let root_node = tree.root_node();

        let mut units = crate::extract::single_pass::extract_single_pass(
            &source,
            root_node,
            &compiled_query,
            file_path,
        );
        units.insert(
            0,
            Self::synthesize_module_unit(file_path, &lang, &source, root_node),
        );

        // Phase 3: Diff old vs new entities, only update what changed
        let before = self.snapshot();
        let epoch_before = self.epoch();
        let mut projection = (*before).clone();
        let (new_count, removed_count, _removed_ids, retirement_error) = self.apply_diff_update(
            &mut projection,
            &units,
            file_path,
            &lang,
            &observed_at,
            RetireScope::Branch(lineage.as_str()),
        );
        // Keep the dotted-name fast path in sync (cheap; module set is
        // unchanged today, but a stale index would silently degrade the
        // cascade below to full scans).
        super::module_resolution::rebuild_module_path_index(&mut projection);

        // Phase 4: Compute MRO for all classes, then resolve calls (scoped to this file)
        self.resolve_imports(&mut projection);
        self.populate_class_methods(&mut projection);
        self.compute_all_mro(&mut projection);
        self.resolve_class_hierarchy(&mut projection);
        self.resolve_overrides(&mut projection);
        self.resolve_decorators(&mut projection);
        self.resolve_calls_scoped(&mut projection, Some(file_path));
        // After the scoped re-resolution: resolved_calls are fresh, so
        // the instantiation index rebuilds on current data.
        self.resolve_instantiations(&mut projection);
        self.resolve_references(&mut projection);
        let mut persistence_errors: Vec<String> = Vec::new();
        if let Some(error) = retirement_error {
            persistence_errors.push(format!("retire removed entities: {error}"));
        }
        // Phase 4b (v0.8 P1): flush concept JSON v2 for this file AFTER the
        // scoped cascade and BEFORE scoped edges (FK REFERENCES order) — v2
        // concepts carry post-resolution state (e.g. `resolved_calls`) that
        // cold start parses back. Replaces the old pre-cascade v1
        // `persist_entities` flush.
        if let Some(ref store) = self.store {
            // P5d: the whole flush takes the observation's one instant —
            // the unstamped builder reads the clock again, which would open
            // the entity rows milliseconds after the spine and split one
            // observed event into two generations.
            let mut v2 = crate::storage::build_v2_concepts_for_file_at(
                &projection,
                file_path,
                &digests,
                &observed_at,
            );
            // P3 (DR-38): content-version spine for this file, appended
            // to the SAME bulk — one flush, one commit, one generation
            // (P1 `recorded_generations` counts DISTINCT `recorded_at`
            // per commit). Concepts first is FK order; a spine-compute
            // failure is loud but must not fail the entity flush.
            if let Some(digest) = digests.get(file_path) {
                match store.spine_upserts_for(
                    &[(format!("{file_path}::module"), digest.clone())],
                    &observed_at,
                ) {
                    Ok(extra) => v2.extend(extra),
                    Err(e) => persistence_errors
                        .push(format!("spine computation failed for {file_path}: {e:?}")),
                }
            }
            // P5d (INV-17): every content row of an observation write says
            // where it came from, then the store records how far ahead the
            // recorded axis now sits (H-26's seed). A branch observation
            // moves onto the branch's own row space (its mints as W1, the
            // inherited ids as overlay versions) — Macrame's route reads the
            // branch name, so the whole flush is retagged before the bulk.
            crate::storage::tag_observation_rows(&mut v2, observation);
            if lineage != "main" {
                match macrame::BranchId::new(&lineage) {
                    Ok(branch) => {
                        v2 = v2
                            .into_iter()
                            .map(|row| row.on_branch(branch.clone()))
                            .collect();
                    }
                    Err(e) => persistence_errors.push(format!(
                        "observation lineage {lineage:?} is not a branch id: {e:?}"
                    )),
                }
            }
            if let Err(e) = store.upsert_concepts_bulk(&v2) {
                persistence_errors.push(format!("concept flush failed for {file_path}: {e:?}"));
            } else if let Err(e) = store.record_observation_instant(&lineage, &observed_at) {
                persistence_errors.push(format!("observation mark failed for {file_path}: {e:?}"));
            }
        }
        // Scoped: an edit to one file must not re-assert the project's whole
        // edge set (plan §1.2). Branches persist no edges (P5a.4, the same
        // rule the commit ingest keeps): a branch-local relation is not the
        // trunk's, and the ownership question is deferred, not smuggled.
        if lineage == "main" {
            if let Err(e) = self.persist_edges_scoped(&projection, Some(file_path)) {
                persistence_errors.push(format!(
                    "scoped edge persistence failed for {file_path}: {e:?}"
                ));
            }
        }
        self.commit_projection(projection);

        // Track affected files (this file + any callers)
        let mut affected_files = vec![file_path.to_string()];
        // Find functions that call into entities defined in this file
        let snap = self.snapshot();
        for (caller_id, callees) in &snap.callees_by_caller {
            for callee_id in callees {
                if callee_id.starts_with(file_path) {
                    // This caller calls something in the changed file
                    if let Some(caller_path) = caller_id.split("::").next() {
                        if !affected_files.contains(&caller_path.to_string()) {
                            affected_files.push(caller_path.to_string());
                        }
                    }
                    break;
                }
            }
        }

        // Phase 5: (concepts already persisted in Phase 4b, before edges)

        let diff = super::update_diff::diff_file(&before, &snap, file_path);

        Ok(UpdateOutcome {
            changed_symbols: diff.symbols,
            new_unresolved: diff.new_unresolved,
            newly_resolved: diff.newly_resolved,
            source_hash,
            update_error: None,
            persistence_error: if persistence_errors.is_empty() {
                None
            } else {
                Some(persistence_errors.join("; "))
            },
            blob_error,
            epoch_before,
            epoch_after: self.epoch(),
            entities_added: new_count,
            entities_removed: removed_count,
            affected_files,
            parse_quality: crate::extract::node_quality(root_node),
            parse_errors: crate::extract::count_parse_errors(root_node),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            blobs_stored: blob_stored,
            blobs_skipped_oversize: blob_oversize,
            blobs_skipped_excluded: blob_excluded,
            blobs_bytes: blob_bytes,
            observed_at: observed_at.clone(),
            source: observation.source.to_string(),
            lineage,
        })
    }

    /// Insert ExtractedUnits into a ProjectedGraph (used by index_file and update).
    pub fn insert_extracted(
        &self,
        projection: &mut ProjectedGraph,
        units: &[ExtractedUnit],
        file_path: &str,
        language: &Language,
    ) {
        // Compute the synthetic module ID up front
        let file_stem = std::path::Path::new(file_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        let module_id = format!("{}::module", file_path);
        let mut module_classes: Vec<EntityId> = Vec::new();
        let mut module_functions: Vec<EntityId> = Vec::new();
        let mut module_imports: Vec<EntityId> = Vec::new();
        let mut module_constants: Vec<EntityId> = Vec::new();
        let mut module_type_aliases: Vec<EntityId> = Vec::new();
        // Carried onto the projected Module below. synthesize_module_unit reads
        // both off the parsed tree, so a file tree-sitter had to recover from
        // is recorded as Partial rather than reported clean.
        let mut module_quality = ParseQuality::Clean;
        let mut module_content_hash = 0u64;
        let mut module_uses: Vec<crate::types::UnresolvedRef> = Vec::new();
        let mut module_attr_reads: Vec<String> = Vec::new();

        for unit in units {
            match unit {
                ExtractedUnit::Module(m) => {
                    module_quality = m.parse_quality;
                    module_content_hash = m.content_hash;
                    module_uses = m.uses.clone();
                    module_attr_reads = m.attr_reads.clone();
                }
                ExtractedUnit::Class(c) => {
                    let class = Class::from_extracted(
                        c,
                        c.id.clone(),
                        module_id.clone(),
                        c.parent_class.clone(),
                    );
                    projection.classes.insert(class.id.clone(), Arc::new(class));
                    module_classes.push(c.id.clone());
                }
                ExtractedUnit::Function(f) => {
                    let func = Function::from_extracted(
                        f,
                        f.id.clone(),
                        module_id.clone(),
                        f.parent_class.clone(),
                    );
                    projection.functions.insert(func.id.clone(), Arc::new(func));
                    module_functions.push(f.id.clone());
                }
                ExtractedUnit::Import(i) => {
                    let import = Import {
                        id: i.id.clone(),
                        raw: i.raw.clone(),
                        kind: i.kind.clone(),
                        resolution: ImportResolution::Unresolved,
                        line: i.line,
                        is_type_only: i.is_type_only,
                        name_span: i.name_span,
                        embedding: EmbeddingVec::default(),
                    };
                    projection
                        .imports
                        .insert(import.id.clone(), Arc::new(import));
                    module_imports.push(i.id.clone());

                    // v0.5: Build import graph edges for multi-hop resolution.
                    // Resolve dotted module name → file path and add edge.
                    let src_mod: Option<String> = match &i.kind {
                        ImportKind::FromImport { module, .. }
                        | ImportKind::ModuleImport { module, .. }
                        | ImportKind::StarImport { module, .. } => Some(module.clone()),
                        ImportKind::RelativeImport { module, .. } => module.clone(),
                        _ => None,
                    };
                    if let Some(src_mod) = src_mod {
                        if let Some(target_module_id) =
                            find_module_by_dotted_name(projection, &src_mod, &module_id)
                        {
                            if let Some(target_mod) = projection.modules.get(&target_module_id) {
                                let target_path = target_mod.path.to_string_lossy().to_string();
                                let mut ig = self.import_graph.write();
                                // Ensure both files are nodes in the graph
                                ig.add_file(file_path, Some(module_id.clone()), *language);
                                ig.add_file(&target_path, Some(target_module_id), *language);
                                ig.add_import_edge(file_path, &target_path);
                            }
                        }
                    }
                }
                ExtractedUnit::Constant(k) => {
                    let constant = Constant {
                        id: k.id.clone(),
                        name: k.name.clone(),
                        annotation: k.annotation.clone(),
                        source: k.source,
                        default_value: k.default_value.clone(),
                        span: k.span,
                        name_span: k.name_span,
                        embedding: EmbeddingVec::default(),
                    };
                    projection
                        .constants
                        .insert(constant.id.clone(), Arc::new(constant));
                    module_constants.push(k.id.clone());
                }
                ExtractedUnit::TypeAlias(ta) => {
                    let alias = TypeAlias {
                        id: ta.id.clone(),
                        name: ta.name.clone(),
                        target: ta.target.clone(),
                        source: ta.source,
                        span: ta.span,
                        name_span: ta.name_span,
                        embedding: EmbeddingVec::default(),
                    };
                    projection
                        .type_aliases
                        .insert(alias.id.clone(), Arc::new(alias));
                    module_type_aliases.push(ta.id.clone());
                }
                _ => {}
            }
        }

        // Wire call edges: for each function's calls, create target IDs
        // using the same-module heuristic: target = "{file_path}::{call_name}"
        {
            for func_id in &module_functions {
                if let Some(_func) = projection.functions.get(func_id) {
                    let calls = _func.calls.clone();
                    for call in &calls {
                        // Heuristic: same-file function target
                        let target_id = if call.path.is_empty() {
                            format!("{}::{}", file_path, call.name)
                        } else {
                            format!("{}::{}.{}", file_path, call.path.join("."), call.name)
                        };
                        projection
                            .callees_by_caller
                            .entry(func_id.clone())
                            .or_default()
                            .insert(target_id.clone());
                        projection
                            .callers_by_callee
                            .entry(target_id)
                            .or_default()
                            .insert(func_id.clone());
                    }
                }
            }
        }

        // Insert the synthetic module
        let module = Module {
            id: module_id.clone(),
            name: file_stem.to_string(),
            path: PathBuf::from(file_path),
            language: *language,
            package: None,
            exports: vec![],
            star_exports: None,
            uses: module_uses,
            resolved_uses: Vec::new(),
            attr_reads: module_attr_reads,
            classes: module_classes,
            functions: module_functions,
            imports: module_imports,
            constants: module_constants,
            type_aliases: module_type_aliases,
            parse_quality: module_quality,
            file_version: 1,
            content_hash: module_content_hash,
            embedding: EmbeddingVec::default(),
        };
        projection
            .modules
            .insert(module_id.clone(), Arc::new(module));
        // F14: normalized join key (see build_fragment) — and the update
        // path previously never recorded the mapping at all, so a file
        // added via update_file could not be removed by path.
        projection
            .file_to_modules
            .entry(PathBuf::from(normalize_path_str(file_path)))
            .or_default()
            .push(module_id);
    }
}
