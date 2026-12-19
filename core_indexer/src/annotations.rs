//! Annotation + comment concepts (OKFgraph migration Phase 3).
//!
//! The deterministic markdown lint/repair boundary and the shared response
//! types remain here. Persistence, reading and history now live in
//! `crate::okf::annotations` over the OKFgraph 0.19.0 bridge; no Macrame or
//! libSQL code remains in this module.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// Concept kind for enforced-list markdown rows.
pub const ANNOTATION_KIND: &str = "annotation";
/// Concept kind for freeform markdown rows.
pub const COMMENT_KIND: &str = "comment";
/// Payload schema version, matching the commit concept's.
pub const META_VERSION: u32 = 2;

/// Parser options: tasklists (the checkbox grammar annotations enforce)
/// plus tables (comment fidelity — a table must round-trip as a table,
/// not decay into paragraph text). Everything else stays off so stored
/// bytes never gain smart punctuation, footnotes, or math the author did
/// not write.
fn parser_options() -> Options {
    Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES
}

/// A linted body: the canonical stored form plus its unchecked-item count
/// (`open` is meaningful for annotations, always 0 for comments).
#[derive(Debug)]
pub struct Linted {
    pub body: String,
    pub open: usize,
    pub repaired: bool,
}

/// What Gate 1 / Gate 2 refused, with the offending span cited.
#[derive(Debug, Clone, PartialEq)]
pub enum LintFault {
    /// An annotation block that is not a list after repair (Gate 2).
    /// `line` is 1-based into the repaired input.
    NotAList { line: usize, snippet: String },
    /// A list nested inside a list item (v1 is flat).
    NestedList { line: usize, snippet: String },
    /// Nothing storable survived repair (empty input).
    Empty,
}

impl std::fmt::Display for LintFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LintFault::NotAList { line, snippet } => write!(
                f,
                "annotation body must be a markdown list (bullets, numbered, \
                 and/or checkable items) — line {line} is not a list item: {snippet:?}"
            ),
            LintFault::NestedList { line, snippet } => write!(
                f,
                "annotation lists are flat in v1 (nesting deferred) — \
                 line {line} nests a list: {snippet:?}"
            ),
            LintFault::Empty => write!(f, "nothing storable: the body is empty"),
        }
    }
}

