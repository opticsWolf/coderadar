// CodeRadar — Extraction: node-level helpers.
//
// This was "Hierarchy Walker Pass 2": `walk_and_extract` plus the private
// walk tree it drove. single_pass.rs superseded that in v0.5.3 and imports
// only the leaf helpers, so the entry point and everything reachable only
// from it are gone. What remains parses one node at a time — import
// statements, class and function names, base classes, parameters — and has
// no traversal of its own.

use tree_sitter::Node;

use crate::types::*;

/// For grammars that use a single node kind for multiple class-like
/// For grammars that use a single node kind for multiple class-like
/// declarations (Swift), scan keyword children to classify.
///
/// Based on CodeGraph's classifyClassNode pattern (swift.rs, kotlin.rs)
/// Copyright (c) 2024 Colby McHenry — MIT License
/// <https://github.com/colbymchenry/codegraph>
pub fn classify_class_like(node: Node) -> &'static str {
    for i in 0..node.child_count() {
        if let Some(child) = node.child(i as u32) {
            match child.kind() {
                "struct" => return "struct",
                "enum" => return "enum",
                "protocol" => return "interface",
                "actor" => return "class",
                _ => {}
            }
        }
    }
    "class"
}

/// Interface test at extraction: true when `node` (a class-like the
/// tagger captured as `@class.def`) declares an interface rather than a
/// class. Covers what `Class::is_interface` cannot see from the raw
/// `interface_declaration` kind alone (§2.6 detection gaps):
///   Go `type I interface { ... }` — a `type_spec` whose type is
///     `interface_type` (struct types and aliases return false);
///   Kotlin `interface Foo` — a `class_declaration` with the `interface`
///     keyword child (`class`/`object` return false);
///   Python `class P(Protocol)` / `class P(typing.Protocol)` — the
///     `Protocol` base (a local non-typing namesake would also match;
///     same-name shadowing is accepted, as with stdlib base skipping).
/// `emit_class` records a hit as a `/interface`-suffixed `grammar_kind`,
/// which round-trips through concept JSON, so cold-start re-partitioning
/// sees it. Go struct embedding (`struct { I }`) is deliberately out:
/// anonymous fields are promotion, not inheritance.
pub fn class_declares_interface(node: Node, bases: &[crate::types::UnresolvedRef]) -> bool {
    let mut cursor = node.walk();
    let kids: Vec<Node> = node.children(&mut cursor).collect();
    match node.kind() {
        // Go: `type I interface { ... }` — a `type_spec` whose type is
        // `interface_type` (struct types and aliases return false).
        "type_declaration" => kids.iter().any(|c| {
            if c.kind() != "type_spec" {
                return false;
            }
            let mut inner = c.walk();
            let grand: Vec<Node> = c.children(&mut inner).collect();
            grand.iter().any(|t| t.kind() == "interface_type")
        }),
        // Kotlin: `interface Foo` — the `interface` keyword child
        // (`class` / `object` return false).
        "class_declaration" => kids.iter().any(|c| c.kind() == "interface"),
        // Python: `class P(Protocol)` / `class P(typing.Protocol)`.
        "class_definition" => bases
            .iter()
            .any(|b| b.name == "Protocol" || b.name.ends_with(".Protocol")),
        _ => false,
    }
}

/// Parse an `import_statement` node: `import os`, `import os.path as p`
/// Parse an `import_statement` node. Handles bare `import foo` /
/// `import foo as bar` plus the TS/JS forms `import { ... } from '...'`,
/// `import Foo from '...'`, and `import '...'`.
pub fn parse_import_statement(node: Node, source: &str) -> ImportKind {
    // TS/JS from-import: the module source is a `string` child.
    let mut find_cur = node.walk();
    if let Some(string_node) = node.children(&mut find_cur).find(|c| c.kind() == "string") {
        let module =
            strip_import_quotes(string_node.utf8_text(source.as_bytes()).unwrap_or("")).to_string();
        let names = collect_ts_import_names(node, source);
        let level = count_leading_dots(&module);
        if level > 0 {
            let module_after = if level < module.len() {
                module[level..].trim_start_matches('/').to_string()
            } else {
                String::new()
            };
            return ImportKind::RelativeImport {
                level,
                module: Some(module_after),
                names,
            };
        }
        if names.is_empty() {
            // `import 'x'` — side-effect import, no symbols.
            return ImportKind::Side { module };
        }
        return ImportKind::FromImport { module, names };
    }

    // Bare `import foo` / `import foo as bar`.
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "dotted_name" | "identifier" => {
                let module = child.utf8_text(source.as_bytes()).unwrap_or("").to_string();
                return ImportKind::ModuleImport {
                    module,
                    alias: None,
                };
            }
            "aliased_import" => {
                let name = child
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                    .unwrap_or("")
                    .to_string();
                let alias = child
                    .child_by_field_name("alias")
                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                    .map(|s| s.to_string());
                return ImportKind::ModuleImport {
                    module: name,
                    alias,
                };
            }
            _ => {}
        }
    }
    ImportKind::ModuleImport {
        module: String::new(),
        alias: None,
    }
}

/// Flatten a Rust use-tree path (`scoped_identifier`, possibly nested over
/// `super`/`crate`/`self` leaves) into its segments. `a::b::{c}` shapes are
/// handled by the caller; this only reads plain `::` chains.
pub(crate) fn rust_path_segments(node: Node, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    fn rec(n: Node, src: &str, acc: &mut Vec<String>) {
        match n.kind() {
            // shape: path `::` name, path nested left for a::b::c
            "scoped_identifier" => {
                let mut cur = n.walk();
                for k in n.children(&mut cur) {
                    if k.kind() == "::" {
                        continue;
                    }
                    rec(k, src, acc);
                }
            }
            "identifier" | "self" | "super" | "crate" => {
                if let Ok(t) = n.utf8_text(src.as_bytes()) {
                    acc.push(t.to_string());
                }
            }
            _ => {}
        }
    }
    rec(node, source, &mut out);
    out
}

