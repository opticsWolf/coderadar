// CodeRadar v3.6 — Core Types & Enums
// §3 Data Models — EntityId-based identity, Macrame-backed persistence, ProjectedGraph.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

// ── EntityId (v3.6 §3.1) ────────────────────────────────────────────────────

/// Wrapper around Vec<f64> that defaults to empty.
/// Embedding vector with content-hash for deduplication.
/// Dedup key `{model}#pp{version}#{blake3}`; empty = no embedding stored.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EmbeddingVec {
    pub vec: Vec<f64>,
    pub hash: String,
}

// Stable dotted-path identity, e.g. "src/auth.py::UserService.create".
// Used as Macrame concept IDs and ProjectedGraph hashmap keys.

pub type EntityId = String;

/// Typed wrappers for compile-time safety within Rust — all backed by EntityId.
#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct ModuleKey(pub EntityId);

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct ClassKey(pub EntityId);

impl ClassKey {
    /// Placeholder for walker FrameKind — patched after arena insert.
    pub fn null() -> Self {
        ClassKey(String::new())
    }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct FunctionKey(pub EntityId);

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct ImportKey(pub EntityId);

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct ConstantKey(pub EntityId);

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct TypeAliasKey(pub EntityId);

// Convenience conversions
impl From<EntityId> for ModuleKey {
    fn from(id: EntityId) -> Self {
        ModuleKey(id)
    }
}
impl From<EntityId> for ClassKey {
    fn from(id: EntityId) -> Self {
        ClassKey(id)
    }
}
impl From<EntityId> for FunctionKey {
    fn from(id: EntityId) -> Self {
        FunctionKey(id)
    }
}
impl From<EntityId> for ImportKey {
    fn from(id: EntityId) -> Self {
        ImportKey(id)
    }
}
impl From<EntityId> for ConstantKey {
    fn from(id: EntityId) -> Self {
        ConstantKey(id)
    }
}
impl From<EntityId> for TypeAliasKey {
    fn from(id: EntityId) -> Self {
        TypeAliasKey(id)
    }
}

impl ModuleKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl ClassKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl FunctionKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl ImportKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl ConstantKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TypeAliasKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum SymbolId {
    Module(EntityId),
    Class(EntityId),
    Function(EntityId),
    Import(EntityId),
}

// ── ByteSpan (§3.3) ─────────────────────────────────────────────────────────

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize, Default)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize, // exclusive
}

impl ByteSpan {
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }
}

