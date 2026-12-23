//! The MCP tool catalogue.
//!
//! One declarative table is the single source of truth for `tools/list` and
//! for dispatch defaults. The shared tools are captured from the Python
//! server (`golden/mcp_tools.json`), so `inputSchema` stays identical by
//! construction; the Rust-only tools live next to them in
//! `golden/mcp_extra_tools.json`.

use std::sync::OnceLock;

use serde_json::{json, Map, Value};

const SHARED_TOOLS: &str = include_str!("../golden/mcp_tools.json");
const EXTRA_TOOLS: &str = include_str!("../golden/mcp_extra_tools.json");

/// One advertised MCP tool.
#[derive(Debug)]
pub struct ToolSpec {
    name: String,
    description: String,
    schema: Value,
}

impl ToolSpec {
    /// The tool name a client calls.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The human-readable summary clients show in a tool picker.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The JSON Schema for the tool's `arguments` object.
    pub fn schema(&self) -> &Value {
        &self.schema
    }

    fn properties(&self) -> Option<&Map<String, Value>> {
        self.schema.get("properties")?.as_object()
    }

    /// Every declared argument name, in schema order.
    pub fn arg_names(&self) -> Vec<&str> {
        self.properties()
            .map(|map| map.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// The arguments a client must send.
    pub fn required(&self) -> Vec<&str> {
        self.schema
            .get("required")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// Whether the schema declares `key`.
    pub fn declares(&self, key: &str) -> bool {
        self.properties().is_some_and(|map| map.contains_key(key))
    }

    /// The JSON default for `key`, when the schema has one.
    pub fn default_of(&self, key: &str) -> Option<&Value> {
        self.properties()?.get(key)?.get("default")
    }

    /// The MCP `Tool` object clients receive from `tools/list`.
    pub fn to_mcp(&self) -> Value {
        let Some(annotations) = annotations_for(&self.name) else {
            return json!({
                "name": self.name,
                "description": self.description,
                "inputSchema": self.schema,
            });
        };
        let mut value = Map::new();
        value.insert("annotations".to_string(), annotations);
        value.insert(
            "description".to_string(),
            Value::String(self.description.clone()),
        );
        value.insert("inputSchema".to_string(), self.schema.clone());
        value.insert("name".to_string(), Value::String(self.name.clone()));
        value.insert(
            "outputSchema".to_string(),
            json!({
                "properties": {"result": {"title": "Result", "type": "string"}},
                "required": ["result"],
                "type": "object",
                "title": format!("{}Output", self.name),
            }),
        );
        Value::Object(value)
    }
}

fn annotations_for(name: &str) -> Option<Value> {
    let (read_only, idempotent, open_world) = match name {
        "coderadar_compute_embeddings"
        | "coderadar_replace_body"
        | "coderadar_update_signature"
        | "coderadar_rename"
        | "coderadar_create_entity"
        | "coderadar_reindex"
        | "coderadar_update_file" => (false, true, false),
        "coderadar_set_project" => (false, false, true),
        "coderadar_git_branch_create"
        | "coderadar_git_branch_rename"
        | "coderadar_git_branch_delete"
        | "coderadar_git_tag_create"
        | "coderadar_git_tag_delete"
        | "coderadar_git_mark_create"
        | "coderadar_git_mark_delete"
        | "coderadar_git_checkpoint_create"
        | "coderadar_git_checkpoint_delete"
        | "coderadar_git_checkpoint_prune"
        | "coderadar_git_commit"
        | "coderadar_git_switch"
        | "coderadar_git_merge"
        | "coderadar_git_reset_soft"
        | "coderadar_git_reset_hard"
        | "coderadar_git_clean"
        | "coderadar_git_cherry_pick"
        | "coderadar_git_revert"
        | "coderadar_git_rebase"
        | "coderadar_git_checkpoint_restore"
        | "coderadar_git_stash_push"
        | "coderadar_git_stash_apply"
        | "coderadar_git_stash_pop"
        | "coderadar_git_stash_drop"
        | "coderadar_git_init" => (false, false, false),
        // Reaches GitHub, and filing twice makes two of them.
        "coderadar_pr_create" | "coderadar_issue_create" => (false, false, true),
        "coderadar_resolve" | "coderadar_as_of" | "coderadar_changes_between" => (true, true, true),
        "coderadar_explore"
        | "coderadar_history_of"
        | "coderadar_pr_brief"
        | "coderadar_pr_check"
        | "coderadar_issue_draft"
        | "coderadar_branches"
        | "coderadar_git_head"
        | "coderadar_git_status"
        | "coderadar_git_is_clean"
        | "coderadar_git_blame"
        | "coderadar_git_diff"
        | "coderadar_git_branches"
        | "coderadar_git_tags"
        | "coderadar_git_marks"
        | "coderadar_git_mark_resolve"
        | "coderadar_git_checkpoints"
        | "coderadar_git_stashes"
        | "coderadar_node"
        | "coderadar_search"
        | "coderadar_affected"
        | "coderadar_query"
        | "coderadar_search_similar"
        | "coderadar_search_hybrid"
        | "coderadar_module_children"
        | "coderadar_callers"
        | "coderadar_callees"
        | "coderadar_diagnose"
        | "coderadar_annotations_on"
        | "coderadar_comments_on"
        | "coderadar_annotation_history"
        | "coderadar_comment_history"
        | "coderadar_open_items"
        | "coderadar_traverse"
        | "coderadar_get_smells"
        | "coderadar_dead_code"
        | "coderadar_find_clones"
        | "coderadar_find_scaffolding"
        | "coderadar_cycles"
        | "coderadar_coupling"
        | "coderadar_status" => (true, true, false),
        _ => return None,
    };
    Some(json!({
        "destructiveHint": false,
        "idempotentHint": idempotent,
        "openWorldHint": open_world,
        "readOnlyHint": read_only,
    }))
}

fn parse(raw: &str) -> Result<Vec<ToolSpec>, String> {
    let document: Value =
        serde_json::from_str(raw).map_err(|error| format!("tool catalogue: {error}"))?;
    let rows = document
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| "tool catalogue: missing `tools` array".to_string())?;
    let mut specs = Vec::with_capacity(rows.len());
    for row in rows {
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "tool catalogue: tool without a name".to_string())?;
        let description = row
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let schema = row
            .get("inputSchema")
            .cloned()
            .ok_or_else(|| format!("tool catalogue: `{name}` has no inputSchema"))?;
        if schema.get("type").and_then(Value::as_str) != Some("object") {
            return Err(format!(
                "tool catalogue: `{name}` inputSchema must be an object"
            ));
        }
        specs.push(ToolSpec {
            name: name.to_string(),
            description: description.to_string(),
            schema,
        });
    }
    Ok(specs)
}

const ARG_ORDER: &[(&str, &[&str])] = &[
    (
        "coderadar_explore",
        &["query", "symbols", "direction", "max_files", "project_path"],
    ),
    (
        "coderadar_node",
        &["entity_id", "include_neighbors", "project_path"],
    ),
    (
        "coderadar_search",
        &["query", "kind", "top_k", "project_path"],
    ),
    (
        "coderadar_affected",
        &["entity_id", "max_depth", "project_path"],
    ),
    ("coderadar_resolve", &["name", "limit", "project_path"]),
    ("coderadar_query", &["query", "project_path"]),
    (
        "coderadar_search_similar",
        &["query", "top_k", "project_path"],
    ),
    (
        "coderadar_search_hybrid",
        &["query", "top_k", "project_path"],
    ),
    (
        "coderadar_compute_embeddings",
        &["model_name", "project_path", "recompute"],
    ),
    ("coderadar_module_children", &["module_id", "project_path"]),
    ("coderadar_callers", &["entity_id", "project_path"]),
    ("coderadar_callees", &["entity_id", "project_path"]),
    (
        "coderadar_diagnose",
        &["unresolved", "low_confidence", "project_path"],
    ),
    (
        "coderadar_as_of",
        &[
            "timestamp",
            "query",
            "symbols",
            "at",
            "branch",
            "valid",
            "strict",
            "project_path",
        ],
    ),
    (
        "coderadar_changes_between",
        &["t1", "t2", "scope", "branch", "valid", "project_path"],
    ),
    ("coderadar_annotations_on", &["target", "project_path"]),
    ("coderadar_comments_on", &["target", "project_path"]),
    ("coderadar_annotation_history", &["id", "project_path"]),
    ("coderadar_comment_history", &["id", "project_path"]),
    ("coderadar_open_items", &["scope", "project_path"]),
    (
        "coderadar_traverse",
        &[
            "entity_id",
            "direction",
            "edge_kinds",
            "max_depth",
            "project_path",
        ],
    ),
    (
        "coderadar_get_smells",
        &["entity_id", "rule_id", "project_path", "strictness"],
    ),
    (
        "coderadar_dead_code",
        &[
            "project_path",
            "min_confidence",
            "include_test_reachable",
            "max_findings",
        ],
    ),
    (
        "coderadar_find_clones",
        &["project_path", "min_lines", "min_similarity", "max_groups"],
    ),
    (
        "coderadar_find_scaffolding",
        &["project_path", "include_secrets", "max_findings"],
    ),
    (
        "coderadar_replace_body",
        &[
            "entity_id",
            "new_body",
            "expected_hash",
            "dry_run",
            "project_path",
        ],
    ),
    (
        "coderadar_update_signature",
        &[
            "entity_id",
            "new_signature",
            "inject_defaults",
            "dry_run",
            "project_path",
        ],
    ),
    (
        "coderadar_rename",
        &["entity_id", "new_name", "dry_run", "project_path"],
    ),
    (
        "coderadar_create_entity",
        &[
            "file_path",
            "language",
            "kind",
            "name",
            "body",
            "decorators",
            "anchor",
            "signature",
            "dry_run",
            "project_path",
        ],
    ),
    (
        "coderadar_reindex",
        &["with_embeddings", "full", "project_path"],
    ),
    (
        "coderadar_update_file",
        &["file_path", "content", "project_path"],
    ),
    ("coderadar_set_project", &["project_path", "confirm"]),
    ("coderadar_status", &["project_path"]),
    ("coderadar_cycles", &["level", "min_size", "project_path"]),
    (
        "coderadar_coupling",
        &["min_fanout", "min_complexity", "types", "project_path"],
    ),
    (
        "coderadar_pr_brief",
        &[
            "base",
            "head",
            "worktree",
            "max_items",
            "reviewer_limit",
            "history_limit",
            "include_emails",
            "exclude_authors",
            "include_bots",
            "project_path",
        ],
    ),
    (
        "coderadar_pr_check",
        &[
            "base",
            "head",
            "worktree",
            "max_items",
            "strict",
            "project_path",
        ],
    ),
    (
        "coderadar_issue_draft",
        &[
            "symbols",
            "at",
            "paths",
            "trace",
            "depth",
            "history_limit",
            "owner_limit",
            "max_callers",
            "max_callees",
            "max_targets",
            "include_emails",
            "exclude_authors",
            "include_bots",
            "compact",
            "project_path",
        ],
    ),
    (
        "coderadar_pr_create",
        &[
            "title",
            "body",
            "labels",
            "repo",
            "draft",
            "base",
            "head",
            "max_items",
            "reviewer_limit",
            "history_limit",
            "include_emails",
            "exclude_authors",
            "include_bots",
            "dry_run",
            "project_path",
        ],
    ),
    (
        "coderadar_issue_create",
        &[
            "title",
            "body",
            "labels",
            "repo",
            "allow_duplicate",
            "symbols",
            "at",
            "paths",
            "trace",
            "depth",
            "history_limit",
            "owner_limit",
            "max_callers",
            "max_callees",
            "max_targets",
            "include_emails",
            "exclude_authors",
            "include_bots",
            "compact",
            "dry_run",
            "project_path",
        ],
    ),
];

fn arg_order_for(name: &str) -> Option<&'static [&'static str]> {
    ARG_ORDER
        .iter()
        .find_map(|entry| if entry.0 == name { Some(entry.1) } else { None })
}

