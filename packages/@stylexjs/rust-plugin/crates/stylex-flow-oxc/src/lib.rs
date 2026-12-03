//! Converts the AST of Flow's parser (`flow_parser`) into oxc's AST.
//!
//! The StyleX compiler reads Flow by blanking its Flow-only syntax to spaces
//! (`stylex_frontend_oxc::flow`) and parsing that copy with oxc. This crate
//! builds the same oxc [`Program`] straight from the AST Flow's parser already
//! made, so the second parse goes away.
//!
//! The contract is exact: the program equals the one oxc parses from the
//! blanked copy, node for node, span for span (node ids aside, which only
//! have to be unique). Spans index the blanked copy, which has the original's
//! offsets. Everything after the parse (early errors, binding, restoring Flow
//! types as opaque nodes, emission) is unchanged.
//!
//! A construct the converter does not handle returns [`Unsupported`]; the
//! caller then parses the blanked copy with oxc as before.

use std::cell::Cell;

use flow_parser::ast;
use flow_parser::loc::Loc;
use oxc_allocator::{Allocator, Box as ArenaBox, GetAllocator, Vec as ArenaVec};
use oxc_ast::ast::*;
use oxc_ast::builder::{AstBuild, GetAstBuilder};
use oxc_span::Span;
use oxc_str::Ident;
use oxc_syntax::node::NodeId;

mod expr;
mod func;
mod jsx;
mod module;
mod pat;
mod stmt;
mod subparse;

/// A construct the converter does not handle: what, and where (a byte offset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported {
  pub what: &'static str,
  pub at: u32,
}

impl std::fmt::Display for Unsupported {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{} at {}", self.what, self.at)
  }
}

pub(crate) type R<T> = Result<T, Unsupported>;

/// What the converter reads besides Flow's AST.
pub struct Input<'a, 'f> {
  /// The rewritten copy oxc would parse: Flow-only syntax replaced by spaces
  /// (and `hook` by `function`, the one length-changing rewrite; see
  /// `edits`). The program's `source_text` and the strings it borrows come
  /// from it.
  pub text: &'a str,
  /// Byte offsets of line starts, with Flow's line breaks (`\n`, `\r\n`,
  /// `\r`, U+2028, U+2029). Flow locations are line and byte column.
  pub line_starts: &'f [u32],
  /// The comments oxc sees, sorted: start, end, as offsets in the original
  /// text.
  pub comments: &'f [(u32, u32)],
  /// The length-changing rewrites (`hook` to `function`), sorted: start in
  /// `text`, length there, start in the original, length there. Original
  /// offsets after one shift by the difference.
  pub edits: &'f [(u32, u32, u32, u32)],
  /// `match` expressions and statements, as original ranges: start, end,
  /// whether a statement (see `subparse`).
  pub matches: &'f [(u32, u32, bool)],
  /// The `;`s the rewrite wrote, as sorted original offsets. One inside a
  /// node's location (after a cast) is not part of the node, but ends the
  /// statement around it.
  pub written: &'f [u32],
  /// The source type oxc would parse with. `Unambiguous` resolves as oxc
  /// does: a module when the program has `import` or `export`.
  pub source_type: oxc_span::SourceType,
}

/// Words oxc never takes as a name in module code (keywords, strict-mode
/// reserved words, and `eval`/`arguments` as bindings are left to it too).
fn is_reserved_word(name: &str) -> bool {
  matches!(
    name,
    "break"
      | "case"
      | "catch"
      | "class"
      | "const"
      | "continue"
      | "debugger"
      | "default"
      | "delete"
      | "do"
      | "else"
      | "enum"
      | "export"
      | "extends"
      | "false"
      | "finally"
      | "for"
      | "function"
      | "if"
      | "import"
      | "in"
      | "instanceof"
      | "new"
      | "null"
      | "return"
      | "super"
      | "switch"
      | "this"
      | "throw"
      | "true"
      | "try"
      | "typeof"
      | "var"
      | "void"
      | "while"
      | "with"
      | "implements"
      | "interface"
      | "let"
      | "package"
      | "private"
      | "protected"
      | "public"
      | "static"
      | "yield"
  )
}