/// 1-indexed line and 0-indexed byte column of `offset` in `source`
/// (plan §5.4).
///
/// Spans are byte offsets; every consumer that wanted to show a position had
/// to re-read the file and count newlines — error-prone on CRLF files and
/// pointless when the caller already holds the bytes. Byte-based and
/// clamped, so a stale or out-of-range span yields a position rather than a
/// panic.
pub fn line_col_at(source: &[u8], offset: usize) -> (usize, usize) {
    let offset = offset.min(source.len());
    let upto = &source[..offset];
    let line = upto.iter().filter(|b| **b == b'\n').count() + 1;
    let line_start = upto
        .iter()
        .rposition(|b| *b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    (line, offset - line_start)
}

/// Slice a source string by a ByteSpan, verifying UTF-8 char boundaries.
pub fn slice_span(source: &str, span: ByteSpan) -> Result<&str, SpanError> {
    if span.start > source.len() || span.end > source.len() {
        return Err(SpanError::OutOfBounds);
    }
    if !source.is_char_boundary(span.start) || !source.is_char_boundary(span.end) {
        return Err(SpanError::CharBoundary);
    }
    Ok(&source[span.start..span.end])
}

#[derive(Debug, Clone, PartialEq)]
pub enum SpanError {
    OutOfBounds,
    CharBoundary,
}

// ── Language Enum (§3.3) ─────────────────────────────────────────────────────

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Language {
    Python,
    TypeScript,
    JavaScript,
    Go,
    Rust,
    Java,
    C,
    Cpp,
    Ruby,
    Php,
    CSharp,
    Kotlin,
    Swift,
    Scala,
    Lua,
    Elixir,
    Zig,
    R,
    // Tier 2 added: top-10 high-value languages
    Bash,
    Dart,
    Protobuf,
    Dockerfile,
    Sql,
    Hcl,
    Cmake,
    Graphql,
    Erlang,
    Haskell,
    // Batch 3 (13 languages from tree-sitter-language-pack 1.14)
    Nix,
    Shell,
    Groovy,
    Perl,
    SystemVerilog,
    Ocaml,
    Clojure,
    Fsharp,
    Verilog,
    Julia,
    Powershell,
    EmacsLisp,
    Objc,
    OtherTen,
}

impl Language {
    pub fn from_filename(path: &str) -> Language {
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        match name.to_lowercase().as_str() {
            "dockerfile" => Language::Dockerfile,
            "cmakefile" => Language::Cmake,
            ".bashrc" | ".zshrc" | ".profile" => Language::Shell,
            _ => Language::OtherTen,
        }
    }

    pub fn from_extension(ext: &str) -> Language {
        match ext {
            "py" | "pyi" => Language::Python,
            "ts" | "tsx" => Language::TypeScript,
            "js" | "jsx" | "mjs" | "cjs" => Language::JavaScript,
            "go" => Language::Go,
            "rs" => Language::Rust,
            "java" => Language::Java,
            "c" | "h" => Language::C,
            "cpp" | "cc" | "cxx" | "hpp" | "hxx" => Language::Cpp,
            "rb" => Language::Ruby,
            "php" => Language::Php,
            "cs" => Language::CSharp,
            "kt" | "kts" => Language::Kotlin,
            "swift" => Language::Swift,
            "scala" | "sc" => Language::Scala,
            "lua" => Language::Lua,
            "ex" | "exs" => Language::Elixir,
            "zig" | "zon" => Language::Zig,
            "r" | "R" => Language::R,
            // Tier 2 added
            // `.zsh` used to land on Language::Shell further down, which the
            // compiler reported as unreachable for "sh"/"bash". Both variants
            // load the bash grammar; only the .scm query set differs, and
            // bash.scm is the richer one, so all three shells share it.
            // Language::Shell stays for the rc dotfiles matched above.
            "sh" | "bash" | "zsh" => Language::Bash,
            "dart" => Language::Dart,
            "proto" => Language::Protobuf,
            "dockerfile" => Language::Dockerfile,
            "sql" => Language::Sql,
            "hcl" | "tf" | ".tfvars" => Language::Hcl,
            "cmake" => Language::Cmake,
            "graphql" | "gql" => Language::Graphql,
            "erl" | "hrl" => Language::Erlang,
            "hs" | "lhs" => Language::Haskell,
            // Batch 3
            "nix" => Language::Nix,
            "groovy" | "gvy" => Language::Groovy,
            "pl" | "pm" => Language::Perl,
            "sv" | "svh" => Language::SystemVerilog,
            "ml" | "mli" => Language::Ocaml,
            "clj" | "cljs" | "cljc" | "edn" => Language::Clojure,
            "fs" | "fsi" | "fsx" => Language::Fsharp,
            "v" | "vh" => Language::Verilog,
            "jl" => Language::Julia,
            "ps1" | "psm1" | "psd1" => Language::Powershell,
            "el" => Language::EmacsLisp,
            "m" | "mm" => Language::Objc,
            _ => Language::OtherTen,
        }
    }

    /// Whether two languages share an inheritance family. TypeScript and
    /// JavaScript are one family (a `.ts` class may extend a `.js` class);
    /// every other language is its own family.
    pub fn same_family(&self, other: &Language) -> bool {
        match (self, other) {
            (Language::TypeScript, Language::JavaScript)
            | (Language::JavaScript, Language::TypeScript) => true,
            _ => self == other,
        }
    }

    /// Whether function bodies are `{ … }`-delimited (F3). For these
    /// languages tree-sitter's `body` node spans the braces themselves,
    /// so the mutation splice must re-emit them around the new body.
    /// Indent/`end`-delimited languages (Python, Ruby, Lua, …) return false.
    pub fn uses_braces(&self) -> bool {
        matches!(
            self,
            Language::TypeScript
                | Language::JavaScript
                | Language::Go
                | Language::Rust
                | Language::Java
                | Language::C
                | Language::Cpp
                | Language::Php
                | Language::CSharp
                | Language::Kotlin
                | Language::Swift
                | Language::Scala
                | Language::Zig
                | Language::Dart
                | Language::Objc
        )
    }

    /// Name used by tree-sitter-language-pack for grammar lookup.
    pub fn pack_name(&self) -> &'static str {
        match self {
            Language::Python => "python",
            Language::TypeScript => "typescript",
            Language::JavaScript => "javascript",
            Language::Go => "go",
            Language::Rust => "rust",
            Language::Java => "java",
            Language::C => "c",
            Language::Cpp => "cpp",
            Language::Ruby => "ruby",
            Language::Php => "php",
            Language::CSharp => "csharp",
            Language::Kotlin => "kotlin",
            Language::Swift => "swift",
            Language::Scala => "scala",
            Language::Lua => "lua",
            Language::Elixir => "elixir",
            Language::Zig => "zig",
            Language::R => "r",
            Language::Bash => "bash",
            Language::Dart => "dart",
            Language::Protobuf => "proto",
            Language::Dockerfile => "dockerfile",
            Language::Sql => "sql",
            Language::Hcl => "hcl",
            Language::Cmake => "cmake",
            Language::Graphql => "graphql",
            Language::Erlang => "erlang",
            Language::Haskell => "haskell",
            Language::Nix => "nix",
            Language::Shell => "bash",
            Language::Groovy => "groovy",
            Language::Perl => "perl",
            Language::SystemVerilog => "systemverilog",
            Language::Ocaml => "ocaml",
            Language::Clojure => "clojure",
            Language::Fsharp => "fsharp",
            Language::Verilog => "verilog",
            Language::Julia => "julia",
            Language::Powershell => "powershell",
            Language::EmacsLisp => "elisp",
            Language::Objc => "objc",
            Language::OtherTen => "",
        }
    }

    pub fn tier(&self) -> u8 {
        match self {
            Language::Python
            | Language::TypeScript
            | Language::JavaScript
            | Language::Rust
            | Language::Go
            | Language::Java
            | Language::C
            | Language::Cpp
            | Language::Ruby
            | Language::Php
            | Language::CSharp
            | Language::Kotlin => 1,
            Language::Swift
            | Language::Scala
            | Language::Lua
            | Language::Elixir
            | Language::Zig
            | Language::R
            | Language::Bash
            | Language::Dart
            | Language::Protobuf
            | Language::Dockerfile
            | Language::Sql
            | Language::Hcl
            | Language::Cmake
            | Language::Graphql
            | Language::Erlang
            | Language::Haskell => 2,
            Language::Nix
            | Language::Shell
            | Language::Groovy
            | Language::Perl
            | Language::SystemVerilog
            | Language::Ocaml
            | Language::Clojure
            | Language::Fsharp
            | Language::Verilog
            | Language::Julia
            | Language::Powershell
            | Language::EmacsLisp
            | Language::Objc => 2,
            Language::OtherTen => 3,
        }
    }

    pub fn parser_crate(&self) -> &'static str {
        match self {
            Language::Python => "tree-sitter-python",
            Language::TypeScript => "tree-sitter-typescript",
            Language::JavaScript => "tree-sitter-javascript",
            Language::Rust => "tree-sitter-rust",
            Language::Go => "tree-sitter-go",
            Language::Java => "tree-sitter-java",
            Language::C => "tree-sitter-c",
            Language::Cpp => "tree-sitter-cpp",
            Language::Ruby => "tree-sitter-ruby",
            Language::Php => "tree-sitter-php",
            Language::CSharp => "tree-sitter-c-sharp",
            Language::Kotlin => "tree-sitter-kotlin",
            Language::Swift => "tree-sitter-swift",
            Language::Scala => "tree-sitter-scala",
            Language::Lua => "tree-sitter-lua",
            Language::Elixir => "tree-sitter-elixir",
            Language::Zig => "tree-sitter-zig",
            Language::R => "tree-sitter-r",
            Language::Bash => "tree-sitter-bash",
            Language::Dart => "tree-sitter-dart",
            Language::Protobuf => "tree-sitter-proto",
            Language::Dockerfile => "tree-sitter-dockerfile",
            Language::Sql => "tree-sitter-sql",
            Language::Hcl => "tree-sitter-hcl",
            Language::Cmake => "tree-sitter-cmake",
            Language::Graphql => "tree-sitter-graphql",
            Language::Erlang => "tree-sitter-erlang",
            Language::Haskell => "tree-sitter-haskell",
            Language::Nix => "tree-sitter-nix",
            Language::Shell => "tree-sitter-bash",
            Language::Groovy => "tree-sitter-groovy",
            Language::Perl => "tree-sitter-perl",
            Language::SystemVerilog => "tree-sitter-systemverilog",
            Language::Ocaml => "tree-sitter-ocaml",
            Language::Clojure => "tree-sitter-clojure",
            Language::Fsharp => "tree-sitter-fsharp",
            Language::Verilog => "tree-sitter-verilog",
            Language::Julia => "tree-sitter-julia",
            Language::Powershell => "tree-sitter-powershell",
            Language::EmacsLisp => "tree-sitter-elisp",
            Language::Objc => "tree-sitter-objc",
            Language::OtherTen => "",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Language::Python => "python",
            Language::TypeScript => "typescript",
            Language::JavaScript => "javascript",
            Language::Go => "go",
            Language::Rust => "rust",
            Language::Java => "java",
            Language::C => "c",
            Language::Cpp => "cpp",
            Language::Ruby => "ruby",
            Language::Php => "php",
            Language::CSharp => "csharp",
            Language::Kotlin => "kotlin",
            Language::Swift => "swift",
            Language::Scala => "scala",
            Language::Lua => "lua",
            Language::Elixir => "elixir",
            Language::Zig => "zig",
            Language::R => "r",
            Language::Bash => "bash",
            Language::Dart => "dart",
            Language::Protobuf => "protobuf",
            Language::Dockerfile => "dockerfile",
            Language::Sql => "sql",
            Language::Hcl => "hcl",
            Language::Cmake => "cmake",
            Language::Graphql => "graphql",
            Language::Erlang => "erlang",
            Language::Haskell => "haskell",
            Language::Nix => "nix",
            Language::Shell => "shell",
            Language::Groovy => "groovy",
            Language::Perl => "perl",
            Language::SystemVerilog => "systemverilog",
            Language::Ocaml => "ocaml",
            Language::Clojure => "clojure",
            Language::Fsharp => "fsharp",
            Language::Verilog => "verilog",
            Language::Julia => "julia",
            Language::Powershell => "powershell",
            Language::EmacsLisp => "emacs-lisp",
            Language::Objc => "objc",
            Language::OtherTen => "other",
        }
    }
}

// ── Builtin Type Filter (§3.6a) ─────────────────────────────────────────────
// Based on CodeGraph's is_builtin_type() (swift.rs, python.rs, fnref.rs)
// Copyright (c) 2024 Colby McHenry — MIT License
// <https://github.com/colbymchenry/codegraph>

/// Returns true for language builtin types that should not be tracked
/// as reference targets (String, int, bool, i32, f64, etc.).
pub fn is_builtin_type(name: &str) -> bool {
    matches!(
        name,
        // Rust
        "str" | "bool" | "char"
        | "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
        | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
        | "f32" | "f64"
        // C / Go / Zig
        | "int" | "long" | "short" | "byte" | "float" | "double"
        | "rune" | "error" | "void"
        | "int8" | "uint8" | "int16" | "uint16"
        | "int32" | "uint32" | "int64" | "uint64"
        | "float32" | "float64" | "complex64" | "complex128"
        // Scala
        | "Int" | "Long" | "Short" | "Byte" | "Float" | "Double"
        | "Boolean" | "Char" | "Unit" | "String"
        | "Any" | "AnyRef" | "AnyVal" | "Nothing" | "Null"
        // Swift ("Int" and "Double" are already listed under Scala)
        | "Bool" | "Error"
        // TS/JS
        | "string" | "number" | "boolean" | "never" | "any"
        | "unknown" | "object" | "symbol" | "bigint"
    )
}

/// NAME_STOPLIST — identifiers that are never meaningful reference targets.
///
/// Based on CodeGraph's stoplist (python.rs, swift.rs, function-ref.ts)
/// Copyright (c) 2024 Colby McHenry — MIT License
/// <https://github.com/colbymchenry/codegraph>
pub fn is_stoplisted(name: &str) -> bool {
    matches!(
        name,
        "this"
            | "self"
            | "super"
            | "null"
            | "nil"
            | "true"
            | "false"
            | "undefined"
            | "new"
            | "NULL"
            | "nullptr"
            | "None"
    )
}