fn reorder_schema(spec: &mut ToolSpec) {
    let Some(order) = arg_order_for(spec.name()) else {
        return;
    };
    let Some(schema) = spec.schema.as_object_mut() else {
        return;
    };
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        let mut ordered = Vec::with_capacity(required.len());
        for key in order {
            if let Some(index) = required
                .iter()
                .position(|value| value.as_str() == Some(*key))
            {
                ordered.push(required.remove(index));
            }
        }
        ordered.append(required);
        *required = ordered;
    }
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        let mut existing = std::mem::take(properties);
        for key in order {
            if let Some(value) = existing.remove(*key) {
                properties.insert((*key).to_string(), value);
            }
        }
        for (key, value) in existing {
            properties.insert(key, value);
        }
    }
    let mut existing_schema = std::mem::take(schema);
    let mut ordered_schema = Map::new();
    for key in ["properties", "required", "type", "title"] {
        if let Some(value) = existing_schema.remove(key) {
            ordered_schema.insert(key.to_string(), value);
        }
    }
    for (key, value) in existing_schema {
        ordered_schema.insert(key, value);
    }
    *schema = ordered_schema;
}

fn load() -> Vec<ToolSpec> {
    let mut specs = Vec::new();
    for raw in [SHARED_TOOLS, EXTRA_TOOLS] {
        match parse(raw) {
            Ok(mut batch) => specs.append(&mut batch),
            Err(error) => eprintln!("{error}"),
        }
    }
    for spec in &mut specs {
        reorder_schema(spec);
    }
    specs
}