/// Converts `program` (Flow's parse of the original text) into the oxc
/// program oxc parses from `input.text`.
pub fn convert<'a>(
  allocator: &'a Allocator,
  program: &ast::Program<Loc, Loc>,
  input: &Input<'a, '_>,
) -> Result<Program<'a>, Unsupported> {
  // Original offsets past each rewrite move by its growth.
  let mut shifts = Vec::with_capacity(input.edits.len());
  let mut delta: i64 = 0;
  for &(_, new_len, old_start, old_len) in input.edits {
    delta += i64::from(new_len) - i64::from(old_len);
    shifts.push((old_start + old_len, delta));
  }
  let mut cx = Cx {
    b: Builder {
      allocator,
      next: Cell::new(1),
    },
    text: input.text,
    bytes: input.text.as_bytes(),
    lines: input.line_starts,
    comments: std::borrow::Cow::Borrowed(input.comments),
    shifts,
    written: Vec::new(),
    matches: std::cell::RefCell::new(Vec::new()),
    fn_depth: Cell::new(0),
    in_async: Cell::new(false),
    regular_depth: Cell::new(0),
    class_init: Cell::new(false),
    module: Cell::new(input.source_type.is_module()),
    refused: Cell::new(None),
  };
  if !cx.shifts.is_empty() {
    let mapped: Vec<(u32, u32)> = input
      .comments
      .iter()
      .map(|&(start, end)| (cx.shift(start), cx.shift(end)))
      .collect();
    cx.comments = std::borrow::Cow::Owned(mapped);
  }
  cx.written = input.written.iter().map(|&at| cx.shift(at)).collect();
  if !input.matches.is_empty() {
    let ranges = input
      .matches
      .iter()
      .map(|&(start, end, statement)| (cx.shift(start), cx.shift(end), statement))
      .collect();
    let parsed = subparse::parse(allocator, input.text, ranges, input.source_type)?;
    *cx.matches.borrow_mut() = parsed;
    // The parse numbered its nodes from 1; the converter's follow, far above.
    cx.b.next.set(1 << 26);
  }
  cx.program(program, input.source_type)
}

/// Assigns node ids in construction order, from 1 (as oxc's parser does).
pub(crate) struct Builder<'a> {
  allocator: &'a Allocator,
  next: Cell<usize>,
}

impl<'a> AstBuild<'a> for Builder<'a> {
  #[inline]
  fn node_id(&self) -> NodeId {
    let index = self.next.get();
    self.next.set(index + 1);
    NodeId::new(index)
  }
}

impl<'a> GetAstBuilder<'a> for Builder<'a> {
  type Builder = Self;

  #[inline]
  fn builder(&self) -> &Self {
    self
  }
}

impl<'a> GetAllocator<'a> for Builder<'a> {
  #[inline]
  fn allocator(&self) -> &'a Allocator {
    self.allocator
  }
}