/// Parse `raw` markdown, repair deterministic defects, and return the
/// canonical stored form (Gate 1). `kind` selects Gate 2 (annotations).
///
/// Repair-then-store is the generous direction: trailing whitespace, tabs
/// outside fenced code, unclosed fences, list-marker spacing, and missing
/// blank lines before fenced blocks, ATX headings, and ordered lists after
/// text all have one deterministic fix, and the fixed form is what every
/// read sees. Refusal is the last resort: only the list grammar (Gate 2)
/// or an empty body refuses, because the parser itself is total — there
/// is no input it cannot read, only shapes annotations cannot store.
pub fn lint(kind: &str, raw: &str) -> Result<Linted, LintFault> {
    let (repaired_text, repaired) = repair(raw);
    if repaired_text.trim().is_empty() {
        return Err(LintFault::Empty);
    }
    let events: Vec<(Event<'_>, std::ops::Range<usize>)> =
        Parser::new_ext(&repaired_text, parser_options())
            .into_offset_iter()
            .collect();
    let analysis = analyze(&events, &repaired_text);
    if kind == ANNOTATION_KIND {
        if let Some(offense) = analysis.offense {
            return Err(offense);
        }
    }
    Ok(Linted {
        body: render_canonical(&events),
        open: if kind == ANNOTATION_KIND {
            analysis.unchecked
        } else {
            0
        },
        repaired,
    })
}

struct Analysis {
    offense: Option<LintFault>,
    unchecked: usize,
}

/// One pass over the parsed events: Gate 2 grammar (annotations) plus the
/// unchecked task-item count. `source` is the repaired input the offsets
/// point into.
fn analyze(events: &[(Event<'_>, std::ops::Range<usize>)], source: &str) -> Analysis {
    let mut depth: usize = 0;
    let mut item_depth: usize = 0;
    let mut offense: Option<LintFault> = None;
    let mut unchecked = 0usize;
    for (event, span) in events {
        match event {
            Event::Start(tag) => {
                let is_block = matches!(
                    tag,
                    Tag::Paragraph
                        | Tag::Heading { .. }
                        | Tag::CodeBlock(_)
                        | Tag::List(_)
                        | Tag::Item
                        | Tag::BlockQuote(_)
                        | Tag::HtmlBlock
                        | Tag::Table(_)
                        | Tag::TableHead
                        | Tag::FootnoteDefinition(_)
                );
                if depth == 0 && is_block && !matches!(tag, Tag::List(_)) && offense.is_none() {
                    offense = Some(LintFault::NotAList {
                        line: line_of(source, span.start),
                        snippet: snippet_of(source, span.start),
                    });
                }
                // Only a List inside an Item nests: a quoted list sits
                // under its BlockQuote, not under an item.
                if item_depth > 0 && matches!(tag, Tag::List(_)) && offense.is_none() {
                    offense = Some(LintFault::NestedList {
                        line: line_of(source, span.start),
                        snippet: snippet_of(source, span.start),
                    });
                }
                if is_block {
                    depth += 1;
                }
                if matches!(tag, Tag::Item) {
                    item_depth += 1;
                }
            }
            Event::End(end) => {
                if matches!(end, TagEnd::Item) {
                    item_depth = item_depth.saturating_sub(1);
                }
                // Block tags balance their Starts exactly; inline ends
                // (Emphasis, Link, …) never touched `depth`.
                if matches!(
                    end,
                    TagEnd::Paragraph
                        | TagEnd::Heading(_)
                        | TagEnd::CodeBlock
                        | TagEnd::List(_)
                        | TagEnd::Item
                        | TagEnd::BlockQuote(_)
                        | TagEnd::HtmlBlock
                        | TagEnd::Table
                        | TagEnd::TableHead
                        | TagEnd::FootnoteDefinition
                ) {
                    depth = depth.saturating_sub(1);
                }
            }
            Event::TaskListMarker(checked) => {
                unchecked += usize::from(!checked);
            }
            _ => {}
        }
    }
    Analysis { offense, unchecked }
}

fn line_of(source: &str, offset: usize) -> usize {
    source[..offset.min(source.len())].matches('\n').count() + 1
}

fn snippet_of(source: &str, offset: usize) -> String {
    let start = source[..offset.min(source.len())]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let end = source[start..]
        .find('\n')
        .map(|i| start + i)
        .unwrap_or(source.len());
    let line: String = source[start..end].chars().take(80).collect();
    line.trim().to_string()
}

// ── Gate 1: line repairs ────────────────────────────────────────────────

/// Gate 1 repairs on lines. Returns the repaired text plus whether any
/// repair fired. Fenced code blocks are opaque to every rule except
/// trailing-whitespace stripping and fence closure.
fn repair(raw: &str) -> (String, bool) {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut fired = normalized != raw;
    // A terminal newline terminates the last line; it is not a blank
    // line of its own (without this, closing an unclosed fence appends
    // after a phantom blank line that was never authored).
    let stripped = normalized.strip_suffix('\n').unwrap_or(&normalized);
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in stripped.split('\n') {
        if let Some((ch, run)) = fence {
            let trimmed = line.trim_end();
            if trimmed != line {
                fired = true;
            }
            if is_fence_close(trimmed, ch, run) {
                fence = None;
            }
            out.push(trimmed.to_string());
            continue;
        }
        if let Some((ch, run)) = fence_open(line) {
            let trimmed = line.trim_end();
            if trimmed != line {
                fired = true;
            }
            fence = Some((ch, run));
            out.push(trimmed.to_string());
            continue;
        }
        let mut text = line.trim_end().to_string();
        if text != line {
            fired = true;
        }
        if text.contains('\t') {
            text = expand_tabs(&text);
            fired = true;
        }
        let marked = canonical_marker(&text);
        if marked != text {
            fired = true;
            text = marked;
        }
        out.push(text);
    }
    if let Some((ch, run)) = fence {
        // Unclosed fence: append the matching closer rather than refuse.
        out.push(ch.to_string().repeat(run));
        fired = true;
    }
    // Blank-line insertion: fenced blocks, ATX headings, and ordered
    // lists after running text each parse differently without one, so a
    // missing separator has exactly one deterministic fix. The pass
    // tracks fence state so an appended closer never earns a separator
    // of its own (it is not an opener).
    let mut final_lines: Vec<String> = Vec::with_capacity(out.len());
    let mut open_fence: Option<(char, usize)> = None;
    for line in &out {
        if let Some((ch, run)) = open_fence {
            if is_fence_close(line.trim_end(), ch, run) {
                open_fence = None;
            }
            final_lines.push(line.clone());
            continue;
        }
        if let Some((ch, run)) = fence_open(line) {
            open_fence = Some((ch, run));
            let prev_blank = final_lines
                .last()
                .is_none_or(|p: &String| p.trim().is_empty());
            if !prev_blank && !final_lines.is_empty() {
                final_lines.push(String::new());
                fired = true;
            }
            final_lines.push(line.clone());
            continue;
        }
        let prev_blank = final_lines
            .last()
            .is_none_or(|p: &String| p.trim().is_empty());
        let needs_sep = !prev_blank
            && !final_lines.is_empty()
            && (is_atx_heading(line)
                || (is_ordered_item(line) && !is_list_item(final_lines.last().unwrap())));
        if needs_sep {
            final_lines.push(String::new());
            fired = true;
        }
        final_lines.push(line.clone());
    }
    (final_lines.join("\n"), fired)
}

fn is_fence_close(line: &str, ch: char, run: usize) -> bool {
    let stripped = line.trim_start();
    if !stripped.starts_with(ch) {
        return false;
    }
    let count = stripped.chars().take_while(|&c| c == ch).count();
    count >= run && stripped[count..].trim().is_empty()
}

fn fence_open(line: &str) -> Option<(char, usize)> {
    let spaces = line.chars().take_while(|&c| c == ' ').count();
    if spaces > 3 {
        return None;
    }
    let stripped = &line[spaces..];
    for ch in ['`', '~'] {
        if stripped.starts_with(ch) {
            let run = stripped.chars().take_while(|&c| c == ch).count();
            if run >= 3 {
                return Some((ch, run));
            }
        }
    }
    None
}

fn is_atx_heading(line: &str) -> bool {
    let t = line.trim_start();
    let hashes = t.chars().take_while(|&c| c == '#').count();
    (1..=6).contains(&hashes) && t[hashes..].starts_with(' ')
}

fn is_list_item(line: &str) -> bool {
    is_bullet_item(line) || is_ordered_item(line)
}

fn is_bullet_item(line: &str) -> bool {
    if !indent_ok(line) {
        return false;
    }
    let t = line.trim_start();
    t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ")
}

fn is_ordered_item(line: &str) -> bool {
    if !indent_ok(line) {
        return false;
    }
    let t = line.trim_start();
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && matches!(t[digits..].chars().next(), Some('.' | ')'))
}

fn indent_ok(line: &str) -> bool {
    line.chars().take_while(|&c| c == ' ').count() <= 3
}

fn expand_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut col = 0usize;
    for c in line.chars() {
        if c == '\t' {
            let spaces = 4 - (col % 4);
            out.push_str(&" ".repeat(spaces));
            col += spaces;
        } else {
            out.push(c);
            col += 1;
        }
    }
    out
}

/// Canonicalize a list-item marker: `*`/`+` become `-`, `)` becomes `.`,
/// and a missing space after the marker is inserted. Anything else
/// passes through untouched.
fn canonical_marker(line: &str) -> String {
    let indent_len = line.chars().take_while(|&c| c == ' ').count();
    if indent_len > 3 {
        return line.to_string();
    }
    let (indent, rest) = line.split_at(indent_len);
    let mut chars = rest.chars();
    match chars.next() {
        Some(m) if m == '*' || m == '+' || m == '-' => {
            let tail: String = chars.collect();
            let spaced = if tail.starts_with(' ') {
                tail
            } else {
                format!(" {tail}")
            };
            format!("{indent}-{spaced}")
        }
        Some(_) if rest.starts_with(|c: char| c.is_ascii_digit()) => {
            // `rest` starts with the digit just consumed: find the run
            // end, then demand the delimiter. (A `take_while` chain
            // would swallow the delimiter — the failing element is
            // consumed, not peeked.)
            let num_end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let (digits, tail) = rest.split_at(num_end);
            match tail.strip_prefix(['.', ')']) {
                Some(body) => {
                    let body = body.strip_prefix(' ').unwrap_or(body);
                    format!("{indent}{digits}. {body}")
                }
                None => line.to_string(),
            }
        }
        _ => line.to_string(),
    }
}

// ── Canonical rendering ───────────────────────────────────────────────

/// Render parsed events back to the one canonical markdown shape.
/// Deterministic by construction: the same events always render the same
/// bytes, and rendering is a fixpoint (linting stored output returns it
/// byte-identical — pinned by `canonical_is_a_fixpoint`).
fn render_canonical(events: &[(Event<'_>, std::ops::Range<usize>)]) -> String {
    let mut r = Renderer::new();
    for (event, _) in events {
        r.event(event);
    }
    r.finish()
}

struct TableState {
    rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    current_cell: Option<String>,
    header_done: bool,
}

struct Renderer {
    out: String,
    /// Pending list-item marker (set at Item start, consumed by content).
    item_marker: Option<String>,
    ordered_next: Vec<Option<u64>>,
    /// Destinations for open links/images (Start pushed, End pops).
    link_stack: Vec<(String, Option<String>)>,
    pending_heading: Option<u8>,
    blockquote_depth: usize,
    in_item: bool,
    in_code: bool,
    table: Option<TableState>,
    line_start: bool,
}

impl Renderer {
    fn new() -> Self {
        Renderer {
            out: String::new(),
            item_marker: None,
            ordered_next: Vec::new(),
            link_stack: Vec::new(),
            pending_heading: None,
            blockquote_depth: 0,
            in_item: false,
            in_code: false,
            table: None,
            line_start: true,
        }
    }

    /// Push raw text, splitting embedded newlines into fresh lines so
    /// `line_start` stays honest (code literals carry their own `\n`).
    /// `escape` applies line-start escaping (off inside code and cells).
    fn push(&mut self, s: &str, escape: bool) {
        let mut first = true;
        for chunk in s.split('\n') {
            if !first {
                self.newline();
            }
            first = false;
            if chunk.is_empty() {
                continue;
            }
            if self.line_start {
                if let Some(table) = self.table.as_mut() {
                    if let Some(cell) = table.current_cell.as_mut() {
                        if !cell.is_empty() {
                            cell.push(' ');
                        }
                        cell.push_str(&chunk.replace('|', "\\|"));
                        continue;
                    }
                }
                for _ in 0..self.blockquote_depth {
                    self.out.push_str("> ");
                }
                if let Some(marker) = self.item_marker.take() {
                    self.out.push_str(&marker);
                }
            }
            if escape && self.line_start && needs_escape(chunk) {
                self.out.push('\\');
            }
            self.out.push_str(chunk);
            self.line_start = false;
        }
    }

    fn text(&mut self, s: &str) {
        let escape = !self.in_code;
        self.push(s, escape);
    }

    fn newline(&mut self) {
        self.out.push('\n');
        self.line_start = true;
    }

    fn fresh_line(&mut self) {
        if !self.line_start {
            self.newline();
        }
    }

    fn blank_sep(&mut self) {
        if self.out.is_empty() {
            return;
        }
        while self.out.ends_with('\n') {
            self.out.pop();
        }
        self.out.push_str("\n\n");
        self.line_start = true;
    }

    fn event(&mut self, event: &Event<'_>) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    if !self.in_item {
                        self.blank_sep();
                    }
                }
                Tag::Heading { level, .. } => {
                    self.blank_sep();
                    self.pending_heading = Some(*level as u8);
                }
                Tag::CodeBlock(kind) => {
                    self.blank_sep();
                    let info = match kind {
                        CodeBlockKind::Fenced(info) => info.trim().to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    // A literal containing a backtick run needs a longer
                    // fence; the run length is unknowable before the
                    // literal arrives, so emit the opener and fix it up
                    // at close (see End(CodeBlock)).
                    self.push(&format!("```{info}"), false);
                    let _ = info;
                    self.newline();
                    self.in_code = true;
                }
                Tag::List(start) => {
                    if !self.in_item {
                        self.blank_sep();
                    } else {
                        self.fresh_line();
                    }
                    self.ordered_next.push(*start);
                }
                Tag::Item => {
                    self.fresh_line();
                    self.in_item = true;
                    let n = self.ordered_next.last().copied().flatten();
                    self.item_marker = Some(match n {
                        Some(next) => {
                            let m = format!("{next}. ");
                            if let Some(slot) = self.ordered_next.last_mut() {
                                *slot = Some(next + 1);
                            }
                            m
                        }
                        None => "- ".to_string(),
                    });
                }
                Tag::BlockQuote(_) => {
                    self.blank_sep();
                    self.blockquote_depth += 1;
                }
                Tag::Emphasis => self.text("*"),
                Tag::Strong => self.text("**"),
                Tag::Strikethrough => self.text("~~"),
                Tag::Link {
                    dest_url, title, ..
                } => {
                    self.link_stack.push((
                        dest_url.to_string(),
                        if title.is_empty() {
                            None
                        } else {
                            Some(title.to_string())
                        },
                    ));
                    self.text("[");
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    self.link_stack.push((
                        dest_url.to_string(),
                        if title.is_empty() {
                            None
                        } else {
                            Some(title.to_string())
                        },
                    ));
                    self.text("![");
                }
                Tag::Table(_) => {
                    self.blank_sep();
                    self.table = Some(TableState {
                        rows: Vec::new(),
                        current_row: Vec::new(),
                        current_cell: None,
                        header_done: false,
                    });
                }
                Tag::TableHead | Tag::TableRow => {
                    if let Some(table) = self.table.as_mut() {
                        table.current_row = Vec::new();
                    }
                }
                Tag::TableCell => {
                    if let Some(table) = self.table.as_mut() {
                        table.current_cell = Some(String::new());
                    }
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph => {
                    self.fresh_line();
                }
                TagEnd::Heading(_) => {
                    self.pending_heading = None;
                    self.fresh_line();
                }
                TagEnd::CodeBlock => {
                    self.in_code = false;
                    self.fresh_line();
                    // Widen the fence when the literal outgrew it: the
                    // opener sits at the last ``` line before this close.
                    self.widen_fence();
                    self.push("```", false);
                    self.newline();
                }
                TagEnd::List(_) => {
                    self.ordered_next.pop();
                    self.fresh_line();
                }
                TagEnd::Item => {
                    self.fresh_line();
                    self.in_item = false;
                }
                TagEnd::BlockQuote(_) => {
                    self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
                    self.fresh_line();
                }
                TagEnd::Emphasis => self.text("*"),
                TagEnd::Strong => self.text("**"),
                TagEnd::Strikethrough => self.text("~~"),
                TagEnd::Link => {
                    self.text("]");
                    if let Some((dest, title)) = self.link_stack.pop() {
                        match title {
                            Some(t) => self.push(&format!("({dest} \"{t}\")"), false),
                            None => self.push(&format!("({dest})"), false),
                        }
                    }
                }
                TagEnd::Image => {
                    self.text("]");
                    if let Some((dest, title)) = self.link_stack.pop() {
                        match title {
                            Some(t) => self.push(&format!("({dest} \"{t}\")"), false),
                            None => self.push(&format!("({dest})"), false),
                        }
                    }
                }
                TagEnd::Table => {
                    self.emit_table();
                    self.table = None;
                    self.fresh_line();
                }
                TagEnd::TableHead | TagEnd::TableRow => {
                    if let Some(table) = self.table.as_mut() {
                        if !table.current_row.is_empty() || !table.header_done {
                            table.rows.push(std::mem::take(&mut table.current_row));
                        }
                        if matches!(end, TagEnd::TableHead) {
                            table.header_done = true;
                        }
                    }
                }
                TagEnd::TableCell => {
                    if let Some(table) = self.table.as_mut() {
                        if let Some(cell) = table.current_cell.take() {
                            table.current_row.push(cell);
                        }
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if let Some(level) = self.pending_heading.take() {
                    self.push(&format!("{} ", "#".repeat(level as usize)), false);
                }
                self.text(text);
            }
            Event::Code(code) => {
                self.text("`");
                self.text(&code.replace('`', "\\`"));
                self.text("`");
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                self.text(html);
            }
            Event::SoftBreak => {
                self.newline();
            }
            Event::HardBreak => {
                self.text("\\");
                self.newline();
            }
            Event::Rule => {
                self.blank_sep();
                self.text("---");
                self.newline();
            }
            Event::TaskListMarker(checked) => {
                // The marker refines the pending item bullet the Item
                // start left behind: `- ` becomes `- [ ] ` / `- [x] `.
                // Ordered markers never occur (task items are bullets).
                self.item_marker = self.item_marker.take().map(|_| {
                    if *checked {
                        "- [x] ".to_string()
                    } else {
                        "- [ ] ".to_string()
                    }
                });
            }
            _ => {}
        }
    }

    /// Emit buffered table rows in GFM shape (header, delimiter, body).
    /// A missing head still renders: the first row doubles as header.
    fn emit_table(&mut self) {
        let rows: Vec<Vec<String>> = match self.table.as_mut() {
            Some(table) => std::mem::take(&mut table.rows),
            None => return,
        };
        if rows.is_empty() {
            return;
        }
        let width = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        for (i, row) in rows.iter().enumerate() {
            let mut cells = row.clone();
            cells.resize(width, String::new());
            self.push(&format!("| {} |", cells.join(" | ")), false);
            self.newline();
            if i == 0 {
                self.push(&format!("|{}|", vec![" --- "; width].join("|")), false);
                self.newline();
            }
        }
    }

    /// Lengthen the most recent fence opener to outgrow the literal's
    /// longest backtick run (canonical fences always fit).
    fn widen_fence(&mut self) {
        let Some(open_pos) = self.out.rfind("```") else {
            return;
        };
        let after = &self.out[open_pos..];
        let opener_run = after.chars().take_while(|&c| c == '`').count();
        let literal = &after[opener_run..];
        let mut longest = 0usize;
        let mut run = 0usize;
        for c in literal.chars() {
            if c == '`' {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
        }
        if longest >= opener_run {
            let wider = "`".repeat(longest + 1);
            self.out
                .replace_range(open_pos..open_pos + opener_run, &wider);
        }
    }

    fn finish(mut self) -> String {
        while self.out.ends_with('\n') {
            self.out.pop();
        }
        self.out.push('\n');
        self.out
    }
}

fn needs_escape(chunk: &str) -> bool {
    if chunk.starts_with('\\') || chunk.starts_with('#') || chunk.starts_with('>') {
        return true;
    }
    if chunk.starts_with("- ") || chunk.starts_with("* ") || chunk.starts_with("+ ") {
        return true;
    }
    let digits = chunk.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let after = &chunk[digits..];
        if after.starts_with(". ") || after.starts_with(") ") {
            return true;
        }
    }
    // `[text]` at line start would re-parse as a shortcut reference link
    // (or nothing, dropping the brackets on some renderers); the
    // backslash keeps stored bytes literal.
    chunk.starts_with('[')
}

/// What the write boundary refused, distinct from lint faults.
#[derive(Debug, Clone, PartialEq)]
pub enum AnnError {
    /// `about` is empty, carries a newline, or names an annotation/comment
    /// (nesting is flat-deferred in v1).
    InvalidAbout(String),
    /// The id is not an `{annotation,comment}:{about}:{n}` shape.
    InvalidId(String),
    /// No live-or-retired row holds this id.
    NotFound(String),
    /// The id names a live-or-retired row of another kind. This is the
    /// guard that keeps user writes off code concepts: only annotation
    /// and comment rows are revisable or retirable.
    WrongKind { id: String, kind: String },
    /// Revising a retired row (retire-first: history stays readable, the
    /// row itself is closed — create a new annotation instead).
    AlreadyRetired(String),
    /// A lint fault (Gate 1 empty / Gate 2 grammar).
    Lint(LintFault),
    /// P8: an export document that cannot be imported as written — a
    /// foreign format, an id that disagrees with its payload, or a chain
    /// whose starts do not ascend. The message carries the detail.
    Import(String),
    /// The ledger refused (I/O, schema, trigger).
    Store(String),
}

impl std::fmt::Display for AnnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnnError::InvalidAbout(a) => write!(
                f,
                "cannot annotate {a:?}: about must be a non-empty concept id, \
                 never another annotation or comment (v1 is flat)"
            ),
            AnnError::InvalidId(id) => write!(
                f,
                "not an annotation or comment id ({id:?}): \
                 expected annotation:{{about}}:{{n}} or comment:{{about}}:{{n}}"
            ),
            AnnError::NotFound(id) => write!(f, "no annotation or comment row {id:?}"),
            AnnError::WrongKind { id, kind } => write!(
                f,
                "{id:?} is a {kind} concept, not an annotation or comment: \
                 user writes never touch code rows"
            ),
            AnnError::AlreadyRetired(id) => write!(
                f,
                "{id:?} is retired: annotate anew rather than revising a closed row"
            ),
            AnnError::Lint(fault) => write!(f, "{fault}"),
            AnnError::Import(e) => write!(f, "annotation export refused: {e}"),
            AnnError::Store(e) => write!(f, "store error: {e}"),
        }
    }
}

impl From<LintFault> for AnnError {
    fn from(f: LintFault) -> Self {
        AnnError::Lint(f)
    }
}

/// What `create` minted (shared response shape).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Created {
    pub id: String,
    pub about: String,
    pub n: u64,
    pub body: String,
    pub open: usize,
    pub repaired: bool,
}