/// LITERAL_RECEIVER — node kinds that represent literal values,
/// not referenceable objects. Filters `"str".method()`, `5.times()`.
///
/// Based on CodeGraph's is_literal_receiver (python.rs, swift.rs)
/// Copyright (c) 2024 Colby McHenry — MIT License
pub fn is_literal_receiver(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "string_literal"
            | "line_string_literal"
            | "integer"
            | "integer_literal"
            | "INTEGER"
            | "INT"
            | "float"
            | "float_literal"
            | "FLOAT"
            | "true"
            | "false"
            | "boolean"
            | "none"
            | "nil"
            | "list"
            | "dictionary"
            | "dict"
            | "tuple"
            | "array"
            | "set"
            | "set_literal"
            | "call_expression"
            | "call"
            | "binary_expression"
            | "unary_expression"
            | "parenthesized_expression"
            | "await"
            | "await_expression"
            | "CHAR_LITERAL"
            | "STRINGLITERAL"
            | "STRINGLITERALSINGLE"
    )
}

// ── Quality / FileType / SourceType (§4.5, §4.5a) ──────────────────────────

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum ParseQuality {
    Clean,
    Partial,
    Tainted,
    Deferred, // v3.6 §4.5a: routed to recovery extractor
}

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum FileType {
    Impl,
    Stub,
}

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceType {
    Impl,
    Stub,
}

impl SourceType {
    /// JSON representation: lowercase variant name (serde `rename_all =
    /// "lowercase"`), matching what the v2 concept writers emit.
    pub fn to_json(&self) -> &'static str {
        match self {
            SourceType::Impl => "impl",
            SourceType::Stub => "stub",
        }
    }

    /// Inverse of [`SourceType::to_json`].
    pub fn from_json(s: &str) -> Result<Self, String> {
        match s {
            "impl" => Ok(SourceType::Impl),
            "stub" => Ok(SourceType::Stub),
            other => Err(format!("unknown source '{other}' in concept JSON v2")),
        }
    }
}

// ── FunctionKind (§3.3) ─────────────────────────────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum FunctionKind {
    Free,
    Method,
    StaticMethod,
    ClassMethod,
    Property,
    PropertySetter,
    PropertyDeleter,
    CachedProperty,
    AbstractMethod,
    DataclassSynthesized { from_class: EntityId },
}

// ── EffectiveClass (§3.3) ───────────────────────────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum EffectiveClass {
    Plain,
    Dataclass { frozen: bool, eq: bool, order: bool },
    NamedTuple,
    TypedDict { total: bool },
    Protocol,
    Enum { variant: EnumVariant },
    Abstract,
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum EnumVariant {
    Plain,
    IntEnum,
    Flag,
    StrEnum,
    Other(String),
}

// ── MroNode ─────────────────────────────────────────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum MroNode {
    Class(EntityId),
    External { name: String },
}

// ── TargetKind (§6.1a) ─────────────────────────────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub enum TargetKind {
    Internal,
    External(String), // standard library, third-party; always emitted
}

// ── Parameter & Field (§3.3) ────────────────────────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub struct Parameter {
    pub name: String,
    pub annotation: Option<String>,
    pub default_value: Option<String>,
    pub is_varargs: bool,
    pub is_kwargs: bool,
    pub is_positional_only: bool,
    pub is_keyword_only: bool,
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub annotation: Option<String>,
    pub source: SourceType,
    pub default_value: Option<String>,
    pub is_class_var: bool,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
}

// ── Export ──────────────────────────────────────────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub struct Export {
    pub name: String,
    pub source: ExportSource,
    pub file_type: FileType,
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum ExportSource {
    Local,
    ReExport {
        from: EntityId,
        original_name: String,
    },
}

// ── Import Types (§3.3) ─────────────────────────────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum ImportKind {
    ModuleImport {
        module: String,
        alias: Option<String>,
    },
    FromImport {
        module: String,
        names: Vec<(String, Option<String>)>,
    },
    RelativeImport {
        level: usize,
        module: Option<String>,
        names: Vec<(String, Option<String>)>,
    },
    StarImport {
        module: String,
    },
    Side {
        module: String,
    },
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum ImportResolution {
    Unresolved,
    Module(EntityId),
    Symbol(SymbolId),
    Wildcard {
        module: EntityId,
        exposed: Vec<String>,
    },
    Dynamic,
    External {
        distribution: Option<String>,
    },
}

// ── UnresolvedRef / ResolvedCall (§3.3, §6.1a) ─────────────────────────────

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub struct UnresolvedRef {
    pub name: String,
    pub path: Vec<String>,
    pub line: usize,
    pub col: usize,
    /// Byte range of the *name* itself: `save_state` in `self.save_state(x)`.
    /// `line`/`col` point at the start of the whole call, which cannot be
    /// used to rewrite an attribute call in place (plan §4.1). Empty for
    /// snapshots written before the field existed — consumers must treat an
    /// empty span as "no name position known", not as offset zero.
    #[serde(default)]
    pub name_span: ByteSpan,
    /// Byte range of the call's argument list, including parens
    /// (`(x, y)` in `save_state(x, y)`). `None` = not recorded (refs that
    /// are not calls, or snapshots written before §2.3). Consumers must
    /// treat `None` as "no arg position known" and fall back to the
    /// `unverified_sites` path, never as an empty edit.
    #[serde(default)]
    pub args_span: Option<ByteSpan>,
}

/// Persisted per-call-site record (§2.3 step 2): the raw `UnresolvedRef`
/// minus resolution. Stored as `call_sites` in the function concept JSON
/// (parallel to `resolved_calls`, same order) so cold start rehydrates
/// `Function.calls` with full fidelity — line/col/name/args survive reload
/// instead of dying like `call_evidence`. Old concepts without the key
/// rehydrate to empty (pre-§2.3 behavior: unverified fallback).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CallSiteSpan {
    pub name: String,
    #[serde(default)]
    pub path: Vec<String>,
    #[serde(default)]
    pub line: usize,
    #[serde(default)]
    pub col: usize,
    #[serde(default)]
    pub name_span: ByteSpan,
    #[serde(default)]
    pub args_span: Option<ByteSpan>,
}