/// Every advertised tool, shared first, then the Rust-only additions.
pub fn specs() -> &'static [ToolSpec] {
    static SPECS: OnceLock<Vec<ToolSpec>> = OnceLock::new();
    SPECS.get_or_init(load)
}

/// Find one tool by name.
pub fn find(name: &str) -> Option<&'static ToolSpec> {
    specs().iter().find(|spec| spec.name() == name)
}

/// A tool call's arguments, read through the catalogue.
///
/// Getters fall back to the JSON Schema default, so a default lives in exactly
/// one place. `new` validates required fields, literal enums and primitive
/// types like the Python server's Pydantic model; undeclared keys are
/// ignored, matching Pydantic's default extra handling.
pub struct Args<'a> {
    spec: &'static ToolSpec,
    raw: &'a Value,
}

impl<'a> Args<'a> {
    /// Validate the argument object against the tool's schema.
    ///
    /// # Errors
    /// Returns a Pydantic-shaped validation message for missing or mistyped
    /// fields.
    pub fn new(spec: &'static ToolSpec, raw: &'a Value) -> Result<Self, String> {
        if !raw.is_null() && !raw.is_object() {
            return Err("InvalidRequest: tool arguments must be a JSON object".to_string());
        }
        validate_arguments(spec, raw)?;
        Ok(Self { spec, raw })
    }