/// Parse a Rust `use_declaration` into one or two `ImportKind`s.
///
/// `use a::b::c;` is ambiguous (c = item or submodule), so it emits BOTH
/// readings: `FromImport(a::b <- c)` for `c()` item calls and
/// `ModuleImport(a::b::c)` for `c::f()` module calls. Whichever matches
/// the store wins; the other resolves to nothing, harmlessly. Groups
/// (`use a::{b, c as d}`) fold into one `FromImport` with a name list;
/// globs (`use a::*`) become `StarImport`; a lone `use a;` is a module
/// binding (`ModuleImport`). `::` separators are normalized to `.` — the
/// resolver interprets leading `super`/`self`/`crate` against the
/// importer's file, everything else suffix-matches like any dotted name.
pub fn parse_rust_use(node: Node, source: &str) -> Vec<ImportKind> {
    let mut cur = node.walk();
    let arg = node
        .children(&mut cur)
        .find(|c| c.kind() != "use" && c.kind() != ";");
    let arg = match arg {
        Some(a) => a,
        None => return vec![],
    };
    // (module segments, [(name, alias)]) + whether the module itself binds.
    let mut out = Vec::new();
    let mut handle = |mod_segs: Vec<String>, names: Vec<(String, Option<String>)>| {
        let module = mod_segs.join(".");
        if !module.is_empty() {
            out.push(ImportKind::FromImport { module, names });
        }
    };
    match arg.kind() {
        // `use a;` — a lone module binding.
        "identifier" => {
            if let Ok(t) = arg.utf8_text(source.as_bytes()) {
                out.push(ImportKind::ModuleImport {
                    module: t.to_string(),
                    alias: None,
                });
            }
        }
        "scoped_identifier" => {
            let segs = rust_path_segments(arg, source);
            if segs.len() == 1 {
                out.push(ImportKind::ModuleImport {
                    module: segs[0].clone(),
                    alias: None,
                });
            } else if let Some((name, head)) = segs.split_last() {
                handle(head.to_vec(), vec![(name.clone(), None)]);
                // Ambiguous tail: c may itself be a module (`c::f()`).
                out.push(ImportKind::ModuleImport {
                    module: segs.join("."),
                    alias: None,
                });
            }
        }
        "use_as_clause" => {
            let mut c = arg.walk();
            let kids: Vec<Node> = arg.children(&mut c).collect();
            let path_node = kids
                .iter()
                .find(|k| k.kind() == "scoped_identifier" || k.kind() == "identifier");
            let alias = kids
                .iter()
                .rev()
                .find(|k| k.kind() == "identifier")
                .and_then(|k| k.utf8_text(source.as_bytes()).ok())
                .map(|s| s.to_string());
            if let Some(p) = path_node {
                // The alias is a separate child, never part of the path.
                let segs = if p.kind() == "scoped_identifier" {
                    rust_path_segments(*p, source)
                } else {
                    vec![p.utf8_text(source.as_bytes()).unwrap_or("").to_string()]
                };
                if segs.len() == 1 && alias.is_some() {
                    // `use foo as f`: module binding with an alias.
                    out.push(ImportKind::ModuleImport {
                        module: segs[0].clone(),
                        alias,
                    });
                } else if let Some((name, head)) = segs.split_last() {
                    handle(head.to_vec(), vec![(name.clone(), alias)]);
                }
            }
        }
        "scoped_use_list" => {
            let mut c = arg.walk();
            let kids: Vec<Node> = arg.children(&mut c).collect();
            let mut head: Vec<String> = Vec::new();
            let mut names: Vec<(String, Option<String>)> = Vec::new();
            for k in &kids {
                match k.kind() {
                    "identifier" | "self" | "super" | "crate" => {
                        if let Ok(t) = k.utf8_text(source.as_bytes()) {
                            head.push(t.to_string());
                        }
                    }
                    "scoped_identifier" => {
                        head = rust_path_segments(*k, source);
                    }
                    "use_list" => {
                        let mut lc = k.walk();
                        for item in k.children(&mut lc) {
                            match item.kind() {
                                "identifier" => {
                                    if let Ok(t) = item.utf8_text(source.as_bytes()) {
                                        names.push((t.to_string(), None));
                                    }
                                }
                                // `c as d`: first identifier is the name,
                                // trailing one the alias.
                                "use_as_clause" => {
                                    let mut ic = item.walk();
                                    let ids: Vec<String> = item
                                        .children(&mut ic)
                                        .filter(|x| x.kind() == "identifier")
                                        .filter_map(|x| {
                                            x.utf8_text(source.as_bytes())
                                                .ok()
                                                .map(|s| s.to_string())
                                        })
                                        .collect();
                                    if let Some(nm) = ids.first() {
                                        let al = ids
                                            .last()
                                            .cloned()
                                            .filter(|a| ids.len() > 1 && a.as_str() != nm.as_str());
                                        names.push((nm.clone(), al));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            handle(head, names);
        }
        "use_wildcard" => {
            let mut c = arg.walk();
            let mut segs: Vec<String> = Vec::new();
            for k in arg.children(&mut c) {
                match k.kind() {
                    "identifier" | "self" | "super" | "crate" => {
                        if let Ok(t) = k.utf8_text(source.as_bytes()) {
                            segs.push(t.to_string());
                        }
                    }
                    "scoped_identifier" => {
                        segs = rust_path_segments(k, source);
                        segs.pop(); // trailing `*` is separate; scoped part is the module
                    }
                    _ => {}
                }
            }
            if !segs.is_empty() {
                out.push(ImportKind::StarImport {
                    module: segs.join("."),
                });
            }
        }
        _ => {}
    }
    out
}

/// Strip surrounding quotes from a `string` node's text (`'x'` → `x`).
fn strip_import_quotes(s: &str) -> &str {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() >= 2 {
        let (first, last) = (b[0] as char, b[b.len() - 1] as char);
        if (first == '\'' && last == '\'') || (first == '"' && last == '"') {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// Collect `import { A, B as C, type D } from '...'` names (TS/JS).
fn collect_ts_import_names(node: Node, source: &str) -> Vec<(String, Option<String>)> {
    let mut names = Vec::new();
    collect_ts_import_names_rec(node, source, &mut names);
    names
}

fn collect_ts_import_names_rec(node: Node, source: &str, out: &mut Vec<(String, Option<String>)>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "import_specifier" => {
                let (name, alias) = import_specifier_name_alias(child, source);
                if !name.is_empty() {
                    out.push((name, alias));
                }
            }
            "named_imports" | "import_clause" => {
                collect_ts_import_names_rec(child, source, out);
            }
            "identifier" => {
                // Default import: `import Foo from 'x'`.
                let text = child.utf8_text(source.as_bytes()).unwrap_or("").to_string();
                if !text.is_empty() {
                    out.push((text, None));
                }
            }
            _ => {}
        }
    }
}

/// Check if a node kind is an identifier-like node (not a keyword).
fn is_identifier_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "IDENTIFIER"
            | "simple_identifier"
            | "type_identifier"
            | "property_identifier"
            | "field_identifier"
            | "shorthand_property_identifier"
    )
}

/// Extract `name` + optional `alias` from an `import_specifier` node
/// (`Foo`, `Foo as Bar`, `type Foo`).
fn import_specifier_name_alias(node: Node, source: &str) -> (String, Option<String>) {
    let mut name = String::new();
    let mut alias = None;
    let mut seen_as = false;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "as" => seen_as = true,
            "type" => {} // type-only import keyword — ignore
            k if is_identifier_kind(k) => {
                let text = child.utf8_text(source.as_bytes()).unwrap_or("").to_string();
                if seen_as {
                    alias = Some(text);
                } else if name.is_empty() {
                    name = text;
                }
            }
            _ => {}
        }
    }
    (name, alias)
}

/// Parse an `import_from_statement` node: `from foo import bar`, `from . import x`
pub fn parse_import_from_statement(node: Node, source: &str) -> ImportKind {
    // Extract the module_name (dotted_name or relative_import)
    let module_name = node.child_by_field_name("module_name").map(|mn| {
        let text = mn.utf8_text(source.as_bytes()).unwrap_or("");
        (mn.kind().to_string(), text.to_string())
    });

    // Check for wildcard import
    let has_star = node
        .children(&mut node.walk())
        .any(|c| c.kind() == "wildcard_import");

    if has_star {
        if let Some((kind, text)) = module_name {
            if kind == "relative_import" {
                let level = count_leading_dots(&text);
                return ImportKind::StarImport {
                    module: if level > text.len() {
                        String::new()
                    } else {
                        text[level..].to_string()
                    },
                };
            }
            return ImportKind::StarImport { module: text };
        }
        return ImportKind::StarImport {
            module: String::new(),
        };
    }

    // Collect imported names (skip the module_name child)
    let mut names: Vec<(String, Option<String>)> = Vec::new();
    let mut child_cursor = node.walk();
    for child in node.children(&mut child_cursor) {
        // Skip the module_name and wildcard_import children
        if child.kind() == "wildcard_import" {
            continue;
        }
        // Check if this child is the module_name field
        if node.child_by_field_name("module_name").map(|mn| mn.id()) == Some(child.id()) {
            continue;
        }
        match child.kind() {
            "dotted_name" => {
                let name = child.utf8_text(source.as_bytes()).unwrap_or("").to_string();
                names.push((name, None));
            }
            "aliased_import" => {
                let name = child
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                    .unwrap_or("")
                    .to_string();
                let alias = child
                    .child_by_field_name("alias")
                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                    .map(|s| s.to_string());
                names.push((name, alias));
            }
            _ => {}
        }
    }

    if let Some((kind, text)) = module_name {
        if kind == "relative_import" {
            let level = count_leading_dots(&text);
            let module = if level < text.len() {
                Some(text[level..].to_string())
            } else {
                None
            };
            return ImportKind::RelativeImport {
                level,
                module,
                names,
            };
        }
        return ImportKind::FromImport {
            module: text,
            names,
        };
    }

    ImportKind::FromImport {
        module: String::new(),
        names,
    }
}

/// Count leading dots in a relative import string like "..." or "...utils"
fn count_leading_dots(s: &str) -> usize {
    s.chars().take_while(|&c| c == '.').count()
}

// ── Step 1: Extracted emit_* functions for single-pass migration ──────────

/// Extract the name from a class-like AST node.
/// Handles: Python class, Go type_declaration, Rust struct/enum/trait,
/// Swift/Kotlin class_declaration, Zig VarDecl, Elixir defmodule, Lua table_constructor,
/// R setClass_expression, PHP class_definition, etc.
pub fn extract_class_name(node: Node, source: &str) -> String {
    let name_node = node.child_by_field_name("name");
    if name_node.is_some() && name_node.unwrap().kind() != "" {
        return name_node
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
    }
    if node.kind() == "type_declaration" {
        return node
            .child_by_field_name("type")
            .and_then(|ts| ts.child_by_field_name("name"))
            .or_else(|| {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "type_spec" {
                        return child.child_by_field_name("name");
                    }
                }
                None
            })
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
    }
    // Elixir defmodule
    if node.kind() == "call"
        && node
            .child_by_field_name("target")
            .and_then(|t| t.utf8_text(source.as_bytes()).ok())
            .map(|s| s == "defmodule")
            .unwrap_or(false)
    {
        return node
            .children(&mut node.walk())
            .find(|c| c.kind() == "arguments")
            .and_then(|args| {
                args.children(&mut args.walk())
                    .find(|c| c.kind() == "alias")
                    .and_then(|a| a.utf8_text(source.as_bytes()).ok())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default();
    }
    if node.kind() == "VarDecl" {
        if let Some(name) = node
            .child_by_field_name("variable_type_function")
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
        {
            return name.to_string();
        }
    }
    // General: find identifier child
    let mut cursor = node.walk();
    let children: Vec<_> = node.children(&mut cursor).collect();
    children
        .iter()
        .find(|ch| {
            ch.kind() == "type_identifier"
                || ch.kind() == "simple_identifier"
                || ch.kind() == "identifier"
        })
        .and_then(|n| n.utf8_text(source.as_bytes()).ok())
        .unwrap_or("")
        .to_string()
}

/// Extract the name from a function-like AST node.
/// Handles: Python/JS function_definition, C++ function_definition,
/// Kotlin function_declaration, Zig FnProto, Elixir def/defp, R function_definition.
pub fn extract_function_name(node: Node, source: &str) -> String {
    let name_node = node.child_by_field_name("name");
    if node.kind() == "function_definition" {
        // R: function_definition is child of binary_operator; name is on lhs
        if let Some(rn) = node.parent().and_then(|p| {
            if p.kind() == "binary_operator" {
                p.child_by_field_name("lhs")
                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            } else {
                None
            }
        }) {
            return rn.to_string();
        }
        if name_node.is_some() {
            return name_node
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                .unwrap_or("")
                .to_string();
        }
        // C++/C: walk declarator chain
        return node
            .child_by_field_name("declarator")
            .and_then(|d| d.child_by_field_name("declarator"))
            .and_then(|id| id.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
    }
    if name_node.is_some() {
        return name_node
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
    }
    if node.kind() == "function_declaration" {
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        return children
            .iter()
            .find(|ch| ch.kind() == "simple_identifier" || ch.kind() == "identifier")
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
    }
    if node.kind() == "FnProto" {
        return node
            .child_by_field_name("function")
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
    }
    // Elixir: (call target: (identifier "def"/"defp") ...)
    if node.is_named() && node.kind() == "call" {
        return node
            .child_by_field_name("target")
            .and_then(|t| t.utf8_text(source.as_bytes()).ok())
            .and_then(|s| {
                if matches!(s, "def" | "defp") {
                    node.children(&mut node.walk())
                        .find(|c| c.kind() == "arguments")
                        .and_then(|args| {
                            args.children(&mut args.walk())
                                .find(|c| c.kind() == "call")
                                .and_then(|call| call.child_by_field_name("target"))
                                .and_then(|id| id.utf8_text(source.as_bytes()).ok())
                                .map(|s| s.to_string())
                        })
                } else {
                    None
                }
            })
            .unwrap_or_default();
    }
    "".to_string()
}

/// Extract base classes from a class node's superclass/heritage fields.
pub fn extract_base_classes(node: Node, source: &str) -> Vec<UnresolvedRef> {
    /// Type-argument wrappers are never descended into: `Comparable<SubK>`
    /// contributes `Comparable`, never the argument `SubK`. Collecting the
    /// argument would list the class itself as its own base and send MRO
    /// into infinite recursion (§2.8 torture.kt). Covers Kotlin/Java/TS
    /// `type_arguments` and C# `type_argument_list`.
    fn descendable(k: &tree_sitter::Node) -> bool {
        !matches!(k.kind(), "type_arguments" | "type_argument_list")
    }
    fn is_base_node_kind(k: &str) -> bool {
        matches!(
            k,
            "identifier" | "type_identifier" | "constant" | "name"
            // Qualified bases (`extends React.Component`, `implements Models.Base`).
            // Previously dropped — capped extends coverage at the base-name
            // heuristic (matrix §0). Captured here as a dotted name.
            | "member_expression" | "qualified_type" | "scoped_type_id"
            | "qualified_identifier" | "nested_type_identifier" | "generic_type"
        )
    }

    // Grammars expose base classes very differently:
    //   Python:  class_definition → `superclasses:` → argument_list of identifiers
    //   TS/JS:   class_declaration → class_heritage → `extends_clause value:`
    //            + `implements_clause` (comma-separated children)
    //   Java/Kt: `superclass:` field directly on the class node;
    //            Java `implements` lives in `super_interfaces:` (§2.6)
    //   C#:      class_declaration → `base_list` (mixed classes+interfaces,
    //            split later by target declaration — §2.6)
    // So walk the node's descendants and pull base nodes from every source.
    let mut base_nodes: Vec<Node> = Vec::new();
    let mut dfs: Vec<Node> = vec![node];
    while let Some(n) = dfs.pop() {
        // (a) Direct base fields — Python `superclasses`, Java/Kotlin
        // `superclass`, Java `super_interfaces` (§2.6).
        let fields: [Option<Node>; 4] = [
            n.child_by_field_name("superclasses"),
            n.child_by_field_name("superclass"),
            n.child_by_field_name("super_interfaces"),
            n.child_by_field_name("bases"),
        ];
        for f in fields.into_iter().flatten() {
            // Java `super_interfaces` wraps its types in a `type_list`,
            // so no direct child is a base node — descend for that field
            // only. (Descending generally would swallow keyword call
            // args like `metaclass=M` as bases.)
            if f.kind() == "super_interfaces" {
                let mut stack = vec![f];
                while let Some(x) = stack.pop() {
                    let mut c = x.walk();
                    for k in x.children(&mut c) {
                        if is_base_node_kind(k.kind()) {
                            base_nodes.push(k);
                        } else if descendable(&k) {
                            stack.push(k);
                        }
                    }
                }
                continue;
            }
            let mut c = f.walk();
            let kids: Vec<Node> = f.children(&mut c).collect();
            let base_kids: Vec<Node> = kids
                .iter()
                .copied()
                .filter(|k| is_base_node_kind(k.kind()))
                .collect();
            if !base_kids.is_empty() {
                base_nodes.extend(base_kids);
            } else if is_base_node_kind(f.kind()) {
                base_nodes.push(f);
            }
        }
        // (b) TS/JS heritage clauses.
        match n.kind() {
            "extends_clause" => {
                if let Some(v) = n.child_by_field_name("value") {
                    base_nodes.push(v);
                }
            }
            "implements_clause" | "class_interface_clause" => {
                // TS `implements X, Y` / PHP `implements X` — comma-
                // separated children, `name` in PHP (§2.6).
                let mut c = n.walk();
                base_nodes.extend(n.children(&mut c).filter(|k| is_base_node_kind(k.kind())));
            }
            // (b2) Java `super_interfaces` — same shape as C# base lists
            // (wrapper + type children); the child carries no field name
            // in language-pack's grammar, so match by kind (§2.6).
            "super_interfaces" => {
                let mut stack = vec![n];
                while let Some(x) = stack.pop() {
                    let mut c = x.walk();
                    for k in x.children(&mut c) {
                        if is_base_node_kind(k.kind()) {
                            base_nodes.push(k);
                        } else if descendable(&k) {
                            stack.push(k);
                        }
                    }
                }
            }
            // (c) C# mixed base lists — `class C : Base, IDisposable`.
            // Collected unfolded; resolve_class_hierarchy splits classes
            // (EXTENDS) from interfaces (IMPLEMENTS) by target kind (§2.6).
            // Kotlin `delegation_specifier` (`class Bar : Foo`, `Foo()`)
            // has the same unfold shape (§2.6 gap fix).
            "base_list" | "delegation_specifier" => {
                let mut stack = vec![n];
                while let Some(x) = stack.pop() {
                    let mut c = x.walk();
                    for k in x.children(&mut c) {
                        if is_base_node_kind(k.kind()) {
                            base_nodes.push(k);
                        } else if descendable(&k) {
                            stack.push(k);
                        }
                    }
                }
            }
            // (d) Go embedded interfaces — `type J interface { I; M() }`:
            // the embedded `I` sits in a `type_elem` wrapper (qualified
            // `pkg.I`, unions, and `~T` terms unfold the same way), while
            // method signatures nest inside `method_elem`. Seed the stack
            // with every direct child EXCEPT `method_elem`, then unfold —
            // parameter types never leak into bases. Go struct embedding
            // (`struct{ I }`) stays out: anonymous fields are promotion,
            // not inheritance.
            "interface_type" => {
                let mut c = n.walk();
                let mut stack: Vec<Node> = n
                    .children(&mut c)
                    .filter(|k| k.kind() != "method_elem")
                    .collect();
                while let Some(x) = stack.pop() {
                    if is_base_node_kind(x.kind()) {
                        base_nodes.push(x);
                        continue;
                    }
                    if !descendable(&x) {
                        continue;
                    }
                    let mut c = x.walk();
                    for k in x.children(&mut c) {
                        stack.push(k);
                    }
                }
            }
            _ => {}
        }
        // Descend.
        let mut c = n.walk();
        let kids: Vec<Node> = n.children(&mut c).collect();
        for k in kids.into_iter().rev() {
            dfs.push(k);
        }
    }

    // De-duplicate by source byte range (a base may be seen via overlapping
    // field checks) and emit one UnresolvedRef per base.
    let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
    base_nodes
        .into_iter()
        .filter_map(|id| {
            if !seen.insert(id.id()) {
                return None;
            }
            let dotted = dotted_name_of(&id, source.as_bytes());
            let leaf = dotted.rsplit('.').next().unwrap_or(&dotted);
            if dotted.is_empty() || is_builtin_type(leaf) {
                return None;
            }
            Some(UnresolvedRef {
                name: dotted,
                path: vec![],
                line: id.start_position().row + 1,
                col: id.start_position().column,
                name_span: node_span(id),
                args_span: None,
            })
        })
        .collect()
}

/// Join the leaf identifiers of a (possibly qualified) base node into a
/// dotted name (`React.Component`, `module.Foo`). Falls back to the node's
/// raw text if no identifier children are found. Used by
/// `extract_base_classes` for member_expression/qualified_type bases.
fn dotted_name_of(node: &Node, source_bytes: &[u8]) -> String {
    let mut leaves: Vec<String> = Vec::new();
    // Pre-order DFS collecting identifier-like leaves.
    let mut stack: Vec<Node> = vec![*node];
    while let Some(n) = stack.pop() {
        if matches!(
            n.kind(),
            "identifier" | "type_identifier" | "name" | "property_identifier"
        ) {
            if let Ok(t) = n.utf8_text(source_bytes) {
                leaves.push(t.to_string());
            }
        }
        let mut c = n.walk();
        let children: Vec<Node> = n.children(&mut c).collect();
        // push in reverse so left-to-right order is preserved on pop
        for ch in children.into_iter().rev() {
            stack.push(ch);
        }
    }
    if leaves.is_empty() {
        node.utf8_text(source_bytes)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(""))
            .unwrap_or_default()
    } else {
        leaves.join(".")
    }
}

/// Extract Go receiver type from method_declaration.
pub fn extract_go_receiver_type(node: Node, source: &str) -> Option<String> {
    if node.kind() != "method_declaration" {
        return None;
    }
    node.child_by_field_name("receiver").and_then(|recv| {
        let mut cursor = recv.walk();
        for child in recv.children(&mut cursor) {
            if child.kind() == "parameter_declaration" {
                if let Some(typ) = child.child_by_field_name("type") {
                    if typ.kind() == "pointer_type" {
                        return typ
                            .child_by_field_name("name")
                            .or_else(|| typ.child(0))
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .map(|s| s.to_string());
                    }
                    return typ.utf8_text(source.as_bytes()).ok().map(|s| s.to_string());
                }
            }
        }
        None
    })
}

/// Python receiver as segments: `self.ser` -> `["self", "ser"]`, `a.b.c` ->
/// `["a", "b", "c"]`. A receiver that is itself a call (`f().m()`, `a.f().m()`)
/// becomes one `"<call:f>"` / `"<call:a.f>"` segment so the resolver can tell
/// "result of a call" from a name. Anything else stays one text segment.
/// Byte range of a tree-sitter node, for `UnresolvedRef::name_span`.
pub(crate) fn node_span(node: Node) -> ByteSpan {
    ByteSpan {
        start: node.start_byte(),
        end: node.end_byte(),
    }
}

/// Byte range of a call node's argument list, for `UnresolvedRef::args_span`
/// (§2.3). Tries field names across grammars (`arguments`, `argument_list`,
/// `args`), then falls back to the first child whose kind mentions argument.
/// Returns `None` when the call has no argument node (e.g. a bare receiver
/// with no parens recorded) — callers store `None`, never an empty span.
pub fn call_args_span(node: Node) -> Option<ByteSpan> {
    for field in ["arguments", "argument_list", "args"] {
        if let Some(n) = node.child_by_field_name(field) {
            return Some(node_span(n));
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let k = child.kind();
        if k.contains("argument") || k == "args" || k == "actual_parameters" {
            return Some(node_span(child));
        }
    }
    None
}

pub(crate) fn receiver_segments(node: Option<Node>, source: &str) -> Vec<String> {
    let Some(n) = node else { return vec![] };
    let text = |x: Node| x.utf8_text(source.as_bytes()).unwrap_or("").to_string();
    match n.kind() {
        "identifier" | "self" | "super" | "crate" => vec![text(n)],
        "attribute" => {
            let mut head = receiver_segments(n.child_by_field_name("object"), source);
            head.push(
                n.child_by_field_name("attribute")
                    .map(text)
                    .unwrap_or_default(),
            );
            head
        }
        // Rust field chain: `self.state.snapshot` -> ["self", "state"];
        // nested `self.style.inner.apply` recurses to ["self","style","inner"].
        "field_expression" => {
            let mut head = receiver_segments(n.child_by_field_name("value"), source);
            if let Some(field) = n.child_by_field_name("field") {
                head.push(text(field));
            }
            head
        }
        "call" | "call_expression" => {
            let callee = n
                .child_by_field_name("function")
                .map(text)
                .unwrap_or_default();
            if callee.is_empty() {
                vec![text(n)]
            } else {
                vec![format!("<call:{callee}>")]
            }
        }
        "await_expression" => n
            .named_child(0)
            .map(|c| receiver_segments(Some(c), source))
            .unwrap_or_else(|| vec![text(n)]),
        "parenthesized_expression" | "reference_expression" => n
            .named_child(0)
            .map(|c| receiver_segments(Some(c), source))
            .unwrap_or_else(|| vec![text(n)]),
        _ => vec![text(n)],
    }
}

/// Emit a captured call node, recording it in the current function's call list.
pub fn emit_call_for_node(
    node: Node,
    source: &str,
    units: &mut [ExtractedUnit],
    current_function_idx: Option<usize>,
) {
    let idx = match current_function_idx {
        Some(i) => i,
        None => return,
    };
    let func = match units.get_mut(idx) {
        Some(ExtractedUnit::Function(ref mut f)) => f,
        _ => return,
    };
    let line = node.start_position().row + 1;
    let col = node.start_position().column as u32;

    if node.kind() == "method_invocation" {
        let name_node = node.child_by_field_name("name");
        let method_name = name_node
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
        let object_name = node
            .child_by_field_name("object")
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .unwrap_or("")
            .to_string();
        let path = if object_name.is_empty() {
            vec![]
        } else {
            vec![object_name]
        };
        func.calls.push(UnresolvedRef {
            name: method_name,
            path,
            line,
            col: col as usize,
            name_span: name_node.map(node_span).unwrap_or_default(),
            args_span: call_args_span(node),
        });
        return;
    }

    // R2-3: constructor expressions carry the target under `constructor`
    // (tree-sitter-typescript/javascript `new_expression`) or `type`
    // (Java/C# `object_creation_expression`, C++ `new_expression`).
    let name_node = node
        .child_by_field_name("function")
        .or_else(|| node.child_by_field_name("method"))
        .or_else(|| node.child_by_field_name("name"))
        .or_else(|| node.child_by_field_name("callee"))
        .or_else(|| node.child_by_field_name("constructor"))
        .or_else(|| node.child_by_field_name("type"));

    match name_node {
        // `type_identifier`: Java/C++ constructor type names.
        Some(n) if n.kind() == "identifier" || n.kind() == "type_identifier" => {
            let name = n.utf8_text(source.as_bytes()).unwrap_or("").to_string();
            if !is_stoplisted(&name) {
                func.calls.push(UnresolvedRef {
                    name,
                    path: vec![],
                    line,
                    col: col as usize,
                    name_span: node_span(n),
                    args_span: call_args_span(node),
                });
            }
        }
        // Rust `a::b::c()` (and `Type::assoc()`, `self::f()`, `crate::f()`):
        // the callee is a `scoped_identifier`; record the full `::` chain
        // so the resolver can walk it against `use` bindings and the
        // module tree. Without this the call vanishes (no UnresolvedRef).
        Some(n) if n.kind() == "scoped_identifier" => {
            let segs = rust_path_segments(n, source);
            if let Some((name, path)) = segs.split_last() {
                if !name.is_empty() && !is_stoplisted(name) {
                    func.calls.push(UnresolvedRef {
                        name: name.clone(),
                        path: path.to_vec(),
                        line,
                        col: col as usize,
                        name_span: node_span(n),
                        args_span: call_args_span(node),
                    });
                }
            }
        }
        Some(n)
            if n.kind() == "attribute"
                || n.kind() == "field_expression"
                || n.kind() == "member_expression"
                || n.kind() == "selector_expression"
                || n.kind() == "member_access_expression"
                || n.kind() == "chained_method_call"
                || n.kind() == "call" =>
        {
            let method_field = if n.kind() == "attribute" {
                "attribute"
            } else if n.kind() == "field_expression" {
                "field"
            } else if n.kind() == "member_expression" {
                "property"
            } else if n.kind() == "call" || n.kind() == "chained_method_call" {
                // Same grammar shape (method + receiver) under two node
                // kinds; one arm, not two identical ones.
                "method"
            } else if n.kind() == "member_access_expression" {
                "name"
            } else {
                "field"
            };
            let object_field = if n.kind() == "attribute" {
                "object"
            } else if n.kind() == "field_expression" {
                "value"
            } else if n.kind() == "member_expression" {
                "object"
            } else if n.kind() == "call" || n.kind() == "chained_method_call" {
                "receiver"
            } else if n.kind() == "member_access_expression" {
                "expression"
            } else {
                "operand"
            };
            let method_node = n.child_by_field_name(method_field);
            let method = method_node
                .and_then(|c| c.utf8_text(source.as_bytes()).ok())
                .unwrap_or("")
                .to_string();
            let object_node = n.child_by_field_name(object_field);
            let object = object_node
                .and_then(|c| {
                    if is_literal_receiver(c.kind()) {
                        return None;
                    }
                    c.utf8_text(source.as_bytes()).ok()
                })
                .unwrap_or("")
                .to_string();
            if !is_stoplisted(&method) {
                let call_receiver = matches!(n.kind(), "attribute" | "field_expression")
                    && object_node.is_some_and(|c| matches!(c.kind(), "call" | "call_expression"));
                let path = if call_receiver {
                    receiver_segments(object_node, source)
                } else if object.is_empty() {
                    vec![]
                } else if matches!(n.kind(), "attribute" | "field_expression") {
                    receiver_segments(object_node, source)
                } else {
                    vec![object]
                };
                func.calls.push(UnresolvedRef {
                    name: method,
                    path,
                    line,
                    col: col as usize,
                    name_span: method_node.map(node_span).unwrap_or_default(),
                    args_span: call_args_span(node),
                });
            }
        }
        _ => {
            if node.kind() == "FnCallArguments" {
                if let Some(parent) = node.parent() {
                    if parent.kind() == "SuffixExpr" {
                        let zig_name = parent
                            .child_by_field_name("variable_type_function")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .to_string();
                        if !zig_name.is_empty() && !is_stoplisted(&zig_name) {
                            func.calls.push(UnresolvedRef {
                                name: zig_name,
                                path: vec![],
                                line,
                                col: col as usize,
                                name_span: node_span(parent),
                                args_span: call_args_span(node),
                            });
                        }
                    }
                }
            }
        }
    }
}

// ── End extracted emit_* helpers ───────────────────────────────────────────

/// Determine the FunctionKind from decorators and method status.
/// Does this declaration carry an `async` modifier?
///
/// These three properties were hardcoded `false`/empty at the single site
/// that builds every function entity, so `is_async`, `is_generator`, and
/// `decorators` were dead for every language — and `functions where
/// is_async == true`, a documented query, could never match anything.
///
/// The modifier shows up as a bare `async` token: a direct child in Python
/// and JS/TS, and one level down inside `function_modifiers` in Rust.
pub fn detect_async(node: Node) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "async" {
            return true;
        }
        if child.kind() == "function_modifiers" {
            let mut inner = child.walk();
            if child.children(&mut inner).any(|m| m.kind() == "async") {
                return true;
            }
        }
    }
    false
}

/// Does this function yield?
///
/// Walks the body but stops at any nested function or class: a generator
/// defined inside a plain function does not make the outer one a generator.
/// JS/TS mark it on the declaration instead (`function*`), so a `*` child
/// or a `generator_*` node kind counts without a walk.
pub fn detect_generator(node: Node) -> bool {
    if node.kind().starts_with("generator_") {
        return true;
    }
    let mut cursor = node.walk();
    if node.children(&mut cursor).any(|c| c.kind() == "*") {
        return true;
    }
    let Some(body) = node.child_by_field_name("body") else {
        return false;
    };
    fn yields(node: Node) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            let kind = child.kind();
            if kind == "yield" || kind == "yield_expression" {
                return true;
            }
            // A nested definition has its own generator-ness.
            if kind.contains("function") || kind.contains("class_definition") {
                continue;
            }
            if yields(child) {
                return true;
            }
        }
        false
    }
    yields(body)
}

/// Decorators attached to a declaration, in source order, with the `@`.
///
/// In Python the decorators are siblings inside a `decorated_definition`
/// parent rather than children of the function, which is why reading only
/// the function node returned nothing.
pub fn extract_decorators(node: Node, source: &str) -> Vec<String> {
    fn collect(parent: Node, source: &str, out: &mut Vec<String>) {
        let mut cursor = parent.walk();
        for child in parent.children(&mut cursor) {
            match child.kind() {
                // Python `@x`, Rust `#[...]`, TS `@Injectable`, Java
                // `@Override` / `@SuppressWarnings(..)`, C# `[Test]`
                // (inner `attribute` node text).
                "decorator" | "attribute_item" | "marker_annotation" | "annotation"
                | "attribute" => {
                    if let Ok(text) = child.utf8_text(source.as_bytes()) {
                        out.push(text.trim().to_string());
                    }
                }
                // Java/Kotlin `modifiers` wrap annotations next to
                // keywords (`public`, `static` — ignored by the match);
                // C# `attribute_list` wraps `[..]` attributes; PHP
                // `attribute_list → attribute_group → attribute` wraps
                // `#[..]` attributes. None of these wrappers can contain
                // a nested declaration, so recursion cannot misattribute
                // another item's decorator. The group is one wrapper for
                // `#[AttrA, AttrB]`, and recursing visits every attribute.
                "modifiers" | "attribute_list" | "attribute_group" => collect(child, source, out),
                _ => {}
            }
        }
    }

    let mut out = Vec::new();
    if let Some(parent) = node.parent() {
        if parent.kind() == "decorated_definition" {
            collect(parent, source, &mut out);
        }
    }
    if out.is_empty() {
        collect(node, source, &mut out);
    }
    if out.is_empty() {
        // R1§6-14/15/17 bridge maintenance: in tree-sitter-rust, outer
        // attributes are SIBLINGS of the `function_item`, not children —
        // `#[pyfunction]` on a free fn never reached `decorators`, so the
        // bridge rule silently never fired and only entry-root/pub rules
        // saved anything. Collect contiguous preceding `attribute_item`
        // siblings (doc comments and anything else stop the scan, so an
        // attribute of a previous item is never misattributed).
        let mut sib = node.prev_sibling();
        let mut pending: Vec<String> = Vec::new();
        while let Some(s) = sib {
            if s.kind() == "attribute_item" {
                if let Ok(text) = s.utf8_text(source.as_bytes()) {
                    pending.push(text.trim().to_string());
                }
                sib = s.prev_sibling();
            } else {
                break;
            }
        }
        pending.reverse();
        out.extend(pending);
    }
    out
}

pub fn derive_function_kind(decorators: &[String], is_method: bool) -> FunctionKind {
    if !is_method {
        return FunctionKind::Free;
    }
    for dec in decorators {
        match dec.as_str() {
            "@staticmethod" => return FunctionKind::StaticMethod,
            "@classmethod" => return FunctionKind::ClassMethod,
            "@property" => return FunctionKind::Property,
            "@abstractmethod" => return FunctionKind::AbstractMethod,
            "@functools.cached_property" => return FunctionKind::CachedProperty,
            other if other.ends_with(".setter") => return FunctionKind::PropertySetter,
            other if other.ends_with(".deleter") => return FunctionKind::PropertyDeleter,
            _ => {}
        }
    }
    FunctionKind::Method
}

/// Build a CodeRadar entity ID: "file_path::qualified_name"
pub fn make_entity_id(file_path: &str, qualified_name: &str) -> String {
    if qualified_name.is_empty() {
        file_path.to_string()
    } else {
        format!("{}::{}", file_path, qualified_name)
    }
}

/// Extract parameters from a function definition node.
///
/// Handles typed_parameter (x: int), default_parameter (x: int = 5),
/// and simple identifier parameters. Extracts name, type annotation,
/// and default value independently.
/// Node kinds that hold a function's parameter list, across grammars.
///
/// `child_by_field_name("parameters")` covers most, but not all — Kotlin
/// calls the field something else — so the container is also looked up by
/// kind.
const PARAM_CONTAINERS: [&str; 5] = [
    "parameters",
    "parameter_list",
    "formal_parameters",
    "function_value_parameters",
    "method_parameters",
];

/// Node kinds that represent one parameter, across grammars.
///
/// Only the Python spellings were handled, so every parameter of every
/// PHP, Kotlin, C++, Go, Java, Rust and Ruby function was dropped — their
/// signatures all rendered as `name()`.
const PARAM_NODES: [&str; 12] = [
    // Python
    "identifier",
    "typed_parameter",
    "default_parameter",
    "typed_default_parameter",
    "keyword_argument",
    // Everything else
    "simple_parameter",      // PHP
    "parameter",             // Kotlin, Rust
    "parameter_declaration", // C, C++, Go
    "formal_parameter",      // Java, C#
    "optional_parameter",    // Ruby, TypeScript
    "required_parameter",    // TypeScript
    "variadic_parameter",    // PHP, TypeScript rest args
];

/// First identifier anywhere beneath `node`, depth first.
fn first_identifier(node: Node, source: &str) -> Option<String> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(
            child.kind(),
            "identifier" | "variable_name" | "simple_identifier" | "field_identifier"
        ) {
            if let Ok(text) = child.utf8_text(source.as_bytes()) {
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
        if let Some(found) = first_identifier(child, source) {
            return Some(found);
        }
    }
    None
}

/// The identifier inside a parameter node, whatever the grammar calls it.
fn parameter_name(node: Node, source: &str) -> String {
    if let Some(named) = node
        .child_by_field_name("name")
        .or_else(|| node.child_by_field_name("declarator"))
        .or_else(|| node.child_by_field_name("pattern"))
    {
        // C/C++ wrap the identifier in a declarator chain, and `&`/`*`
        // declarators hold it as a plain child rather than a field — taking
        // the node's text there yields "& name" instead of "name".
        let mut current = named;
        while let Some(inner) = current.child_by_field_name("declarator") {
            current = inner;
        }
        if current.kind() == "identifier" {
            if let Ok(text) = current.utf8_text(source.as_bytes()) {
                if !text.is_empty() {
                    return text.to_string();
                }
            }
        } else if let Some(found) = first_identifier(current, source) {
            return found;
        } else if let Ok(text) = current.utf8_text(source.as_bytes()) {
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(
            child.kind(),
            "identifier" | "variable_name" | "simple_identifier"
        ) {
            if let Ok(text) = child.utf8_text(source.as_bytes()) {
                if !text.is_empty() {
                    return text.to_string();
                }
            }
        }
    }
    String::new()
}

fn direct_param_container(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    let found = node
        .children(&mut cursor)
        .find(|c| PARAM_CONTAINERS.contains(&c.kind()));
    found
}

pub fn extract_parameters(node: Node, source: &str) -> Vec<Parameter> {
    let params_node = node
        .child_by_field_name("parameters")
        .or_else(|| direct_param_container(node))
        // C and C++ hang the parameter list off the declarator chain rather
        // than off the function node, so a direct-child search finds nothing.
        .or_else(|| {
            let mut current = node.child_by_field_name("declarator");
            while let Some(decl) = current {
                if let Some(found) = direct_param_container(decl) {
                    return Some(found);
                }
                current = decl.child_by_field_name("declarator");
            }
            None
        });
    let mut params = Vec::new();

    if let Some(p_node) = params_node {
        let mut cursor = p_node.walk();
        for child in p_node.children(&mut cursor) {
            let kind = child.kind();
            if kind == "identifier" {
                let name = child.utf8_text(source.as_bytes()).unwrap_or("").to_string();
                if !name.is_empty() && name != "," && name != "(" && name != ")" {
                    params.push(Parameter {
                        name,
                        annotation: None,
                        default_value: None,
                        is_varargs: false,
                        is_kwargs: false,
                        is_positional_only: false,
                        is_keyword_only: false,
                    });
                }
            } else if PARAM_NODES.contains(&kind) && kind != "identifier" {
                let name = parameter_name(child, source);

                // Extract type annotation from the "type" field
                let annotation = child.child_by_field_name("type").and_then(|t| {
                    let type_text = t.utf8_text(source.as_bytes()).unwrap_or("");
                    if !type_text.is_empty() && !is_builtin_type(type_text) {
                        Some(type_text.to_string())
                    } else {
                        None
                    }
                });

                // Extract default value
                let default_value = child
                    .child_by_field_name("value")
                    .or_else(|| child.child_by_field_name("default"))
                    .and_then(|v| {
                        let val = v.utf8_text(source.as_bytes()).unwrap_or("");
                        if !val.is_empty() {
                            Some(val.to_string())
                        } else {
                            None
                        }
                    });

                if !name.is_empty() && name != "," && name != "(" && name != ")" {
                    params.push(Parameter {
                        name,
                        annotation,
                        default_value,
                        is_varargs: false,
                        is_kwargs: false,
                        is_positional_only: false,
                        is_keyword_only: false,
                    });
                }
            }
        }
    }

    params
}

#[cfg(test)]
mod decorator_capture_tests {
    use super::*;

    fn decorators_of(src: &str) -> Vec<String> {
        decorators_of_kind(src, crate::types::Language::Rust, "function_item")
    }

    fn decorators_of_kind(src: &str, lang: crate::types::Language, kind: &str) -> Vec<String> {
        let ts = crate::graph::CodeGraph::ts_language(&lang).expect("grammar");
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let root = tree.root_node();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if n.kind() == kind {
                return extract_decorators(n, src);
            }
            let mut cursor = n.walk();
            for child in n.children(&mut cursor) {
                stack.push(child);
            }
        }
        panic!("no {kind} in {src:?}");
    }

    #[test]
    fn sibling_rust_attributes_are_captured() {
        // R1§6-14/15/17: outer attributes are siblings of function_item —
        // without the sibling scan these all came back empty and the
        // bridge rule never fired.
        assert_eq!(
            decorators_of("#[pyfunction]\nfn f() {}\n"),
            vec!["#[pyfunction]"]
        );
        assert_eq!(
            decorators_of("#[pymodule]\nfn m() {}\n"),
            vec!["#[pymodule]"]
        );
        // Stacked attributes collect in order.
        assert_eq!(
            decorators_of("#[a]\n#[b]\nfn f() {}\n"),
            vec!["#[a]", "#[b]"]
        );
        // A doc comment between attribute and fn stops nothing that
        // matters (attribute is adjacent); a comment ABOVE the attribute
        // stops the scan so previous items are never misattributed.
        assert_eq!(
            decorators_of("/// docs\n#[pyfunction]\nfn f() {}\n"),
            vec!["#[pyfunction]"]
        );
        // Bare fn: nothing, and importantly no panic.
        assert!(decorators_of("fn f() {}\n").is_empty());
    }

    #[test]
    fn java_annotations_are_captured() {
        // §2.6 gap: Java annotations hide under `modifiers` — marker,
        // valued, and method-level forms.
        use crate::types::Language::Java;
        assert_eq!(
            decorators_of_kind("@Deprecated public class C {}\n", Java, "class_declaration"),
            vec!["@Deprecated"]
        );
        assert_eq!(
            decorators_of_kind(
                "public class C { @SuppressWarnings(\"all\") public void m() {} }\n",
                Java,
                "method_declaration"
            ),
            vec!["@SuppressWarnings(\"all\")"]
        );
        assert_eq!(
            decorators_of_kind(
                "@Route(\"/x\") public class C {}\n",
                Java,
                "class_declaration"
            ),
            vec!["@Route(\"/x\")"]
        );
    }

    #[test]
    fn csharp_attributes_are_captured() {
        // §2.6 gap (drive-by): C# attributes live in `attribute_list`.
        use crate::types::Language::CSharp;
        assert_eq!(
            decorators_of_kind("[MyAttr] public class C {}\n", CSharp, "class_declaration"),
            vec!["MyAttr"]
        );
        assert_eq!(
            decorators_of_kind(
                "public class C { [Test] public void M() {} }\n",
                CSharp,
                "method_declaration"
            ),
            vec!["Test"]
        );
    }

    #[test]
    fn php_attributes_are_captured() {
        // §2.6 gap: PHP attributes live one level deeper than C#'s:
        // `attribute_list → attribute_group → attribute`, and one group
        // can hold `#[AttrA, AttrB]` (both must be collected). Classes,
        // methods, and free functions all carry attributes as children.
        use crate::types::Language::Php;
        assert_eq!(
            decorators_of_kind(
                "<?php\n#[Route(\"/x\")]\nclass C {}\n",
                Php,
                "class_declaration"
            ),
            vec!["Route(\"/x\")"]
        );
        assert_eq!(
            decorators_of_kind(
                "<?php\n#[AttrA, AttrB]\nclass D {}\n",
                Php,
                "class_declaration"
            ),
            vec!["AttrA", "AttrB"]
        );
        assert_eq!(
            decorators_of_kind(
                "<?php\nclass C { #[Deprecated] public function m() {} }\n",
                Php,
                "method_declaration"
            ),
            vec!["Deprecated"]
        );
        assert_eq!(
            decorators_of_kind(
                "<?php\n#[Route(\"/x\")]\nfunction f() {}\n",
                Php,
                "function_definition"
            ),
            vec!["Route(\"/x\")"]
        );
    }
}

#[cfg(test)]
mod rust_use_tests {
    use super::*;

    fn parse_uses(src: &str) -> Vec<ImportKind> {
        let lang = crate::graph::CodeGraph::ts_language(&crate::types::Language::Rust)
            .expect("rust grammar");
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&lang).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let root = tree.root_node();
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(n) = stack.pop() {
            if n.kind() == "use_declaration" {
                out.extend(parse_rust_use(n, src));
                continue;
            }
            let mut cursor = n.walk();
            for child in n.children(&mut cursor) {
                stack.push(child);
            }
        }
        out
    }

    #[test]
    fn rust_use_shapes_parse() {
        // Item import with alias: module + (name, alias).
        assert_eq!(
            parse_uses("use alpha::helper as assist;\n"),
            vec![ImportKind::FromImport {
                module: "alpha".to_string(),
                names: vec![("helper".to_string(), Some("assist".to_string()))],
            }]
        );
        // Rooted paths keep their roots for the resolver.
        assert_eq!(
            parse_uses("use super::alpha::helper;\n"),
            vec![
                ImportKind::FromImport {
                    module: "super.alpha".to_string(),
                    names: vec![("helper".to_string(), None)],
                },
                ImportKind::ModuleImport {
                    module: "super.alpha.helper".to_string(),
                    alias: None,
                },
            ]
        );
        assert_eq!(
            parse_uses("use crate::alpha::helper;\n"),
            vec![
                ImportKind::FromImport {
                    module: "crate.alpha".to_string(),
                    names: vec![("helper".to_string(), None)],
                },
                ImportKind::ModuleImport {
                    module: "crate.alpha.helper".to_string(),
                    alias: None,
                },
            ]
        );
        // Groups fold into one name list.
        assert_eq!(
            parse_uses("use a::{b, c as d};\n"),
            vec![ImportKind::FromImport {
                module: "a".to_string(),
                names: vec![
                    ("b".to_string(), None),
                    ("c".to_string(), Some("d".to_string())),
                ],
            }]
        );
        // Globs and bare module bindings.
        assert_eq!(
            parse_uses("use a::*;\n"),
            vec![ImportKind::StarImport {
                module: "a".to_string(),
            }]
        );
        assert_eq!(
            parse_uses("use a;\n"),
            vec![ImportKind::ModuleImport {
                module: "a".to_string(),
                alias: None,
            }]
        );
    }
}