/// Evidence for the type of a name inside one function: `m = Manager()`,
/// `self.ser: Serializer = ...`, `x = make()`. Flow-insensitive; the resolver
/// turns `rhs` / `annotation` into a class when it needs a receiver's type.
#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub struct Binding {
    /// `["m"]` for a local, `["self", "ser"]` for an instance attribute.
    pub target: Vec<String>,
    /// The call on the right-hand side (`Manager()`, `models.make()`).
    pub rhs: Option<UnresolvedRef>,
    /// A bare name / attribute chain on the right (`desk.manager`), as segments.
    pub expr: Option<Vec<String>>,
    /// Declared type, verbatim (`Optional[Manager]`).
    pub annotation: Option<String>,
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum ResolvedCall {
    Function(EntityId),
    Method {
        receiver: ReceiverShape,
        method: EntityId,
    },
    Constructor(EntityId),
    Builtin(String),
    External(String), // v3.6 §6.1a: library / third-party call
    Unresolved {
        reason: UnresolvedReason,
        raw: UnresolvedRef,
    },
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum ReceiverShape {
    SelfRef,
    ClassRef(EntityId),
    ModuleRef(EntityId),
    LocalVar,
    Unknown,
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum UnresolvedReason {
    NameNotInScope,
    TypeInferenceRequired,
    DynamicImport,
    WildcardImportShadow,
    ParseError,
    IncompleteFlow, // v3.6 §6.1a: internal dead-end suppressed
    Stoplisted,     // v3.6: filtered by is_stoplisted()
}

// ── Core Entities (§3.2) — EntityId-based identity ──────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Module {
    pub id: EntityId,
    pub name: String,
    pub path: PathBuf,
    pub language: Language,
    pub package: Option<EntityId>,
    pub exports: Vec<Export>,
    pub star_exports: Option<Vec<String>>,
    /// Calls and function-valued references made by module-level code
    /// (statements, class bodies, decorators): it runs at import, so
    /// what it uses is live. Python only.
    pub uses: Vec<UnresolvedRef>,
    /// `uses` resolved to in-repo functions (dead-code roots).
    pub resolved_uses: Vec<EntityId>,
    /// Attribute names read anywhere in the module (`x.name`), sorted:
    /// a `@property` is used by reading it, never by calling it.
    pub attr_reads: Vec<String>,
    pub classes: Vec<EntityId>,
    pub functions: Vec<EntityId>,
    pub imports: Vec<EntityId>,
    pub constants: Vec<EntityId>,
    pub type_aliases: Vec<EntityId>,
    pub parse_quality: ParseQuality,
    pub file_version: u64,
    pub content_hash: u64,
    pub embedding: EmbeddingVec,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Class {
    pub id: EntityId,
    pub name: String,
    pub grammar_kind: String, // v3.6: raw tree-sitter node kind
    pub parent_module: EntityId,
    pub parent_class: Option<EntityId>,
    pub bases: Vec<UnresolvedRef>,
    pub resolved_bases: Vec<EntityId>,
    /// Bases that resolved to an *interface* declaration (`is_interface`)
    /// rather than a class. Partitioned out of `resolved_bases` by
    /// `resolve_class_hierarchy` (§2.6): EXTENDS edges assert class
    /// inheritance, IMPLEMENTS edges assert interface implementation —
    /// previously folded together and indistinguishable in traversal.
    pub resolved_interfaces: Vec<EntityId>,
    pub mro: Vec<MroNode>,
    pub mro_error: bool,
    pub methods: Vec<EntityId>,
    pub fields: Vec<Field>,
    pub source: SourceType,
    pub decorators: Vec<String>,
    /// Decorators that resolved to indexed functions/classes
    /// (`resolve_decorators`, §2.6 slice C). Partitioned like
    /// `resolved_interfaces`: unique tier hits only — builtins
    /// (`@property`, `@staticmethod`), ambiguous and unresolvable names
    /// leave no edge. Backed by DECORATES ledger edges; powers
    /// downstream `decorates` traversal.
    pub resolved_decorators: Vec<EntityId>,
    pub effective: EffectiveClass,
    pub is_type_checking_only: bool,
    pub line: usize,
    pub exit_line: usize,
    pub docstring: Option<String>,
    pub parse_quality: ParseQuality,
    pub content_hash: u64,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
    pub body_span: ByteSpan,
    pub decorators_span: Option<ByteSpan>,
    pub embedding: EmbeddingVec,
}

/// AST-derived structural metrics computed during single-pass extraction.
/// Cheap to compute (one walk over the function's tree-sitter node); carried
/// on `Function` so the smell engine needs no re-parse of source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionMetrics {
    /// Cyclomatic complexity: 1 + number of control-flow decision points.
    pub cyclomatic: usize,
    /// Maximum control-flow nesting depth within the body.
    pub nesting_depth: usize,
    /// Number of `return` statements in the body.
    pub return_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Function {
    pub id: EntityId,
    pub name: String,
    pub parent_module: EntityId,
    pub parent_class: Option<EntityId>,
    pub parameters: Vec<Parameter>,
    pub return_type: Option<String>,
    pub calls: Vec<UnresolvedRef>,
    pub bindings: Vec<Binding>,
    /// Function-valued references (callbacks, dispatch tables): `connect(self.f)`.
    pub refs: Vec<UnresolvedRef>,
    pub resolved_calls: Vec<ResolvedCall>,
    /// Entities `refs` resolved to (never `calls` edges: callers stay honest).
    pub resolved_refs: Vec<EntityId>,
    pub decorators: Vec<String>,
    /// Decorators that resolved to indexed functions/classes
    /// (`resolve_decorators`, §2.6 slice C). Same rules as the class
    /// side: unique tier hits only, builtins/ambiguous/unresolvable
    /// leave no edge. Powers downstream `decorates` traversal.
    pub resolved_decorators: Vec<EntityId>,
    /// Rust `impl Trait for Type` methods: the trait's path/name. Used by
    /// dead-code entry-point rules (std/runtime traits and trait dispatch).
    #[serde(default)]
    pub trait_impl: Option<String>,
    pub setter_of: Option<EntityId>,
    pub line: usize,
    pub exit_line: usize,
    pub docstring: Option<String>,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub source: SourceType,
    pub signature_hash: u64,
    pub body_hash: u64,
    pub metrics: FunctionMetrics,
    pub is_type_checking_only: bool,
    pub parse_quality: ParseQuality,
    pub content_hash: u64,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
    pub params_span: ByteSpan,
    pub body_span: ByteSpan,
    pub decorators_span: Option<ByteSpan>,
    pub embedding: EmbeddingVec, // cached embedding vector (empty if not computed)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Import {
    pub id: EntityId,
    pub raw: String,
    pub kind: ImportKind,
    pub resolution: ImportResolution,
    pub line: usize,
    pub is_type_only: bool,
    pub name_span: ByteSpan,
    pub embedding: EmbeddingVec,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Constant {
    pub id: EntityId,
    pub name: String,
    pub annotation: Option<String>,
    pub source: SourceType,
    pub default_value: Option<String>,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
    pub embedding: EmbeddingVec,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TypeAlias {
    pub id: EntityId,
    pub name: String,
    pub target: String,
    pub source: SourceType,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
    pub embedding: EmbeddingVec,
}

/// A framework route (§1.3, DR-10): a URL pattern synthesized by a
/// framework resolver (Flask `@app.route`, Express `app.get`, ...).
/// Not tree-sitter-extracted — asserted as a canonical concept by
/// `register_synthetic_nodes_bulk` after analysis, so route→handler edges
/// survive the ledger and cold start restores them. Ids are file-prefixed
/// (`{rel_path}::{resolver}:route:{pattern}`) so `file_path_of`,
/// canonical lookup and per-file retirement work by construction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub id: EntityId,
    /// The URL pattern as written (`/users/<id>`).
    pub pattern: String,
    /// Defining file, root-relative posix.
    pub file_path: String,
    /// Handler entity id the route edge points at.
    pub handler_id: EntityId,
    /// HTTP methods (`["GET"]`).
    pub methods: Vec<String>,
    /// Resolver that synthesized it (`flask`, `express`, ...).
    pub framework: String,
}

// ── Extraction Intermediate Types (§3.3a) — EntityId-based ──────────────────

#[derive(Clone, Debug)]
pub enum ExtractedUnit {
    Module(ExtractedModule),
    Class(ExtractedClass),
    Function(ExtractedFunction),
    Import(ExtractedImport),
    Field(ExtractedField),
    Constant(ExtractedConstant),
    TypeAlias(ExtractedTypeAlias),
}

impl ExtractedUnit {
    /// The entity id this unit will be stored under.
    ///
    /// Lived in `update/diff.rs` until that module was retired; the two live
    /// callers are `storage.rs` and `graph/projection_ops.rs`, so it belongs
    /// beside the type it destructures.
    pub fn entity_id(&self) -> EntityId {
        match self {
            ExtractedUnit::Module(m) => m.id.clone(),
            ExtractedUnit::Class(c) => c.id.clone(),
            ExtractedUnit::Function(f) => f.id.clone(),
            ExtractedUnit::Import(i) => i.id.clone(),
            ExtractedUnit::Constant(c) => c.id.clone(),
            ExtractedUnit::TypeAlias(t) => t.id.clone(),
            // A field carries no id of its own; its name is unique within
            // the class that owns it.
            ExtractedUnit::Field(f) => f.name.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExtractedModule {
    pub id: EntityId,
    pub name: String,
    pub path: PathBuf,
    pub language: Language,
    pub parse_quality: ParseQuality,
    pub content_hash: u64,
    pub uses: Vec<UnresolvedRef>,
    pub attr_reads: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ExtractedClass {
    pub id: EntityId,
    pub name: String,
    pub qualified_name: String,
    pub grammar_kind: String, // v3.6: raw tree-sitter node kind
    pub parent_module: EntityId,
    pub parent_class: Option<EntityId>,
    pub bases: Vec<UnresolvedRef>,
    pub decorators: Vec<String>,
    pub docstring: Option<String>,
    pub fields: Vec<ExtractedField>,
    pub line: usize,
    pub exit_line: usize,
    pub source: SourceType,
    pub is_type_checking_only: bool,
    pub parse_quality: ParseQuality,
    pub content_hash: u64,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
    pub body_span: ByteSpan,
    pub decorators_span: Option<ByteSpan>,
}

#[derive(Clone, Debug)]
pub struct ExtractedFunction {
    pub id: EntityId,
    pub name: String,
    pub qualified_name: String,
    pub parent_module: EntityId,
    pub parent_class: Option<EntityId>,
    pub parameters: Vec<Parameter>,
    pub return_type: Option<String>,
    pub calls: Vec<UnresolvedRef>,
    pub bindings: Vec<Binding>,
    /// Function-valued references (callbacks, dispatch tables): `connect(self.f)`.
    pub refs: Vec<UnresolvedRef>,
    pub decorators: Vec<String>,
    /// Rust `impl Trait for Type` methods: the trait's path/name.
    pub trait_impl: Option<String>,
    pub docstring: Option<String>,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub line: usize,
    pub exit_line: usize,
    pub source: SourceType,
    pub is_type_checking_only: bool,
    pub parse_quality: ParseQuality,
    pub content_hash: u64,
    pub signature_hash: u64,
    pub body_hash: u64,
    pub metrics: FunctionMetrics,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
    pub params_span: ByteSpan,
    pub body_span: ByteSpan,
    pub decorators_span: Option<ByteSpan>,
}

/// What one `update_file` actually did, as measured rather than assumed.
#[derive(Clone, Debug)]
pub struct UpdateOutcome {
    pub entities_added: usize,
    pub entities_removed: usize,
    pub affected_files: Vec<String>,
    /// xxh3_64 of the exact bytes parsed. Mutation synchronization compares
    /// this with the attempt's expected final hash before claiming success.
    pub source_hash: String,
    /// Operational failure inside `update_file` itself. `None` on every
    /// successfully constructed outcome, including recovered parses.
    pub update_error: Option<String>,
    /// Concept/edge/retirement persistence failed after the projection was
    /// updated. The in-memory graph moved forward; durable state did not.
    pub persistence_error: Option<String>,
    /// Source-blob storage failed. Blob policy skips do not set this.
    pub blob_error: Option<String>,
    /// `Partial` when tree-sitter had to recover from a syntax error. The file
    /// still yields entities, so "it indexed" is not the same as "it parsed".
    pub parse_quality: ParseQuality,
    pub parse_errors: usize,
    pub elapsed_ms: f64,
    /// Functions and classes of the file that were added, removed or changed,
    /// diffed between the projection before and after the update.
    pub changed_symbols: Vec<SymbolChange>,
    /// Unresolved/external call targets `(function id, target)` that exist
    /// after the update and did not before.
    pub new_unresolved: Vec<(EntityId, String)>,
    /// Targets that were unresolved/external before the update and no longer
    /// are (their function may also have been removed).
    pub newly_resolved: Vec<(EntityId, String)>,
    /// The instant this update recorded (P5d's observation write): every row
    /// of the flush carries it as `valid_from` on both axes.
    pub observed_at: String,
    /// Where the rows came from: `"mutation"`, `"watcher"`, `"analyze"`, or
    /// `"update"` for a bare single-file write. Commit rows carry no source —
    /// their provenance is the commit concept itself.
    pub source: String,
    /// The lineage the observation was written to (P5d slice B): `main`
    /// unless a commit-time store recorded a branch checkout.
    pub lineage: String,
    /// `CodeGraph::epoch()` immediately before and after the commit.
    pub epoch_before: u64,
    pub epoch_after: u64,
    /// §1.9: this file's blob outcome (stored 0/1, skips, stored bytes).
    pub blobs_stored: u64,
    pub blobs_skipped_oversize: u64,
    pub blobs_skipped_excluded: u64,
    pub blobs_bytes: u64,
}

/// One entity of the updated file that differs before vs after the update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolChange {
    /// `"function"` or `"class"` (imports and constants carry no line).
    pub kind: &'static str,
    /// `"added"`, `"removed"`, `"signature_changed"` or `"body_changed"`.
    pub operation: &'static str,
    pub id: EntityId,
    pub name: String,
    pub line: usize,
}

// ── Extracted → projected construction ─────────────────────────────────────
//
// The three ingest paths (`build_fragment`, `apply_diff_update`,
// `insert_extracted`) each used to build these structs inline. They drifted:
// one dropped `parameters`, another stored `name_span` as `params_span`, and
// nothing failed either time. They share these constructors now, so a field
// can only be wrong in one place.

impl Function {
    /// Build a projected `Function` from an extracted one.
    ///
    /// `id`, `parent_module`, and `parent_class` are passed in because the
    /// caller may be re-keying an existing entity rather than taking the
    /// extractor's spelling.
    pub fn from_extracted(
        f: &ExtractedFunction,
        id: EntityId,
        parent_module: EntityId,
        parent_class: Option<EntityId>,
    ) -> Self {
        Function {
            id,
            name: f.name.clone(),
            parent_module,
            parent_class,
            parameters: f.parameters.clone(),
            return_type: f.return_type.clone(),
            calls: f.calls.clone(),
            bindings: f.bindings.clone(),
            refs: f.refs.clone(),
            resolved_refs: vec![],
            resolved_calls: vec![],
            decorators: f.decorators.clone(),
            resolved_decorators: vec![],
            trait_impl: f.trait_impl.clone(),
            setter_of: None,
            line: f.line,
            exit_line: f.exit_line,
            docstring: f.docstring.clone(),
            kind: f.kind.clone(),
            is_async: f.is_async,
            is_generator: f.is_generator,
            source: f.source,
            signature_hash: f.signature_hash,
            body_hash: f.body_hash,
            metrics: f.metrics,
            is_type_checking_only: f.is_type_checking_only,
            parse_quality: f.parse_quality,
            content_hash: f.content_hash,
            span: f.span,
            name_span: f.name_span,
            params_span: f.params_span,
            body_span: f.body_span,
            decorators_span: f.decorators_span,
            embedding: EmbeddingVec::default(),
        }
    }
}

impl Class {
    /// True when this entity declares an interface rather than a class.
    /// Two shapes: the raw `interface_declaration` kind (TypeScript,
    /// Java, C#, PHP — captured as `@class` by the taggers), and the
    /// `/interface`-suffixed kinds `emit_class` records for interface
    /// declarations under class-like nodes — Go `type I interface`,
    /// Kotlin `interface Foo`, Python `class P(Protocol)` (§2.6 detection
    /// gaps), Swift `protocol` (suffixed all along by `classify_class_like`
    /// but never matched until the suffix check landed). The suffix
    /// round-trips through concept JSON, so cold-start re-partitioning
    /// (EXTENDS vs IMPLEMENTS) sees the same answer as a fresh analyze.
    pub fn is_interface(&self) -> bool {
        self.grammar_kind == "interface_declaration" || self.grammar_kind.ends_with("/interface")
    }

    /// Build a projected `Class` from an extracted one. See
    /// [`Function::from_extracted`] for why the ids are parameters.
    pub fn from_extracted(
        c: &ExtractedClass,
        id: EntityId,
        parent_module: EntityId,
        parent_class: Option<EntityId>,
    ) -> Self {
        Class {
            id,
            name: c.name.clone(),
            grammar_kind: c.grammar_kind.clone(),
            parent_module,
            parent_class,
            bases: c.bases.clone(),
            resolved_bases: vec![],
            resolved_interfaces: vec![],
            mro: vec![],
            mro_error: false,
            methods: vec![],
            fields: c
                .fields
                .iter()
                .map(|ef| Field {
                    name: ef.name.clone(),
                    annotation: ef.annotation.clone(),
                    source: ef.source,
                    default_value: ef.default_value.clone(),
                    is_class_var: ef.is_class_var,
                    span: ef.name_span,
                    name_span: ef.name_span,
                })
                .collect(),
            source: c.source,
            decorators: c.decorators.clone(),
            resolved_decorators: vec![],
            effective: EffectiveClass::Plain,
            is_type_checking_only: c.is_type_checking_only,
            line: c.line,
            exit_line: c.exit_line,
            docstring: c.docstring.clone(),
            parse_quality: c.parse_quality,
            content_hash: c.content_hash,
            span: c.span,
            name_span: c.name_span,
            body_span: c.body_span,
            decorators_span: c.decorators_span,
            embedding: EmbeddingVec::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExtractedImport {
    pub id: EntityId,
    pub raw: String,
    pub kind: ImportKind,
    pub line: usize,
    pub is_type_only: bool,
    pub name_span: ByteSpan,
}

#[derive(Clone, Debug)]
pub struct ExtractedField {
    pub name: String,
    pub annotation: Option<String>,
    pub source: SourceType,
    pub default_value: Option<String>,
    pub is_class_var: bool,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
}

#[derive(Clone, Debug)]
pub struct ExtractedConstant {
    pub id: EntityId,
    pub name: String,
    pub annotation: Option<String>,
    pub source: SourceType,
    pub default_value: Option<String>,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
}

#[derive(Clone, Debug)]
pub struct ExtractedTypeAlias {
    pub id: EntityId,
    pub name: String,
    pub target: String,
    pub source: SourceType,
    pub span: ByteSpan,
    pub name_span: ByteSpan,
}

// ── TaggedTree / TagInfo (§4.1) ─────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    Class,
    ClassBase,
    Function,
    FunctionParam,
    FunctionReturn,
    Import,
    ImportFromClause,
    ImportSpecifier,
    Call,
    CallReceiver,
    Decorator,
    Docstring,
    Field,
    Return, // Python: `return <call>` — return-type evidence
    Impl,   // Rust: impl_item — container, not an entity
    Export, // TS/JS: export statement
}

pub struct TaggedTree<'a> {
    pub source: &'a str,
    pub tags: HashMap<usize, TagInfo>,
}

pub struct TagInfo {
    pub tag: Tag,
}

// ── Walker Frame (§3.3a) — EntityId-based ──────────────────────────────────

pub enum FrameKind {
    Module,
    Class(EntityId),
    Function,
}

impl std::fmt::Debug for FrameKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameKind::Module => write!(f, "Module"),
            FrameKind::Class(_) => write!(f, "Class(...)"),
            FrameKind::Function => write!(f, "Function"),
        }
    }
}

pub struct WalkFrame {
    pub qualified: String,
    pub kind: FrameKind,
}

pub struct WalkContext<'a> {
    pub tags: &'a TaggedTree<'a>,
    pub units: Vec<ExtractedUnit>,
    pub stack: Vec<WalkFrame>,
    pub file_path: String,
    /// Track which function unit index we're currently inside (for call capture).
    pub current_function_idx: Option<usize>,
    /// v3.6: Function-as-value reference candidates.
    /// (function_unit_index, identifier_name, line, col)
    pub fn_ref_candidates: Vec<(usize, String, usize, usize)>,
}

// ── ProjectedGraph types (§3.4) — used by graph.rs ──────────────────────────

/// A base-class reference that could not be resolved because multiple
/// candidates matched after language-family filtering (2.1b). Surfaced via
/// `index_edge_stats` so the MCP status path can warn instead of silently
/// dropping the inheritance edge.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AmbiguousBase {
    pub class_name: String,
    pub base_name: String,
    pub candidates: Vec<EntityId>,
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum ReceiverEvidence {
    /// Constructor binding in the same scope: `m = Manager()` (§1.2).
    ConstructorLocal,
    /// Parameter/attribute annotation: `def f(m: Manager)`.
    Annotation,
    /// The caller's own MRO answered: `self.method()` / `cls.method()`.
    SelfAttr,
    /// A resolved callee's return annotation / `return Ctor()` typed the
    /// call-receiver: `make_desk().m()`.
    Return,
    /// pytest fixture by parameter name — weak inference, weighable (§2.4).
    Fixture,
    /// Sources disagreed mid-chain. Weak, like fixture.
    Ambiguous,
}

impl ReceiverEvidence {
    pub fn as_str(self) -> &'static str {
        match self {
            ReceiverEvidence::ConstructorLocal => "ctor-local",
            ReceiverEvidence::Annotation => "annotation",
            ReceiverEvidence::SelfAttr => "self-attr",
            ReceiverEvidence::Return => "return",
            ReceiverEvidence::Fixture => "fixture",
            ReceiverEvidence::Ambiguous => "ambiguous",
        }
    }

    /// Weak evidence (plan §2.4): liveness resting on these alone is never
    /// "live for sure" — a finding kept alive only by such edges scores
    /// ×0.8.
    pub fn is_weak(&self) -> bool {
        matches!(
            self,
            ReceiverEvidence::Fixture | ReceiverEvidence::Ambiguous
        )
    }
}

/// What a receiver-typed call `path.name(...)` resolves to: a method on the
/// receiver's class, or a construction when the attribute is class-valued
/// (`self.provider(...)` where `provider = DefaultJSONProvider`).
#[derive(Clone, Debug)]
pub enum CallTarget {
    Method(EntityId, ReceiverEvidence),
    Ctor(EntityId),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectedGraph {
    pub modules: HashMap<EntityId, Arc<Module>>,
    pub classes: HashMap<EntityId, Arc<Class>>,
    pub functions: HashMap<EntityId, Arc<Function>>,
    pub imports: HashMap<EntityId, Arc<Import>>,
    pub constants: HashMap<EntityId, Arc<Constant>>,
    pub type_aliases: HashMap<EntityId, Arc<TypeAlias>>,
    /// Framework routes (§1.3): synthesized, file-prefixed ids; traversed
    /// via the generic call indices, persisted as canonical concepts.
    pub routes: HashMap<EntityId, Arc<Route>>,

    pub file_to_modules: HashMap<PathBuf, Vec<EntityId>>,
    pub module_by_dotted_name: HashMap<(Language, String), EntityId>,
    /// Fast path for `find_module_by_dotted_name` (v0.8 P1): every
    /// segment-boundary suffix of each module's extension-less path — both
    /// keeping and dropping a trailing `__init__` segment — mapped to ALL
    /// module ids sharing it, sorted ascending (DR-14: a single winner per
    /// key reintroduced HashMap-iteration luck for collisions). The query
    /// ranks same-language candidates first, then smallest id. Rebuilt by
    /// `rebuild_module_path_index` after full analyze and cold load;
    /// lookups fall back to the full scan when it is empty.
    pub module_path_index: HashMap<String, Vec<EntityId>>,

    pub importers: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Forward import index: importer module → set of modules it imports.
    /// Symmetric to `importers` (target → importers). Built by
    /// `resolve_imports`; powers downstream `imports` traversal.
    pub imports_by_importer: HashMap<EntityId, BTreeSet<EntityId>>,
    pub callers_by_callee: HashMap<EntityId, BTreeSet<EntityId>>,
    pub callees_by_caller: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Receiver-typing provenance (plan §1.2 step 3, §2.4):     `(callee -> caller)`
    /// → how the call edge was inferred. In-memory only — the ledger persists
    /// `resolved_calls`, not inference provenance — so a cold start loses the
    /// tags and the §2.4 weighting then degrades to "strong" (no ×0.8). Never
    /// tagged edges (plain `name()` calls) count as strong.
    pub call_evidence: HashMap<(EntityId, EntityId), ReceiverEvidence>,
    /// Confidence of each resolved call edge, keyed by `(caller, callee)`. In-memory
    /// only: scoped resolution records it so `[resolution.lsp].override_threshold`
    /// can re-check already-resolved edges, not just unresolved ones.
    pub call_confidence: HashMap<(EntityId, EntityId), f32>,
    pub subclasses: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Reverse interface index: interface → set of implementing classes.
    /// Symmetric to `subclasses`; built by `resolve_class_hierarchy` from
    /// `resolved_interfaces`; powers upstream `implements` traversal.
    pub implementers: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Reverse decorator index: decorator → set of decorated
    /// functions/classes. Built by `resolve_decorators` from
    /// `resolved_decorators`; powers upstream `decorates` traversal.
    pub decorated_by: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Reverse instantiation index: class → set of functions that
    /// instantiate it. Built by `resolve_instantiations` from
    /// `Function.resolved_calls` (`Constructor` targets); powers upstream
    /// `instantiates` traversal. A constructor invocation both calls
    /// (`__init__`/class, CALLS) and instantiates (class, INSTANTIATES) —
    /// overlap, not partition.
    pub instantiated_by: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Reverse reference index: entity → set of functions holding a
    /// function-valued reference to it (callbacks, dispatch tables).
    /// Built by `resolve_references` from `Function.resolved_refs`;
    /// powers upstream `references` traversal. Deliberately not CALLS:
    /// passing a function as a value is not calling it (§2.6 slice E).
    pub referenced_by: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Project path maps (§2.5): tsconfig `paths`/`baseUrl` + pyproject
    /// src-layout roots, discovered once per analyze/load by
    /// `PathMaps::discover`. Empty = no configs (old convention/suffix
    /// behaviour). Consulted by `find_module_by_dotted_name`; the
    /// resolver adds priority candidates but never removes the suffix
    /// fallback, so config-less projects resolve byte-identically.
    pub path_maps: crate::graph::path_maps::PathMaps,
    pub overridden_by: HashMap<EntityId, BTreeSet<EntityId>>,
    /// Forward override index: override method → (single) base method it
    /// overrides. Absent = no override detected. Downstream traversal of
    /// `overrides` reads this; upstream traversal reads `overridden_by`.
    /// Direction semantics adopted project-wide: a method overrides its
    /// *dependency* (the base), so `overrides_base[m]` = downstream dep.
    pub overrides_base: HashMap<EntityId, EntityId>,
    /// Ambiguous base-resolution findings (2.1b), populated by
    /// `resolve_class_hierarchy` and read by `index_edge_stats`.
    pub ambiguous_bases: Vec<AmbiguousBase>,
    /// Synthetic (non-structural-kind) call edges: framework routes,
    /// `register_synthetic_edges_bulk`, ledger-restored synthetic pairs.
    /// Kept apart from the natural CALLS edges so scoped re-resolution
    /// (`update_file`) can clear-and-rebuild natural edges without dropping
    /// synthetic ones (Issue 8: no-op update lost `run -> combine`).
    pub synthetic_edges: BTreeSet<(EntityId, EntityId)>,
}

// ── ResolvedEdge (§3.4a, §6.1a) — used by resolution engine ─────────────────

// v3.6: Clone and Debug derives needed for resolution engine usage.
#[derive(Clone, Debug)]
pub struct ResolvedEdge {
    pub source_id: EntityId,
    pub target_id: EntityId,
    pub confidence: f32,
    pub method: ResolutionMethod,
    pub provenance: EdgeProvenance,
    pub kind: ReferenceKind,
    pub line: usize,
    pub call_site_span: ByteSpan,
    pub args_span: Option<ByteSpan>,
    pub target_kind: TargetKind,
}

/// Provenance of an edge — tracks how it was discovered.
/// Pattern adapted from CodeGraph's provenance encoding (buffers.rs).
#[derive(Clone, Copy, Eq, PartialEq, Hash, Debug)]
pub enum EdgeProvenance {
    TreeSitter,     // extracted directly from AST
    StackGraph,     // resolved via Stack Graphs (L1)
    ImportGraph,    // resolved via import graph (L2)
    SignatureMatch, // resolved via signature matching (L3)
    Embedding,      // resolved via embedding similarity (L4)
    Lsp,            // resolved via LSP override (L5)
    Heuristic,      // resolved via heuristic fallback
    Scip,           // imported from SCIP index
}

#[derive(Clone, Copy, Eq, PartialEq, Hash, Debug)]
pub enum ResolutionMethod {
    StackGraph,
    ImportConstrained,
    SignatureMatch,
    Embedding,
    Lsp,
}

#[derive(Clone, Copy, Eq, PartialEq, Hash, Debug)]
pub enum ReferenceKind {
    Call,
    Instantiation,
    Inheritance,
    TypeAnnotation,
    AttributeAccess,
    Import,
}

// ── StagedChange (§6.7) ─────────────────────────────────────────────────────

pub struct StagedChange {
    pub path: String,
    pub entities: Vec<ExtractedUnit>,
    pub edges: Vec<ResolvedEdge>,
    pub unresolved: Vec<(UnresolvedRef, usize)>,
    pub language: Language,
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #[test]
    fn zsh_gets_the_same_language_as_sh_and_bash() {
        // `.zsh` used to map to Language::Shell, whose arm also listed
        // "sh" | "bash" and was therefore unreachable for those two. All
        // three load the bash grammar; bash.scm is the richer query set.
        assert_eq!(Language::from_extension("zsh"), Language::Bash);
        assert_eq!(Language::from_extension("sh"), Language::Bash);
        assert_eq!(Language::from_extension("bash"), Language::Bash);
    }

    #[test]
    fn shell_rc_files_still_map_to_shell() {
        assert_eq!(Language::from_filename(".zshrc"), Language::Shell);
        assert_eq!(Language::from_filename(".bashrc"), Language::Shell);
    }

    use super::*;

    #[test]
    fn test_byte_span_len() {
        let span = ByteSpan { start: 10, end: 25 };
        assert_eq!(span.len(), 15);
    }

    #[test]
    fn test_byte_span_empty() {
        let span = ByteSpan { start: 0, end: 0 };
        assert!(span.is_empty());
    }

    #[test]
    fn test_slice_span_valid() {
        let src = "hello world";
        let span = ByteSpan { start: 0, end: 5 };
        assert_eq!(slice_span(src, span).unwrap(), "hello");
    }

    #[test]
    fn test_slice_span_out_of_bounds() {
        let span = ByteSpan { start: 0, end: 10 };
        assert!(slice_span("hi", span).is_err());
    }

    #[test]
    fn line_col_at_counts_lines_and_columns_from_bytes() {
        let src = b"one\ntwo\nthree";
        assert_eq!(line_col_at(src, 0), (1, 0));
        assert_eq!(line_col_at(src, 3), (1, 3)); // the newline itself
        assert_eq!(line_col_at(src, 4), (2, 0));
        assert_eq!(line_col_at(src, 8), (3, 0));
        assert_eq!(line_col_at(src, 13), (3, 5)); // end of the last line
                                                  // Out of range clamps to the end rather than panicking: a stale span
                                                  // must still render a position.
        assert_eq!(line_col_at(src, 999), (3, 5));
        // CRLF: the `\r` is part of the previous line, so columns on the
        // next line start after the pair.
        let crlf = b"a\r\nb";
        assert_eq!(line_col_at(crlf, 3), (2, 0));
        assert_eq!(line_col_at(crlf, 2), (1, 2));
    }

    #[test]
    fn test_language_from_extension() {
        assert_eq!(Language::from_extension("py"), Language::Python);
        assert_eq!(Language::from_extension("ts"), Language::TypeScript);
        assert_eq!(Language::from_extension("exotic"), Language::OtherTen);
    }

    #[test]
    fn test_language_tier() {
        assert_eq!(Language::Python.tier(), 1);
        assert_eq!(Language::OtherTen.tier(), 3);
    }

    #[test]
    fn test_entity_id_wrappers() {
        let id = "src/main.py::main".to_string();
        let mk: ModuleKey = id.clone().into();
        let ck: ClassKey = id.clone().into();
        let fk: FunctionKey = id.clone().into();
        assert_eq!(mk.as_str(), "src/main.py::main");
        assert_eq!(ck.as_str(), "src/main.py::main");
        assert_eq!(fk.as_str(), "src/main.py::main");
    }

    #[test]
    fn test_classkey_null() {
        let null = ClassKey::null();
        assert_eq!(null.0, "");
    }

    #[test]
    fn test_parse_quality_deferred() {
        // v3.6: Deferred is a valid ParseQuality variant
        assert!(matches!(ParseQuality::Deferred, ParseQuality::Deferred));
    }

    #[test]
    fn test_unresolved_reason_incomplete_flow() {
        // v3.6 §6.1a: internal dead-ends suppressed
        assert!(matches!(
            UnresolvedReason::IncompleteFlow,
            UnresolvedReason::IncompleteFlow
        ));
    }

    #[test]
    fn test_resolved_call_external() {
        // v3.6 §6.1a: library calls always emitted
        let call = ResolvedCall::External("requests.post".to_string());
        assert!(matches!(call, ResolvedCall::External(_)));
    }

    #[test]
    fn test_target_kind() {
        assert!(matches!(TargetKind::Internal, TargetKind::Internal));
        let ext = TargetKind::External("numpy.array".into());
        assert!(matches!(ext, TargetKind::External(ref s) if s == "numpy.array"));
    }

    #[test]
    fn test_derive_function_kind_free() {
        let kind = crate::extract::walker::derive_function_kind(&[], false);
        assert_eq!(kind, FunctionKind::Free);
    }

    #[test]
    fn test_derive_function_kind_method() {
        let kind = crate::extract::walker::derive_function_kind(&[], true);
        assert_eq!(kind, FunctionKind::Method);
    }

    #[test]
    fn test_derive_function_kind_static() {
        let kind = crate::extract::walker::derive_function_kind(&["@staticmethod".into()], true);
        assert_eq!(kind, FunctionKind::StaticMethod);
    }

    #[test]
    fn test_known_decorator_staticmethod() {
        let effect = crate::extract::decorators::known_decorator_effects("@staticmethod");
        assert!(effect.is_some());
    }

    #[test]
    fn test_known_decorator_unknown() {
        let effect = crate::extract::decorators::known_decorator_effects("@myapp.custom");
        assert!(effect.is_none());
    }
}

// ── Concept JSON v2 round-trip helpers (v0.8 P1) ──────────────────────────
//
// `module_to_dict` / `entity_dict` serialise `language` and `parse_quality`
// with Rust `Debug` formatting ("Python", "Clean"). The concept JSON v2
// builders and the cold-start parser agree on those same strings, so a
// loaded graph surfaces byte-identical Python-facing dicts to a fresh
// analyze. Serde would not (its default for unit variants round-trips the
// same, but the dict surface is Debug-based, so we pin it here explicitly).

impl Language {
    /// JSON representation: the Debug (PascalCase) variant name, matching
    /// what `module_to_dict` hands to Python.
    pub fn to_json(&self) -> String {
        format!("{self:?}")
    }

    /// Inverse of [`Language::to_json`]. Table lookup over every variant's
    /// Debug name (the exact representation `to_json` writes), so the two
    /// stay in lockstep — an exhaustive `match` on string literals would not
    /// be checked when the enum grows (which is how `Powershell` got missed).
    pub fn from_json(s: &str) -> Result<Self, String> {
        static ALL: &[Language] = &[
            Language::Python,
            Language::TypeScript,
            Language::JavaScript,
            Language::Go,
            Language::Rust,
            Language::Java,
            Language::C,
            Language::Cpp,
            Language::Ruby,
            Language::Php,
            Language::CSharp,
            Language::Kotlin,
            Language::Swift,
            Language::Scala,
            Language::Lua,
            Language::Elixir,
            Language::Zig,
            Language::R,
            Language::Bash,
            Language::Dart,
            Language::Protobuf,
            Language::Dockerfile,
            Language::Sql,
            Language::Hcl,
            Language::Cmake,
            Language::Graphql,
            Language::Erlang,
            Language::Haskell,
            Language::Nix,
            Language::Shell,
            Language::Groovy,
            Language::Perl,
            Language::SystemVerilog,
            Language::Ocaml,
            Language::Clojure,
            Language::Fsharp,
            Language::Verilog,
            Language::Julia,
            Language::Powershell,
            Language::EmacsLisp,
            Language::Objc,
            Language::OtherTen,
        ];
        ALL.iter()
            .copied()
            .find(|v| v.to_json() == s)
            .ok_or_else(|| format!("unknown language '{s}' in concept JSON v2"))
    }
}

impl ParseQuality {
    /// JSON representation: the Debug variant name ("Clean", "Partial", …).
    pub fn to_json(&self) -> String {
        format!("{self:?}")
    }

    /// Inverse of [`ParseQuality::to_json`].
    pub fn from_json(s: &str) -> Result<Self, String> {
        Ok(match s {
            "Clean" => ParseQuality::Clean,
            "Partial" => ParseQuality::Partial,
            "Tainted" => ParseQuality::Tainted,
            "Deferred" => ParseQuality::Deferred,
            other => {
                return Err(format!(
                    "unknown parse_quality '{other}' in concept JSON v2"
                ))
            }
        })
    }
}
impl ImportKind {
    /// Explicit tagged JSON object for concept JSON v2 (design §5). Serde's
    /// default external tagging is deliberately NOT used: the contract is a
    /// stable, self-describing object with a `variant` key.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            ImportKind::ModuleImport { module, alias } => json!({
                "variant": "ModuleImport",
                "module": module,
                "alias": alias,
            }),
            ImportKind::FromImport { module, names } => json!({
                "variant": "FromImport",
                "module": module,
                "names": names,
            }),
            ImportKind::RelativeImport {
                level,
                module,
                names,
            } => json!({
                "variant": "RelativeImport",
                "level": level,
                "module": module,
                "names": names,
            }),
            ImportKind::StarImport { module } => json!({
                "variant": "StarImport",
                "module": module,
            }),
            ImportKind::Side { module } => json!({
                "variant": "Side",
                "module": module,
            }),
        }
    }

    /// Inverse of [`ImportKind::to_json`]. `names` entries are
    /// `[name, alias | null]` pairs.
    pub fn from_json(v: &serde_json::Value) -> Result<Self, String> {
        let variant = v
            .get("variant")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "import_kind: missing 'variant'".to_string())?;
        let module_of = |v: &serde_json::Value, variant: &str| -> Result<String, String> {
            v.get("module")
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .ok_or_else(|| format!("import_kind: missing 'module' for variant {variant}"))
        };
        let names_of = |v: &serde_json::Value,
                        variant: &str|
         -> Result<Vec<(String, Option<String>)>, String> {
            let names = v
                .get("names")
                .and_then(|n| n.as_array())
                .ok_or_else(|| format!("import_kind: missing 'names' for variant {variant}"))?;
            names
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let arr = item
                        .as_array()
                        .ok_or_else(|| format!("import_kind: names[{i}] is not a pair"))?;
                    let name = arr
                        .first()
                        .and_then(|n| n.as_str())
                        .ok_or_else(|| format!("import_kind: names[{i}] missing name"))?;
                    let alias = arr.get(1).and_then(|a| a.as_str());
                    Ok::<_, String>((name.to_string(), alias.map(str::to_string)))
                })
                .collect()
        };
        match variant {
            "ModuleImport" => Ok(ImportKind::ModuleImport {
                module: module_of(v, variant)?,
                alias: v.get("alias").and_then(|a| a.as_str()).map(str::to_string),
            }),
            "FromImport" => Ok(ImportKind::FromImport {
                module: module_of(v, variant)?,
                names: names_of(v, variant)?,
            }),
            "RelativeImport" => Ok(ImportKind::RelativeImport {
                level: v
                    .get("level")
                    .and_then(|l| l.as_u64())
                    .ok_or_else(|| "import_kind: RelativeImport missing 'level'".to_string())?
                    as usize,
                module: v.get("module").and_then(|m| m.as_str()).map(str::to_string),
                names: names_of(v, variant)?,
            }),
            "StarImport" => Ok(ImportKind::StarImport {
                module: module_of(v, variant)?,
            }),
            "Side" => Ok(ImportKind::Side {
                module: module_of(v, variant)?,
            }),
            other => Err(format!("import_kind: unknown variant '{other}'")),
        }
    }
}
#[cfg(test)]
mod concept_v2_helpers_tests {
    use super::*;

