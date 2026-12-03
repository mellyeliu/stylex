//! Differential check of the Flow converter: for each file, the program oxc
//! parses from the rewritten text against the one the converter builds.
//! `cargo run --release --example flow_convert_diff -- <file list> [--show N] [--source-type module|unambiguous|script]`
use oxc_allocator::Allocator;
use stylex_frontend_oxc::{SourceType, flow_converter};

/// Compact Debug text with node ids dropped.
fn normalize_compact(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  let mut rest = text;
  const OPEN: &str = "node_id: Cell { value: NodeId(";
  while let Some(at) = rest.find(OPEN) {
    out.push_str(&rest[..at]);
    let after = &rest[at + OPEN.len()..];
    let close = after.find(") }").unwrap();
    rest = &after[close + 3..];
  }
  out.push_str(rest);
  out
}

/// Whether the node ids in compact Debug text are set, unique and below the
/// transform's tag range (`StyleXTransform::is_tag`). Comments' fields are
/// not node ids.
static BAD_IDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn node_ids_ok(text: &str) -> bool {
  const OPEN: &str = "node_id: Cell { value: NodeId(";
  let mut seen = std::collections::HashSet::new();
  for part in text.split(OPEN).skip(1) {
    let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
    let Ok(id) = digits.parse::<usize>() else {
      return false;
    };
    if id == 0 || id > oxc_syntax::node::NodeId::MAX_INDEX - (1 << 24) || !seen.insert(id) {
      return false;
    }
  }
  true
}

/// Pretty Debug text with node ids and the source text dropped.
fn normalize(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  let mut lines = text.lines();
  while let Some(line) = lines.next() {
    let trimmed = line.trim_start();
    if trimmed == "node_id: Cell {" {
      lines.next();
      lines.next();
      continue;
    }
    if trimmed.starts_with("source_text:") {
      continue;
    }
    out.push_str(line);
    out.push('\n');
  }
  out
}

fn main() {
  std::thread::Builder::new()
    .stack_size(1 << 30)
    .spawn(run)
    .unwrap()
    .join()
    .unwrap();
}

fn run() {
  let args: Vec<String> = std::env::args().collect();
  let list = &args[1];
  let show: usize = args
    .iter()
    .position(|a| a == "--show")
    .map_or(3, |i| args[i + 1].parse().unwrap());
  let source_type = match args
    .iter()
    .position(|a| a == "--source-type")
    .map(|i| args[i + 1].as_str())
  {
    Some("unambiguous") => SourceType::Unambiguous,
    Some("script") => SourceType::Script,
    _ => SourceType::Module,
  };
  let files: Vec<String> = std::fs::read_to_string(list)
    .unwrap()
    .lines()
    .map(str::to_owned)
    .collect();
  let (mut same, mut different, mut flow_errors, mut oxc_errors) = (0, 0, 0, 0);
  // Converted although oxc rejects the rewritten text; files not read.
  let (mut accepted, mut unreadable) = (0, 0);
  let mut fallbacks: Vec<(&'static str, usize)> = Vec::new();
  let mut shown = 0;
  for path in &files {
    let Ok(source) = std::fs::read_to_string(path) else {
      println!("UNREADABLE {path}");
      unreadable += 1;
      continue;
    };
    if std::env::var_os("TRACE").is_some() {
      eprintln!("{path}");
    }
    let (a, b) = (Allocator::default(), Allocator::default());
    let result = (|| {
      let Ok((parsed, converted, _flow)) =
        flow_converter::differential(&a, &b, &source, source_type)
      else {
        return None;
      };
      let oxc_failed = !parsed.diagnostics.is_empty();
      let converted = converted.map(|mut program| {
        let mut parsed_program = parsed.program;
        let comments = |p: &oxc_ast::ast::Program<'_>| {
          p.comments
            .iter()
            .map(|c| (c.span.start, c.span.end, c.kind as u8))
            .collect::<Vec<_>>()
        };
        let comments_equal = comments(&parsed_program) == comments(&program);
        parsed_program.comments.clear();
        program.comments.clear();
        parsed_program.source_text = "";
        program.source_text = "";
        let converted_text = format!("{program:?}");
        let ids_ok = node_ids_ok(&converted_text);
        if !ids_ok {
          println!("BAD-NODE-IDS {path}");
          BAD_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let same = ids_ok
          && normalize_compact(&format!("{parsed_program:?}"))
            == normalize_compact(&converted_text);
        if same {
          (comments_equal, String::new(), String::new())
        } else {
          let left = normalize(&format!("{parsed_program:#?}"));
          let right = normalize(&format!("{program:#?}"));
          (comments_equal, left, right)
        }
      });
      Some((oxc_failed, converted))
    })();
    let Some((oxc_failed, converted)) = result else {
      flow_errors += 1;
      continue;
    };
    match converted {
      Err(why) => {
        if std::env::var_os("FALLBACKS").is_some() {
          println!("FALLBACK {why} {path}");
        }
        match fallbacks.iter_mut().find(|(w, _)| *w == why) {
          Some(entry) => entry.1 += 1,
          None => fallbacks.push((why, 1)),
        }
        if oxc_failed {
          oxc_errors += 1;
        }
      },
      Ok((comments_equal, left, right)) => {
        if oxc_failed {
          oxc_errors += 1;
          accepted += 1;
          println!("OXC-ERROR {path}");
          continue;
        }
        if comments_equal && left == right {
          same += 1;
          continue;
        }
        different += 1;
        if shown < show {
          shown += 1;
          println!("DIFF {path} (comments equal: {comments_equal})");
          let (l, r): (Vec<&str>, Vec<&str>) = (left.lines().collect(), right.lines().collect());
          if let Some(i) = (0..l.len().max(r.len())).find(|&i| l.get(i) != r.get(i)) {
            let from = i.saturating_sub(25);
            for k in from..i {
              println!("    {}", l[k]);
            }
            for k in i..(i + 6).min(l.len()) {
              println!("  - {}", l[k]);
            }
            for k in i..(i + 6).min(r.len()) {
              println!("  + {}", r[k]);
            }
          }
        } else {
          println!("DIFF {path}");
        }
      },
    }
  }
  fallbacks.sort_by(|a, b| b.1.cmp(&a.1));
  println!(
    "files {} | same {same} | different {different} | flow errors {flow_errors} | oxc errors on rewritten text {oxc_errors}",
    files.len()
  );
  println!("fallbacks: {fallbacks:?}");
  if unreadable > 0 {
    println!("unreadable files: {unreadable}");
    if !args.iter().any(|a| a == "--allow-missing") {
      println!("FAILED: unreadable files (pass --allow-missing to accept)");
      std::process::exit(1);
    }
  }
  let bad_ids = BAD_IDS.load(std::sync::atomic::Ordering::Relaxed);
  if different > 0 || accepted > 0 || bad_ids > 0 {
    println!(
      "FAILED: {different} different, {accepted} converted where oxc rejects the text, {bad_ids} with bad node ids"
    );
    std::process::exit(1);
  }
}