pub(crate) struct Cx<'a, 'f> {
  pub(crate) b: Builder<'a>,
  pub(crate) text: &'a str,
  pub(crate) bytes: &'a [u8],
  lines: &'f [u32],
  comments: std::borrow::Cow<'f, [(u32, u32)]>,
  /// Where length-changing rewrites end in the original, and the total
  /// growth up to there.
  shifts: Vec<(u32, i64)>,
  /// `Input::written`, in text offsets.
  written: Vec<u32>,
  /// The outermost `match`es, parsed (`subparse`): text range and node.
  matches: std::cell::RefCell<Vec<(u32, u32, Option<subparse::Parsed<'a>>)>>,
  /// Functions open around the node being converted, and whether the
  /// innermost is async (for `match`).
  pub(crate) fn_depth: Cell<u32>,
  pub(crate) in_async: Cell<bool>,
  /// Inside a class field initializer or static block (and no function in it).
  pub(crate) class_init: Cell<bool>,
  /// Non-arrow functions open (for `new.target`).
  pub(crate) regular_depth: Cell<u32>,
  /// Whether the source type is a module (not a script or unambiguous).
  pub(crate) module: Cell<bool>,
  /// A reason found on the way not to convert the file.
  refused: Cell<Option<Unsupported>>,
}

/// The byte length of the JavaScript whitespace or line terminator `bytes`
/// starts with, 0 if it starts with something else.
pub(crate) fn js_space_len(bytes: &[u8]) -> u32 {
  let Some(&first) = bytes.first() else {
    return 0;
  };
  if first < 0x80 {
    return u32::from(matches!(first, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C));
  }
  let len = match first {
    0xC0..=0xDF => 2,
    0xE0..=0xEF => 3,
    _ => return 0,
  };
  let Some(c) = bytes
    .get(..len)
    .and_then(|b| std::str::from_utf8(b).ok())
    .and_then(|s| s.chars().next())
  else {
    return 0;
  };
  let space = matches!(
    c,
    '\u{A0}' | '\u{FEFF}' | '\u{1680}' | '\u{2000}'
      ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
  );
  if space { len as u32 } else { 0 }
}

/// Stops before the stack runs out (Flow's parser's guard: it unwinds, and
/// the caller treats that as input too deep).
#[inline]
pub(crate) fn depth_check() -> R<()> {
  flow_parser::depth::check();
  Ok(())
}

/// An ASCII space or line break, or a byte of a non-ASCII character (which
/// may be whitespace): the bytes `span` checks before trimming.
#[inline]
fn is_space_byte(byte: u8) -> bool {
  matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) || byte >= 0x80
}

pub(crate) fn unsupported<T>(what: &'static str, at: u32) -> R<T> {
  Err(Unsupported { what, at })
}

