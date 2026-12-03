//! Where the Flow front end's time goes, per file: the fast-path oxc parse
//! attempt, Flow's parser plus blanking, and the whole Flow parse.
//! `cargo run --release --example flow_phases -- <file list>`
use std::time::Instant;

#[cfg(feature = "bench-mimalloc")]
extern crate swc_malloc;

use oxc_allocator::Allocator;
use stylex_frontend_oxc::{Dialect, SourceType, flow, parse_program};

fn median(mut v: Vec<f64>) -> f64 {
  v.sort_by(|a, b| a.partial_cmp(b).unwrap());
  v[v.len() / 2]
}

fn main() {
  // The compiler parses on a 256 MiB stack (as `with_large_stack` gives it).
  std::thread::Builder::new()
    .stack_size(512 << 20)
    .spawn(run)
    .unwrap()
    .join()
    .unwrap();
}

fn run() {
  let list = std::env::args().nth(1).expect("file list");
  let files: Vec<String> = std::fs::read_to_string(list)
    .unwrap()
    .lines()
    .filter_map(|p| std::fs::read_to_string(p).ok())
    .collect();
  let rounds = 7;
  let (mut whole, mut js, mut blank, mut oxc_only, mut fp, mut scan) =
    (vec![], vec![], vec![], vec![], vec![], vec![]);
  let (mut fast, mut flowed, mut failed) = (0, 0, 0);
  for (i, src) in files.iter().enumerate() {
    let (mut a, mut b, mut c, mut d, mut e, mut f) =
      (vec![], vec![], vec![], vec![], vec![], vec![]);
    for _ in 0..rounds {
      // Defeat the per-thread cache.
      let _ = flow::to_javascript_cached(&files[(i + 1) % files.len()]);
      let alloc = Allocator::default();
      let t = Instant::now();
      let r = parse_program(&alloc, src, Dialect::Flow, SourceType::Module);
      a.push(t.elapsed().as_secs_f64() * 1e3);
      if i == 0 || a.len() == 1 {
        match &r {
          Ok(p) if p.flow.is_some() => {},
          Ok(_) => {},
          Err(_) => {},
        }
      }
      drop(r);
      let alloc = Allocator::default();
      let t = Instant::now();
      let _ = parse_program(&alloc, src, Dialect::JavaScript, SourceType::Module);
      b.push(t.elapsed().as_secs_f64() * 1e3);
      let t = Instant::now();
      let parsed = stylex_stack::maybe_grow(64 << 20, 64 << 20, || {
        let r =
          flow_parser::parse_program_without_file(false, None, Some(opts()), Ok(src.as_str()));
        let el = t.elapsed().as_secs_f64() * 1e3;
        drop(r);
        el
      });
      e.push(parsed);
      let t = Instant::now();
      let _ = stylex_frontend_oxc::testing::limits_scan(src);
      f.push(t.elapsed().as_secs_f64() * 1e3);
      let t = Instant::now();
      let rw = flow::to_javascript(src);
      c.push(t.elapsed().as_secs_f64() * 1e3);
      if let Ok(rw) = rw {
        let alloc = Allocator::default();
        let text = alloc.alloc_str(&rw.text);
        let t = Instant::now();
        let ret = oxc_parser::Parser::new(&alloc, text, oxc_span::SourceType::mjs().with_jsx(true))
          .with_options(stylex_frontend_oxc::testing::parse_options())
          .parse();
        d.push(t.elapsed().as_secs_f64() * 1e3);
        drop(ret);
      }
    }
    let alloc = Allocator::default();
    match parse_program(&alloc, src, Dialect::Flow, SourceType::Module) {
      Ok(p) if p.flow.is_some() => flowed += 1,
      Ok(_) => fast += 1,
      Err(_) => failed += 1,
    }
    whole.push(median(a));
    js.push(median(b));
    blank.push(median(c));
    fp.push(median(e));
    scan.push(median(f));
    if !d.is_empty() {
      oxc_only.push(median(d));
    }
  }
  let mean = |v: &Vec<f64>| v.iter().sum::<f64>() / v.len().max(1) as f64;
  println!(
    "files {} fast {fast} flow {flowed} failed {failed}\nmean ms/file: whole Flow parse {:.4} | JS attempt {:.4} | flow parse+blank {:.4} | oxc parse of blanked {:.4} | flow_parser parse only (incl. drop) {:.4} | limits scan {:.4}",
    files.len(),
    mean(&whole),
    mean(&js),
    mean(&blank),
    mean(&oxc_only),
    mean(&fp),
    mean(&scan)
  );
}

fn opts() -> flow_parser::ParseOptions {
  flow_parser::ParseOptions {
    components: true,
    enums: true,
    pattern_matching: true,
    records: false,
    esproposal_decorators: true,
    types: true,
    ambiguous_types: true,
    enable_types_in_comments: false,
    use_strict: false,
    module_ref_prefix: None,
    ambient: false,
    allow_return_outside_function: false,
    oxc_type_feature_parser_rules: false,
  }
}