/// What `revise` did (shared response shape).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Revised {
    pub id: String,
    pub revised: bool,
    pub repaired: bool,
    pub open: usize,
}

/// One stored version of one annotation/comment row.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AnnVersion {
    pub id: String,
    pub n: u64,
    pub body: String,
    pub open: usize,
    pub valid_from: String,
    pub valid_to: String,
    pub retired: bool,
    pub current: bool,
    /// Set only when this row was reached through a rename link (P5b.7):
    /// `{from, to, commit, similarity}` — the hop that led here from the
    /// target the caller asked about. Absent on a direct target, so the
    /// shape of every pre-phase response is unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_rename: Option<serde_json::Value>,
}

/// One unchecked task item read from a live annotation body.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OpenItem {
    pub id: String,
    pub about: String,
    pub n: u64,
    /// 1-based line in the stored body — the coordinate a revise names.
    pub line: usize,
    pub text: String,
}

/// One live note row, as the search join hands it back.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Note {
    pub id: String,
    pub kind: String,
    pub about: String,
    pub n: u64,
    pub body: String,
    pub open: usize,
    pub valid_from: String,
}

/// The export document's name. An import refuses a name it does not know
/// — a future format bump is a new constant, never a guess about what an
/// old file meant.
pub const EXPORT_FORMAT: &str = "coderadar.annotations.v1";

