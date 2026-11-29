//! One dispatcher behind the public `coderadar.render` surface.
//!
//! `render.py` has 42 pure functions (data in, text out). Rather than export
//! 42 pyfunctions, the facade exports `render_named(name, args_json)` and the
//! Python wrappers only marshal their arguments into the JSON object the
//! matching arm below expects. Names that had no exact renderer yet
//! (`module_children`, `resolve`, `dead_code`, ...) live in
//! [`crate::render_data`]; the rest are the recorded ports in
//! [`crate::render_remaining`].

use serde_json::Value;

use crate::render_remaining::{py_str, truthy};

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a Value, String> {
    args.get(key).ok_or_else(|| format!("KeyError: '{key}'"))
}

fn required(args: &Value, key: &str) -> Result<String, String> {
    arg(args, key).map(py_str)
}

fn optional(args: &Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => Ok(Some(py_str(value))),
    }
}

fn with_default(args: &Value, key: &str, default: &str) -> Result<String, String> {
    Ok(optional(args, key)?.unwrap_or_else(|| default.to_string()))
}

fn rows(args: &Value, key: &str) -> Result<Vec<Value>, String> {
    match args.get(key) {
        Some(Value::Array(items)) => Ok(items.clone()),
        None => Err(format!("KeyError: '{key}'")),
        Some(_) => Err(format!("TypeError: argument '{key}' is not a list")),
    }
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).map(truthy).unwrap_or(false)
}

fn number(args: &Value, key: &str, default: Option<f64>) -> Result<f64, String> {
    match args.get(key) {
        Some(Value::Number(value)) => Ok(value.as_f64().unwrap_or(0.0)),
        Some(Value::Null) | None => default.ok_or_else(|| format!("KeyError: '{key}'")),
        Some(other) => Err(format!(
            "TypeError: argument '{key}' is not a number: {other}"
        )),
    }
}

fn integer(args: &Value, key: &str, default: Option<i64>) -> Result<i64, String> {
    Ok(number(args, key, default.map(|value| value as f64))? as i64)
}