    /// The raw JSON for `key`.
    pub fn raw(&self, key: &str) -> Option<&'a Value> {
        debug_assert!(self.spec.declares(key), "undeclared argument `{key}`");
        self.raw.get(key).filter(|value| !value.is_null())
    }

    /// A string argument, or its schema default, or `""`.
    pub fn str(&self, key: &str) -> String {
        self.opt_str(key).unwrap_or_default()
    }

    /// A string argument when present or defaulted.
    pub fn opt_str(&self, key: &str) -> Option<String> {
        if let Some(value) = self.raw(key).and_then(Value::as_str) {
            return Some(value.to_string());
        }
        self.default_of(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    /// An integer argument, or its schema default, or `0`.
    pub fn i64(&self, key: &str) -> i64 {
        if let Some(value) = self.raw(key).and_then(coerce_i64) {
            return value;
        }
        self.default_of(key).and_then(coerce_i64).unwrap_or(0)
    }

    /// A number argument, or its schema default, or `0.0`.
    pub fn f64(&self, key: &str) -> f64 {
        if let Some(value) = self.raw(key).and_then(coerce_f64) {
            return value;
        }
        self.default_of(key).and_then(coerce_f64).unwrap_or(0.0)
    }

    /// A boolean argument, or its schema default, or `false`.
    pub fn bool(&self, key: &str) -> bool {
        if let Some(value) = self.raw(key).and_then(coerce_bool) {
            return value;
        }
        self.default_of(key).and_then(coerce_bool).unwrap_or(false)
    }

    /// An array-of-strings argument, or its schema default.
    pub fn strings(&self, key: &str) -> Option<Vec<String>> {
        let array = self
            .raw(key)
            .or_else(|| self.default_of(key))
            .and_then(Value::as_array)?;
        Some(
            array
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        )
    }

    fn default_of(&self, key: &str) -> Option<&'a Value> {
        debug_assert!(self.spec.declares(key), "undeclared argument `{key}`");
        self.spec.default_of(key)
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => {
            let escaped = text
                .replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('\n', "\\n")
                .replace('\r', "\\r")
                .replace('\t', "\\t");
            format!("'{escaped}'")
        }
        Value::Array(rows) => {
            let items: Vec<String> = rows.iter().map(py_repr).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(map) => {
            let items: Vec<String> = map
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}: {}",
                        py_repr(&Value::String(key.clone())),
                        py_repr(value)
                    )
                })
                .collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

