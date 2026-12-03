//! Flow input converted from Flow's AST (`stylex_flow_oxc`) instead of
//! parsed again: the program equals the one oxc parses from the rewritten
//! text (`flow`), so the rest of the front end is unchanged. Input the
//! converter does not handle yet is parsed from the rewritten text as before;
//! such fallbacks are counted ([`stats`]).
//!
//! `STYLEX_FLOW_CONVERTER=0` turns the converter off.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use oxc_allocator::Allocator;

use crate::flow::{self, FlowError, FlowSource, Rewritten};
use crate::{Dialect, SourceType};

static CONVERTED: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: Mutex<Vec<(&'static str, u64)>> = Mutex::new(Vec::new());

/// Whether the converter runs (`STYLEX_FLOW_CONVERTER`, on unless `0`).
pub fn enabled() -> bool {
  static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
  *ON.get_or_init(|| std::env::var("STYLEX_FLOW_CONVERTER").map_or(true, |v| v != "0"))
}

fn fallback(why: &'static str) {
  let mut list = FALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
  match list.iter_mut().find(|(what, _)| *what == why) {
    Some(entry) => entry.1 += 1,
    None => list.push((why, 1)),
  }
}

/// Files converted, and fallbacks by reason, since the process started.
pub fn stats() -> (u64, Vec<(&'static str, u64)>) {
  let list = FALLBACKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
  (CONVERTED.load(Ordering::Relaxed), list)
}

/// Converts the rewritten program, or says why not (the caller then parses
/// the rewritten text).
pub(crate) fn convert<'a>(
  allocator: &'a Allocator,
  rewritten: Rewritten<'_>,
  source_type: SourceType,
) -> Result<oxc_ast::ast::Program<'a>, &'static str> {
  let facts = &rewritten.flow.facts;
  if !facts.match_expressions.is_empty() || !facts.match_statements.is_empty() {
    return Err("match");
  }
  // `export type` makes a file a module; blanked, it no longer shows.
  let source_type = match source_type {
    SourceType::Unambiguous if facts.type_only_module_syntax => SourceType::Module,
    other => other,
  };
  let text: &'a str = allocator.alloc_str(&rewritten.flow.text);
  let input = stylex_flow_oxc::Input {
    text,
    line_starts: rewritten.line_starts,
    comments: rewritten.comments,
    edits: rewritten.flow.map.as_ref().map_or(&[], |map| map.edits()),
    source_type: crate::oxc_source_type(Dialect::Flow, source_type),
  };
  let program = rewritten.program;
  let converted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    stylex_flow_oxc::convert(allocator, program, &input)
  }));
  match converted {
    Ok(Ok(program)) => Ok(program),
    Ok(Err(unsupported)) => Err(unsupported.what),
    Err(payload) if payload.is::<flow_parser::depth::DepthExceeded>() => Err("too deep"),
    Err(_) => Err("converter panic"),
  }
}

/// Flow's rewrite of `source` and, when the converter handles it, the oxc
/// program for the rewritten text.
pub(crate) fn read<'a>(
  allocator: &'a Allocator,
  source: &str,
  source_type: SourceType,
) -> Result<(FlowSource, Option<oxc_ast::ast::Program<'a>>), FlowError> {
  if !enabled() {
    return flow::to_javascript_cached(source).map(|flow| (flow, None));
  }
  if let Some(flow) = flow::cached(source) {
    fallback("text read again");
    return Ok((flow, None));
  }
  let (flow, converted) = flow::guarded(source, || {
    flow::rewrite_and(source, |rewritten| convert(allocator, rewritten, source_type))
  })?;
  flow::remember(source, &flow);
  match converted {
    Ok(program) => {
      CONVERTED.fetch_add(1, Ordering::Relaxed);
      Ok((flow, Some(program)))
    },
    Err(why) => {
      fallback(why);
      Ok((flow, None))
    },
  }
}

/// The two programs for Flow `source`, for differential tests: oxc's parse of
/// the rewritten text (in `parsed_in`) and the converter's (in `converted_in`).
#[doc(hidden)]
pub fn differential<'a, 'b>(
  parsed_in: &'a Allocator,
  converted_in: &'b Allocator,
  source: &str,
  source_type: SourceType,
) -> Result<
  (
    oxc_parser::ParserReturn<'a>,
    Result<oxc_ast::ast::Program<'b>, &'static str>,
    FlowSource,
  ),
  FlowError,
> {
  let (flow, converted) = flow::guarded(source, || {
    flow::rewrite_and(source, |rewritten| convert(converted_in, rewritten, source_type))
  })?;
  let source_type = match source_type {
    SourceType::Unambiguous if flow.facts.type_only_module_syntax => SourceType::Module,
    other => other,
  };
  let text: &'a str = parsed_in.alloc_str(&flow.text);
  let parsed = crate::parse_source(
    parsed_in,
    text,
    crate::oxc_source_type(Dialect::Flow, source_type),
    crate::parse_options(true),
    false,
  );
  Ok((parsed, converted, flow))
}