/// One stored version, in chain order.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExportedVersion {
    pub body: String,
    pub valid_from: String,
    pub valid_to: String,
    #[serde(default)]
    pub retired: bool,
}

/// One row's whole identity: the id that keys every read (A-11 keeps it
/// stable across renames), the parsed halves, the mint lineage when one
/// names the row, and every version.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExportedRow {
    pub id: String,
    pub kind: String,
    pub about: String,
    pub n: u64,
    #[serde(default)]
    pub branch: String,
    pub versions: Vec<ExportedVersion>,
}

/// The document `export_all` writes and `import_all` reads.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExportFile {
    pub format: String,
    #[serde(default)]
    pub exported_at: String,
    pub rows: Vec<ExportedRow>,
}

/// What `import_all` did.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportReport {
    /// Rows named by the document.
    pub rows: usize,
    /// Versions named by the document.
    pub versions: usize,
    /// Rows written (rows minus skipped conflicts).
    pub imported: usize,
    /// Ids that already existed, skipped under `on_conflict="skip"`.
    pub skipped: Vec<String>,
    /// Rows whose chain the store was asked to read back and matched.
    pub verified: usize,
}

/// Split `annotation:{about}:{n}` / `comment:{about}:{n}` into
/// `(kind, about, n)`. The about half may itself contain colons
/// (`branch:main:content:a.py`, `commit:{sha}`), so the split is on the
/// LAST colon and the tail must be numeric.
pub fn split_id(id: &str) -> Option<(&str, &str, u64)> {
    let (kind, rest) = id
        .strip_prefix("annotation:")
        .map(|rest| (ANNOTATION_KIND, rest))
        .or_else(|| id.strip_prefix("comment:").map(|rest| (COMMENT_KIND, rest)))?;
    let (about, tail) = rest.rsplit_once(':')?;
    if about.is_empty() {
        return None;
    }
    Some((kind, about, tail.parse::<u64>().ok()?))
}