fn py_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                "int"
            } else {
                "float"
            }
        }
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

fn pydantic_error(field: &str, message: &str, kind: &str, input: &Value) -> String {
    format!(
        "{field}\n  {message} [type={kind}, input_value={}, input_type={}]\n    For further information visit https://errors.pydantic.dev/2.13/v/{kind}",
        py_repr(input),
        py_type_name(input)
    )
}

fn literal_message(options: &[Value]) -> String {
    let rendered: Vec<String> = options.iter().map(py_repr).collect();
    let list = match rendered.as_slice() {
        [] => "never".to_string(),
        [one] => one.clone(),
        [one, two] => format!("{one} or {two}"),
        many => {
            let (last, head) = many.split_last().expect("non-empty");
            format!("{} or {last}", head.join(", "))
        }
    };
    format!("Input should be {list}")
}

fn schema_types(schema: &Value) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(text)) => vec![text.as_str()],
        Some(Value::Array(rows)) => rows.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn strip_int_digits(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut digits = String::new();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'_' {
            if index == 0 || index + 1 == bytes.len() {
                return None;
            }
            if !bytes[index - 1].is_ascii_digit() || !bytes[index + 1].is_ascii_digit() {
                return None;
            }
        } else if byte.is_ascii_digit() {
            digits.push(char::from(*byte));
        } else {
            return None;
        }
    }
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

fn parse_int_text(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (negative, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let whole = match body.split_once('.') {
        Some((whole, fraction)) => {
            if fraction.is_empty() || !fraction.bytes().all(|byte| byte == b'0') {
                return None;
            }
            whole
        }
        None => body,
    };
    let digits = strip_int_digits(whole)?;
    let value = digits.parse::<i64>().ok()?;
    if negative {
        value.checked_neg()
    } else {
        Some(value)
    }
}

fn parse_bool_text(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().as_str() {
        "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
        "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
        _ => None,
    }
}

fn coerce_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => {
            if let Some(number) = number.as_i64() {
                return Some(number);
            }
            if let Some(number) = number.as_u64() {
                return i64::try_from(number).ok();
            }
            let float = number.as_f64()?;
            if float.is_finite() && float.fract() == 0.0 {
                Some(float as i64)
            } else {
                None
            }
        }
        Value::String(text) => parse_int_text(text),
        _ => None,
    }
}

fn coerce_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn coerce_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                return match int {
                    0 => Some(false),
                    1 => Some(true),
                    _ => None,
                };
            }
            let float = number.as_f64()?;
            if !float.is_finite() || float.fract() != 0.0 {
                return None;
            }
            if float == 0.0 {
                Some(false)
            } else if float == 1.0 {
                Some(true)
            } else {
                None
            }
        }
        Value::String(text) => parse_bool_text(text),
        _ => None,
    }
}