    #[test]
    fn language_roundtrip_matches_debug() {
        // ALL 41 variants — the Tier-2 / batch-3 additions (Cmake…OtherTen)
        // were missing from both the parser and this test, which is how a
        // `.ps1` module's `"Powershell"` language broke cold load.
        for lang in [
            Language::Python,
            Language::TypeScript,
            Language::JavaScript,
            Language::Go,
            Language::Rust,
            Language::Java,
            Language::C,
            Language::Cpp,
            Language::Ruby,
            Language::Php,
            Language::CSharp,
            Language::Kotlin,
            Language::Swift,
            Language::Scala,
            Language::Lua,
            Language::Elixir,
            Language::Zig,
            Language::R,
            Language::Bash,
            Language::Dart,
            Language::Protobuf,
            Language::Dockerfile,
            Language::Sql,
            Language::Hcl,
            Language::Cmake,
            Language::Graphql,
            Language::Erlang,
            Language::Haskell,
            Language::Nix,
            Language::Shell,
            Language::Groovy,
            Language::Perl,
            Language::SystemVerilog,
            Language::Ocaml,
            Language::Clojure,
            Language::Fsharp,
            Language::Verilog,
            Language::Julia,
            Language::Powershell,
            Language::EmacsLisp,
            Language::Objc,
            Language::OtherTen,
        ] {
            let s = lang.to_json();
            assert_eq!(s, format!("{lang:?}"));
            assert_eq!(Language::from_json(&s).unwrap(), lang);
        }
        assert!(Language::from_json("python").is_err());
    }