impl<'a> Cx<'a, '_> {
  #[inline]
  pub(crate) fn alloc<T>(&self, value: T) -> ArenaBox<'a, T> {
    ArenaBox::new_in(value, &self.b)
  }

  #[inline]
  pub(crate) fn vec<T>(&self) -> ArenaVec<'a, T> {
    ArenaVec::new_in(&self.b)
  }

  #[inline]
  pub(crate) fn vec_with<T>(&self, capacity: usize) -> ArenaVec<'a, T> {
    ArenaVec::with_capacity_in(capacity, &self.b)
  }

  /// The byte offset of a Flow position (1-based line, byte column).
  #[inline]
  pub(crate) fn off(&self, pos: &flow_parser::loc::Position) -> u32 {
    if pos.line <= 0 {
      return 0;
    }
    let original =
      self.lines.get(pos.line as usize - 1).copied().unwrap_or(0) + pos.column.max(0) as u32;
    self.shift(original)
  }

  /// The offset in the text of an original offset.
  #[inline]
  fn shift(&self, original: u32) -> u32 {
    if self.shifts.is_empty() {
      return original;
    }
    let index = self.shifts.partition_point(|&(end, _)| end <= original);
    match index.checked_sub(1) {
      Some(i) => (i64::from(original) + self.shifts[i].1) as u32,
      None => original,
    }
  }

  #[inline]
  pub(crate) fn start(&self, loc: &Loc) -> u32 {
    self.off(&loc.start)
  }

  #[inline]
  pub(crate) fn end(&self, loc: &Loc) -> u32 {
    self.off(&loc.end)
  }

  /// A location's span, trimmed to its first and last significant byte in
  /// the blanked text (blanked syntax and trivia at either end fall outside,
  /// as they fall outside oxc's span).
  #[inline]
  pub(crate) fn span(&self, loc: &Loc) -> Span {
    let (start, end) = (self.start(loc), self.end(loc));
    // Locations start and end at tokens; only blanked syntax at an edge
    // (an annotation, type arguments) leaves a space there to trim.
    if start < end
      && !is_space_byte(self.byte(start))
      && !is_space_byte(self.byte(end - 1))
      && !self.is_written(end - 1)
    {
      return Span::new(start, end);
    }
    self.trim(start, end)
  }

  pub(crate) fn trim(&self, start: u32, end: u32) -> Span {
    let s = self.next_sig(start, end).unwrap_or(start);
    let mut e = match self.prev_sig(end) {
      Some(last) if last >= s => last + 1,
      _ => end.max(s),
    };
    // A `;` written after a cast at the end is not the node's.
    while e > s && self.is_written(e - 1) {
      e = match self.prev_sig(e - 1) {
        Some(last) if last >= s => last + 1,
        _ => s,
      };
    }
    Span::new(s, e)
  }

  /// Whether the rewrite wrote the `;` at `at`.
  #[inline]
  pub(crate) fn is_written(&self, at: u32) -> bool {
    self.byte(at) == b';' && self.written.binary_search(&at).is_ok()
  }

  /// The comment containing `offset`, if any.
  #[inline]
  pub(crate) fn comment_at(&self, offset: u32) -> Option<(u32, u32)> {
    let index = self.comments.partition_point(|&(start, _)| start <= offset);
    let (start, end) = *self.comments.get(index.checked_sub(1)?)?;
    (offset < end).then_some((start, end))
  }

  /// The first offset at or after `from` (before `limit`) outside comments
  /// that is not whitespace. `from` must be outside comments (callers pass
  /// token boundaries).
  #[inline]
  pub(crate) fn next_sig(&self, from: u32, limit: u32) -> Option<u32> {
    let limit = limit.min(self.bytes.len() as u32);
    let mut i = from;
    while i < limit {
      let byte = self.bytes[i as usize];
      match byte {
        b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C => i += 1,
        b'/' => match self.comment_at(i) {
          Some((_, end)) => i = end,
          None => return Some(i),
        },
        0..0x80 => return Some(i),
        _ => match js_space_len(&self.bytes[i as usize..]) {
          0 => return Some(i),
          len => i += len,
        },
      }
    }
    None
  }

  /// The last byte before `before` outside comments that is not whitespace
  /// (the last byte of its character). `before` must be outside comments.
  #[inline]
  pub(crate) fn prev_sig(&self, before: u32) -> Option<u32> {
    let mut i = before.min(self.bytes.len() as u32);
    // Past a line break, a character may end a line comment.
    let mut crossed_line = false;
    while i > 0 {
      // Blanked syntax leaves runs of spaces.
      while i >= 8 && self.bytes[i as usize - 8..i as usize] == *b"        " {
        i -= 8;
      }
      if i == 0 {
        break;
      }
      i -= 1;
      let byte = self.bytes[i as usize];
      match byte {
        b' ' | b'\t' | 0x0B | 0x0C => continue,
        b'\n' | b'\r' => {
          crossed_line = true;
          continue;
        },
        b'/' => {
          // The end of a block comment (or a line comment ending in `/`).
          if let Some((start, _)) = self.comment_at(i) {
            i = start;
            continue;
          }
          return Some(i);
        },
        0..0x80 => {
          if crossed_line && let Some((start, _)) = self.comment_at(i) {
            i = start;
            continue;
          }
          return Some(i);
        },
        _ => {
          let last = i;
          while i > 0 && self.bytes[i as usize] & 0xC0 == 0x80 {
            i -= 1;
          }
          let len = js_space_len(&self.bytes[i as usize..]);
          if len != 0 {
            if len == 3
              && self.bytes[i as usize + 2] >= 0xA8
              && self.bytes[i as usize] == 0xE2
              && self.bytes[i as usize + 1] == 0x80
              && self.bytes[i as usize + 2] <= 0xA9
            {
              crossed_line = true;
            }
            continue;
          }
          if crossed_line && let Some((start, _)) = self.comment_at(i) {
            i = start;
            continue;
          }
          return Some(last);
        },
      }
    }
    None
  }

  /// The parsed `match` at `loc`, checked against its context.
  pub(crate) fn take_match(&self, loc: &Loc) -> R<subparse::Parsed<'a>> {
    let start = self.start(loc);
    let mut matches = self.matches.borrow_mut();
    let Ok(index) = matches.binary_search_by_key(&start, |m| m.0) else {
      return unsupported("match", start);
    };
    let (_, end, ref mut parsed) = matches[index];
    if let Some(node) = parsed.as_ref() {
      // Outside a module, the sub-parse reads `await` by its own (top
      // level, script) context, not the enclosing one.
      if !self.module.get() && self.slice(start, end).contains("await") {
        return unsupported("await in a match outside a module", start);
      }
      let (awaits, returns) = subparse::context_uses(node);
      if returns && self.fn_depth.get() == 0 {
        return unsupported("return in a top-level match", start);
      }
      // The sub-parse is at the top level: it cannot see a class
      // initializer's context, nor a generator's `yield`.
      if (returns || awaits) && self.class_init.get() {
        return unsupported("match in a class initializer", start);
      }
      if self.slice(start, end).contains("yield") {
        return unsupported("yield in a match", start);
      }
      if awaits && self.fn_depth.get() > 0 && !self.in_async.get() {
        return unsupported("await in a match outside an async function", start);
      }
    }
    parsed
      .take()
      .map_or_else(|| unsupported("match", start), Ok)
  }

  /// The first `keyword` token in `from..to`, outside comments and the
  /// `skip` ranges.
  pub(crate) fn keyword_between(
    &self,
    keyword: &str,
    from: u32,
    to: u32,
    skip: &[Span],
  ) -> Option<u32> {
    let mut i = from;
    while let Some(at) = self.next_sig(i, to) {
      if let Some(range) = skip.iter().find(|r| r.start <= at && at < r.end) {
        i = range.end;
        continue;
      }
      let rest = &self.text[at as usize..to as usize];
      let len = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(rest.len())
        .max(1);
      if &rest[..len] == keyword {
        return Some(at);
      }
      i = at + len as u32;
    }
    None
  }

  #[inline]
  pub(crate) fn byte(&self, at: u32) -> u8 {
    self.bytes.get(at as usize).copied().unwrap_or(0)
  }

  /// `text[start..end]` as an arena string borrowed from the blanked text.
  #[inline]
  pub(crate) fn slice(&self, start: u32, end: u32) -> &'a str {
    &self.text[start as usize..end as usize]
  }

  /// Refuses `return`, `yield` and `await` in a class field initializer or
  /// static block.
  pub(crate) fn check_class_init(&self, what: &'static str, at: u32) -> R<()> {
    if self.class_init.get() {
      return unsupported(what, at);
    }
    Ok(())
  }

  /// Notes a reason not to convert the file, found where no error can be
  /// returned.
  pub(crate) fn refuse(&self, what: &'static str, at: u32) {
    if self.refused.get().is_none() {
      self.refused.set(Some(Unsupported { what, at }));
    }
  }

  /// Notes a name oxc's parser may refuse by context (`await`, reserved in
  /// modules and async functions): the file is not converted.
  #[inline]
  fn check_name(&self, name: &str, span: Span) {
    if name == "await" {
      self.refuse("await as an identifier", span.start);
    } else if is_reserved_word(name) {
      // Flow allows some of these where oxc does not (a type import's
      // local name, which the rewrite keeps as a value import).
      self.refuse("reserved word as an identifier", span.start);
    }
  }

  /// An identifier name, borrowed from the text.
  pub(crate) fn ident(&self, name: &str, span: Span) -> Ident<'a> {
    let written = self.text.get(span.start as usize..span.end as usize);
    match written {
      Some(written) if written == name => Ident::from(written),
      _ => {
        // Escapes (`\u0074his`): oxc refuses some (escaped keywords) by
        // rules not checked here.
        self.refuse("escaped identifier", span.start);
        Ident::from_str_in(name, &self.b)
      },
    }
  }

  pub(crate) fn ident_ref(&self, id: &ast::Identifier<Loc, Loc>) -> IdentifierReference<'a> {
    let span = self.span(&id.loc);
    self.check_name(&id.name, span);
    IdentifierReference::new(span, self.ident(&id.name, span), &self.b)
  }

  pub(crate) fn binding_ident(&self, id: &ast::Identifier<Loc, Loc>) -> BindingIdentifier<'a> {
    let span = self.span(&id.loc);
    self.check_name(&id.name, span);
    BindingIdentifier::new(span, self.ident(&id.name, span), &self.b)
  }

  pub(crate) fn ident_name(&self, id: &ast::Identifier<Loc, Loc>) -> IdentifierName<'a> {
    let span = self.span(&id.loc);
    IdentifierName::new(span, self.ident(&id.name, span), &self.b)
  }

  pub(crate) fn label(&self, id: &ast::Identifier<Loc, Loc>) -> LabelIdentifier<'a> {
    let span = self.span(&id.loc);
    self.check_name(&id.name, span);
    LabelIdentifier::new(span, self.ident(&id.name, span), &self.b)
  }

  fn program(
    &self,
    program: &ast::Program<Loc, Loc>,
    source_type: oxc_span::SourceType,
  ) -> R<Program<'a>> {
    // Comments with an annotation oxc acts on (`@__PURE__`,
    // `@__NO_SIDE_EFFECTS__`) set node flags by its trivia rules: such
    // files take the blanking path.
    for &(start, end) in self.comments.iter() {
      let text = self.slice(start, end);
      if text.contains("__PURE__") || text.contains("__NO_SIDE_EFFECTS__") {
        return unsupported("annotation comments", start);
      }
    }
    let hashbang = match &program.interpreter {
      Some((loc, value)) => {
        let start = self.start(loc);
        let end = self.end(loc);
        let _ = value;
        Some(Hashbang::new(
          Span::new(start, end),
          oxc_str::Str::from(self.slice((start + 2).min(end), end)),
          &self.b,
        ))
      },
      None => None,
    };
    let (directives, body) = self.statement_list(&program.statements, true)?;
    if let Some(refused) = self.refused.get() {
      return Err(refused);
    }
    let has_module_syntax = body.iter().any(Statement::is_module_declaration);
    // oxc refuses `import` and `export` in a script, and reads HTML-like
    // comments there.
    if source_type.is_script() && has_module_syntax {
      return unsupported("module syntax in a script", 0);
    }
    if !self.module.get() && (self.text.contains("<!--") || self.text.contains("-->")) {
      return unsupported("HTML-like comments in a script", 0);
    }
    let source_type = if source_type.is_unambiguous() {
      if has_module_syntax {
        source_type.with_module(true)
      } else {
        // oxc reads top-level `await` and `import.meta` as module syntax in
        // unambiguous mode; such files are not converted.
        if self.text.contains("await") || self.text.contains("import") {
          return unsupported("unambiguous source type with await or import", 0);
        }
        source_type.with_script(true)
      }
    } else {
      source_type
    };
    let mut comments = self.vec_with(self.comments.len());
    for &(start, end) in self.comments.iter() {
      let text = self.slice(start, end);
      let kind = if text.starts_with("//") {
        CommentKind::Line
      } else if text.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        CommentKind::MultiLineBlock
      } else {
        CommentKind::SingleLineBlock
      };
      comments.push(Comment::new(start, end, kind));
    }
    Ok(Program::new(
      Span::new(0, self.text.len() as u32),
      source_type,
      self.text,
      comments,
      hashbang,
      directives,
      body,
      &self.b,
    ))
  }
}