fn validate_scalar(value: &Value, kind: &str) -> Option<(String, &'static str)> {
    match kind {
        "string" => {
            if value.is_string() {
                None
            } else {
                Some(("Input should be a valid string".to_string(), "string_type"))
            }
        }
        "integer" => match value {
            Value::Number(number) => {
                if number.is_i64() || number.is_u64() {
                    return None;
                }
                let float = number.as_f64()?;
                if !float.is_finite() {
                    Some((
                        "Input should be a finite number".to_string(),
                        "finite_number",
                    ))
                } else if float.fract() != 0.0 {
                    Some((
                        "Input should be a valid integer, got a number with a fractional part"
                            .to_string(),
                        "int_from_float",
                    ))
                } else {
                    None
                }
            }
            Value::Bool(_) => None,
            Value::String(text) => {
                if parse_int_text(text).is_some() {
                    None
                } else {
                    Some((
                        "Input should be a valid integer, unable to parse string as an integer"
                            .to_string(),
                        "int_parsing",
                    ))
                }
            }
            _ => Some(("Input should be a valid integer".to_string(), "int_type")),
        },
        "number" => match value {
            Value::Number(_) | Value::Bool(_) => None,
            Value::String(text) => {
                if text.trim().parse::<f64>().is_ok() {
                    None
                } else {
                    Some((
                        "Input should be a valid number, unable to parse string as a number"
                            .to_string(),
                        "float_parsing",
                    ))
                }
            }
            _ => Some(("Input should be a valid number".to_string(), "float_type")),
        },
        "boolean" => match value {
            Value::Bool(_) => None,
            Value::Number(number) => {
                if let Some(int) = number.as_i64() {
                    return if int == 0 || int == 1 {
                        None
                    } else {
                        Some((
                            "Input should be a valid boolean, unable to interpret input"
                                .to_string(),
                            "bool_parsing",
                        ))
                    };
                }
                let float = number.as_f64()?;
                if !float.is_finite() || float.fract() != 0.0 {
                    Some(("Input should be a valid boolean".to_string(), "bool_type"))
                } else if float == 0.0 || float == 1.0 {
                    None
                } else {
                    Some((
                        "Input should be a valid boolean, unable to interpret input".to_string(),
                        "bool_parsing",
                    ))
                }
            }
            Value::String(text) => {
                if parse_bool_text(text).is_some() {
                    None
                } else {
                    Some((
                        "Input should be a valid boolean, unable to interpret input".to_string(),
                        "bool_parsing",
                    ))
                }
            }
            _ => Some(("Input should be a valid boolean".to_string(), "bool_type")),
        },
        "array" => {
            if value.is_array() {
                None
            } else {
                Some(("Input should be a valid list".to_string(), "list_type"))
            }
        }
        "object" => {
            if value.is_object() {
                None
            } else {
                Some((
                    "Input should be a valid dictionary".to_string(),
                    "dict_type",
                ))
            }
        }
        "null" => {
            if value.is_null() {
                None
            } else {
                Some(("Input should be None".to_string(), "none_required"))
            }
        }
        _ => None,
    }
}

fn validate_value_at(field: &str, value: &Value, schema: &Value, errors: &mut Vec<String>) {
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if !options.iter().any(|option| option == value) {
            errors.push(pydantic_error(
                field,
                &literal_message(options),
                "literal_error",
                value,
            ));
        }
        return;
    }
    if let Some(branches) = schema.get("anyOf").and_then(Value::as_array) {
        if value.is_null()
            && branches
                .iter()
                .any(|branch| schema_types(branch).contains(&"null"))
        {
            return;
        }
        let mut first: Option<Vec<String>> = None;
        for branch in branches {
            let types = schema_types(branch);
            if types.len() == 1 && types[0] == "null" {
                continue;
            }
            let mut trial = Vec::new();
            validate_value_at(field, value, branch, &mut trial);
            if trial.is_empty() {
                return;
            }
            if first.is_none() {
                first = Some(trial);
            }
        }
        if let Some(trial) = first {
            errors.extend(trial);
        } else if let Some(branch) = branches.first() {
            validate_value_at(field, value, branch, errors);
        }
        return;
    }
    let types = schema_types(schema);
    if types.is_empty() {
        return;
    }
    if value.is_null() && types.contains(&"null") {
        return;
    }
    let kind = types
        .iter()
        .copied()
        .find(|kind| *kind != "null")
        .unwrap_or("null");
    if kind == "array" && value.is_array() {
        if let Some(items) = schema.get("items") {
            if let Some(rows) = value.as_array() {
                for (index, row) in rows.iter().enumerate() {
                    let nested = format!("{field}.{index}");
                    validate_value_at(&nested, row, items, errors);
                }
            }
        }
        return;
    }
    if let Some((message, error_kind)) = validate_scalar(value, kind) {
        errors.push(pydantic_error(field, &message, error_kind, value));
    }
}