    #[test]
    fn parse_quality_roundtrip_matches_debug() {
        for q in [
            ParseQuality::Clean,
            ParseQuality::Partial,
            ParseQuality::Tainted,
            ParseQuality::Deferred,
        ] {
            let s = q.to_json();
            assert_eq!(s, format!("{q:?}"));
            assert_eq!(ParseQuality::from_json(&s).unwrap(), q);
        }
    }

    #[test]
    fn import_kind_roundtrip() {
        let cases = vec![
            ImportKind::ModuleImport {
                module: "os".into(),
                alias: None,
            },
            ImportKind::ModuleImport {
                module: "os.path".into(),
                alias: Some("p".into()),
            },
            ImportKind::FromImport {
                module: "pkg.alpha".into(),
                names: vec![("alpha".into(), None), ("beta".into(), Some("b".into()))],
            },
            ImportKind::RelativeImport {
                level: 1,
                module: None,
                names: vec![("Base".into(), None)],
            },
            ImportKind::RelativeImport {
                level: 2,
                module: Some("sibling".into()),
                names: vec![("x".into(), Some("y".into()))],
            },
            ImportKind::StarImport {
                module: "pkg".into(),
            },
            ImportKind::Side {
                module: "dotenv".into(),
            },
        ];
        for k in &cases {
            let v = k.to_json();
            assert!(v.get("variant").is_some());
            assert_eq!(ImportKind::from_json(&v).unwrap(), *k);
        }
    }

    #[test]
    fn import_kind_rejects_garbage() {
        assert!(ImportKind::from_json(&serde_json::json!({})).is_err());
        assert!(ImportKind::from_json(&serde_json::json!({"variant": "Bogus"})).is_err());
        assert!(ImportKind::from_json(
            &serde_json::json!({"variant": "FromImport", "module": "m"})
        )
        .is_err());
    }
}