/// Dispatch one renderer call. `args` is the reference call's arguments by
/// name; every wrapper sends all of them, so a missing key means the caller
/// bypassed the surface.
///
/// # Errors
/// `KeyError` for a missing argument, `TypeError` for a wrongly typed one,
/// and whatever the renderer itself returns.
pub fn dispatch(name: &str, args: &Value) -> Result<String, String> {
    match name {
        "affected" => {
            crate::render_data::affected(&required(args, "entity_id")?, arg(args, "result")?)
        }
        "annotation_stored" => {
            crate::render_remaining::annotation_stored(arg(args, "result")?.clone())
        }
        "annotation_versions" => {
            crate::render_remaining::annotation_versions(arg(args, "result")?.clone())
        }
        "as_of" => crate::render_data::as_of(
            arg(args, "result")?,
            optional(args, "example")?.as_deref(),
            &with_default(args, "query", "`coderadar_query`")?,
            &with_default(args, "search", "`coderadar_search`")?,
        ),
        "callees" => Ok(crate::render_data::callees(
            &required(args, "entity_id")?,
            &rows(args, "results")?,
        )),
        "callers" => Ok(crate::render_data::callers(
            &required(args, "entity_id")?,
            &rows(args, "results")?,
        )),
        "changes_between" => crate::render_remaining::changes_between(
            arg(args, "result")?.clone(),
            integer(args, "per_class", None)?,
        ),
        "compute_embeddings" => crate::render_remaining::compute_embeddings(
            arg(args, "metrics")?.clone(),
            required(args, "search_similar")?,
        ),
        "dead_code" => crate::render_data::dead_code(
            &rows(args, "findings")?,
            number(args, "min_confidence", None)?,
        ),
        "diagnose" => crate::render_remaining::diagnose(arg(args, "result")?.clone()),
        "edit" => crate::render_remaining::edit(
            arg(args, "outcome")?.clone(),
            required(args, "apply_hint")?,
        ),
        "explore" => crate::render_data::explore(arg(args, "result")?),
        "explore_miss" => crate::render_remaining::explore_miss(
            rows(args, "names")?
                .iter()
                .map(py_str)
                .collect::<Vec<String>>(),
            required(args, "search")?,
            required(args, "search_similar")?,
        ),
        "explore_usage" => crate::render_remaining::explore_usage(optional(args, "example")?),
        "export_annotations" => {
            crate::render_remaining::export_annotations(arg(args, "result")?.clone())
        }
        "fastembed_missing" => {
            crate::render_remaining::fastembed_missing(required(args, "compute")?)
        }
        "find_clones" => crate::render_data::find_clones(
            &rows(args, "groups")?,
            integer(args, "min_lines", None)?,
            number(args, "min_similarity", None)?,
        ),
        "find_scaffolding" => crate::render_data::find_scaffolding(
            &rows(args, "findings")?,
            flag(args, "include_secrets"),
        ),
        "get_smells" => crate::render_data::get_smells(
            &rows(args, "findings")?,
            optional(args, "entity_id")?.as_deref(),
            optional(args, "rule_id")?.as_deref(),
        ),
        "history_of" => crate::render_data::history_of(arg(args, "result")?),
        "import_annotations" => {
            crate::render_remaining::import_annotations(arg(args, "result")?.clone())
        }
        "ingest_history" => crate::render_remaining::ingest_history(arg(args, "result")?.clone()),
        "ingest_status" => crate::render_remaining::ingest_status(arg(args, "result")?.clone()),
        "migrate_to_commit_time" => {
            crate::render_remaining::migrate_to_commit_time(arg(args, "result")?.clone())
        }
        "module_children" => crate::render_data::module_children(arg(args, "result")?),
        "no_embeddings" => crate::render_remaining::no_embeddings(
            required(args, "compute")?,
            required(args, "reindex")?,
        ),
        "node" => crate::render_data::node(arg(args, "entity")?),
        "not_found" => crate::render_remaining::not_found(
            required(args, "entity_id")?,
            rows(args, "candidates")?,
            with_default(args, "hint", "coderadar_search")?,
        ),
        "open_items" => crate::render_remaining::open_items(arg(args, "result")?.clone()),
        "query" => crate::render_data::query(
            &required(args, "query")?,
            &rows(args, "rows")?,
            match args.get("limit") {
                None => Some(30),
                Some(Value::Null) => None,
                Some(_) => Some(integer(args, "limit", None)?),
            },
        ),
        "rebuild" => crate::render_remaining::rebuild(arg(args, "result")?.clone()),
        "reindex" => crate::render_remaining::reindex(arg(args, "result")?.clone()),
        "resolve" => crate::render_data::resolve(
            arg(args, "result")?,
            &with_default(args, "search", "`coderadar_search`")?,
        ),
        "search" => crate::render_data::search(
            &required(args, "query")?,
            optional(args, "kind")?.as_deref(),
            &rows(args, "results")?,
            &with_default(args, "search_similar", "`coderadar_search_similar`")?,
            &with_default(args, "explore", "`coderadar_explore`")?,
        ),
        "search_hybrid" => crate::render_remaining::search_hybrid(
            required(args, "query")?,
            arg(args, "results")?.clone(),
        ),
        "search_miss" => crate::render_remaining::search_miss(
            required(args, "query")?,
            optional(args, "kind")?,
            with_default(args, "search_similar", "`coderadar_search_similar`")?,
            with_default(args, "explore", "`coderadar_explore`")?,
        ),
        "search_similar" => crate::render_remaining::search_similar(
            required(args, "query")?,
            rows(args, "results")?,
        ),
        "status" => crate::render_remaining::status(arg(args, "result")?.clone()),
        "store_repair" => crate::render_remaining::store_repair(
            required(args, "db_path")?,
            arg(args, "result")?.clone(),
        ),
        "traverse" => crate::render_data::traverse(arg(args, "result")?),
        "update_file" => crate::render_data::update_file(
            &required(args, "file_path")?,
            arg(args, "report")?,
            flag(args, "from_content"),
        ),
        "verify_history" => crate::render_data::verify_history(
            arg(args, "result")?,
            integer(args, "offenders", Some(10))?,
        ),
        other => Err(format!("InvalidRequest: unknown renderer `{other}`")),
    }
}