fn validate_arguments(spec: &ToolSpec, raw: &Value) -> Result<(), String> {
    let map = raw.as_object();
    let mut errors: Vec<String> = Vec::new();
    let missing_input = if raw.is_null() {
        Value::Object(Map::new())
    } else {
        raw.clone()
    };
    for required in spec.required() {
        if !map.is_some_and(|fields| fields.contains_key(required)) {
            errors.push(pydantic_error(
                required,
                "Field required",
                "missing",
                &missing_input,
            ));
        }
    }
    if let Some(fields) = map {
        let properties = spec.properties();
        if let Some(order) = arg_order_for(spec.name()) {
            for raw_key in order {
                let key = *raw_key;
                let Some(value) = fields.get(key) else {
                    continue;
                };
                let Some(property) = properties.and_then(|map| map.get(key)) else {
                    continue;
                };
                validate_value_at(key, value, property, &mut errors);
            }
            for key in spec.arg_names() {
                if order.contains(&key) {
                    continue;
                }
                let Some(value) = fields.get(key) else {
                    continue;
                };
                let Some(property) = properties.and_then(|map| map.get(key)) else {
                    continue;
                };
                validate_value_at(key, value, property, &mut errors);
            }
        } else {
            for key in spec.arg_names() {
                let Some(value) = fields.get(key) else {
                    continue;
                };
                let Some(property) = properties.and_then(|map| map.get(key)) else {
                    continue;
                };
                validate_value_at(key, value, property, &mut errors);
            }
        }
    }
    if errors.is_empty() {
        return Ok(());
    }
    let count = if errors.len() == 1 {
        "1 validation error".to_string()
    } else {
        format!("{} validation errors", errors.len())
    };
    Err(format!(
        "{count} for {}Arguments\n{}",
        spec.name(),
        errors.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_parses_and_has_no_duplicates() {
        let specs = specs();
        assert_eq!(specs.len(), 85);
        let mut names: Vec<&str> = specs.iter().map(ToolSpec::name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 85);
    }

    #[test]
    fn shared_tools_keep_their_python_schema() {
        let explore = find("coderadar_explore").expect("explore");
        assert!(explore.description().starts_with("Explore the code graph"));
        let mut names = explore.arg_names();
        names.sort_unstable();
        assert_eq!(
            names,
            ["direction", "max_files", "project_path", "query", "symbols"]
        );
    }

    #[test]
    fn args_fall_back_to_schema_defaults() {
        let spec = find("coderadar_traverse").expect("traverse");
        let input = json!({"entity_id": "a.py::f"});
        let args = Args::new(spec, &input).expect("valid args");
        assert_eq!(args.str("direction"), "both");
        assert_eq!(args.i64("max_depth"), 3);
    }

    #[test]
    fn undeclared_arguments_are_ignored() {
        let spec = find("coderadar_node").expect("node");
        let input = json!({"entity_id": "a.py::f", "nope": 1});
        assert!(Args::new(spec, &input).is_ok());
        let meta = json!({"entity_id": "a.py::f", "_meta": {}});
        assert!(Args::new(spec, &meta).is_ok());
    }

    #[test]
    fn missing_required_fields_are_pydantic_errors() {
        let spec = find("coderadar_traverse").expect("traverse");
        let error = Args::new(spec, &json!({})).err().expect("missing");
        assert!(error.contains("1 validation error for coderadar_traverseArguments"));
        assert!(error.contains("Field required [type=missing"));
    }

    #[test]
    fn pydantic_lax_coercions_parse_like_python() {
        let search = find("coderadar_search").expect("search");
        let input = json!({"query": "Stock", "top_k": "2.0"});
        let args = Args::new(search, &input).expect("coerced int");
        assert_eq!(args.i64("top_k"), 2);

        let node = find("coderadar_node").expect("node");
        let input = json!({"entity_id": "a.py::f", "include_neighbors": "yes"});
        let args = Args::new(node, &input).expect("coerced bool");
        assert!(args.bool("include_neighbors"));

        let dead = find("coderadar_dead_code").expect("dead-code");
        let input = json!({"min_confidence": "0.9"});
        let args = Args::new(dead, &input).expect("coerced float");
        assert!((args.f64("min_confidence") - 0.9).abs() < 1e-9);
    }

    #[test]
    fn list_items_and_field_order_match_pydantic() {
        let spec = find("coderadar_traverse").expect("traverse");
        let input = json!({"entity_id": "a.py::f", "edge_kinds": ["calls", 1]});
        let error = Args::new(spec, &input).err().expect("item error");
        assert!(error.contains("edge_kinds.1\n  Input should be a valid string [type=string_type"));

        let input = json!({"max_depth": "bad", "direction": "sideways"});
        let error = Args::new(spec, &input).err().expect("ordered errors");
        let entity_pos = error.find("\nentity_id\n").expect("entity_id");
        let direction_pos = error.find("\ndirection\n").expect("direction");
        let max_depth_pos = error.find("\nmax_depth\n").expect("max_depth");
        assert!(entity_pos < direction_pos && direction_pos < max_depth_pos);
    }
}
