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

/// 0: not read yet; 1: on; 2: off.
static STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether the converter runs (`STYLEX_FLOW_CONVERTER`, on unless `0`).
pub fn enabled() -> bool {
  match STATE.load(Ordering::Relaxed) {
    1 => true,
    2 => false,
    _ => {
      let on = std::env::var("STYLEX_FLOW_CONVERTER").map_or(true, |v| v != "0");
      STATE.store(if on { 1 } else { 2 }, Ordering::Relaxed);
      on
    },
  }
}

/// Turns the converter on or off for this process, and forgets the last
/// Flow text read on this thread, for A/B tests and benchmarks.
#[doc(hidden)]
pub fn force(on: bool) {
  STATE.store(if on { 1 } else { 2 }, Ordering::Relaxed);
  flow::forget();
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
  // `export type` makes a file a module; blanked, it no longer shows.
  let source_type = match source_type {
    SourceType::Unambiguous if facts.type_only_module_syntax => SourceType::Module,
    other => other,
  };
  let text: &'a str = allocator.alloc_str(&rewritten.flow.text);
  let matches: Vec<(u32, u32, bool)> = facts
    .match_expressions
    .iter()
    .map(|&(start, end)| (start, end, false))
    .chain(
      facts
        .match_statements
        .iter()
        .map(|&(start, end)| (start, end, true)),
    )
    .collect();
  let facts = &rewritten.flow.facts;
  let mut written: Vec<u32> = facts.semicolons.iter().map(|&(at, _)| at).collect();
  written.extend_from_slice(&facts.prologue_guards);
  written.sort_unstable();
  let input = stylex_flow_oxc::Input {
    text,
    line_starts: rewritten.line_starts,
    comments: rewritten.comments,
    edits: rewritten.flow.map.as_ref().map_or(&[], |map| map.edits()),
    matches: &matches,
    written: &written,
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
    flow::rewrite_and(source, |rewritten| {
      convert(allocator, rewritten, source_type)
    })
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
    flow::rewrite_and(source, |rewritten| {
      convert(converted_in, rewritten, source_type)
    })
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

/// Per-file cost of the two ways to build the program, for benchmarks: the
/// minimum over `rounds` of oxc parsing the rewritten text, and of the
/// converter. `None` when the converter does not handle the file.
#[doc(hidden)]
pub fn bench(source: &str, rounds: usize) -> Option<(f64, f64)> {
  let result = flow::guarded(source, || {
    flow::rewrite_and(source, |rewritten| {
      let mut parse = f64::MAX;
      let mut convert_best = f64::MAX;
      let mut ok = true;
      let convert_only = std::env::var_os("CONVERT_ONLY").is_some();
      for _ in 0..rounds {
        let allocator = Allocator::default();
        let text: &str = allocator.alloc_str(&rewritten.flow.text);
        if convert_only {
          parse = 0.0;
        } else {
          let t = std::time::Instant::now();
          let ret = crate::parse_source(
            &allocator,
            text,
            crate::oxc_source_type(Dialect::Flow, SourceType::Module),
            crate::parse_options(true),
            false,
          );
          parse = parse.min(t.elapsed().as_secs_f64());
          drop(ret);
        }
        let allocator = Allocator::default();
        let t = std::time::Instant::now();
        let again = Rewritten {
          program: rewritten.program,
          flow: rewritten.flow,
          line_starts: rewritten.line_starts,
          comments: rewritten.comments,
        };
        let converted = convert(&allocator, again, SourceType::Module);
        convert_best = convert_best.min(t.elapsed().as_secs_f64());
        ok &= converted.is_ok();
      }
      ok.then_some((parse * 1e3, convert_best * 1e3))
    })
  });
  result.ok().and_then(|(_, r)| r)
}
