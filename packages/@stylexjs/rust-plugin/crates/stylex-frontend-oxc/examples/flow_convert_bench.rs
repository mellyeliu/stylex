//! oxc's parse of the rewritten text against the converter, per file.
#[cfg(feature = "bench-mimalloc")]
extern crate swc_malloc;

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
  let list = std::env::args().nth(1).unwrap();
  let (mut p, mut c, mut n) = (0.0, 0.0, 0);
  for path in std::fs::read_to_string(list).unwrap().lines() {
    let Ok(source) = std::fs::read_to_string(path) else {
      continue;
    };
    if let Some((parse, convert)) = stylex_frontend_oxc::flow_converter::bench(
      &source,
      std::env::var("ROUNDS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(7),
    ) {
      p += parse;
      c += convert;
      n += 1;
    }
  }
  println!(
    "files {n}: oxc parse of rewritten text {:.4} ms/file, converter {:.4} ms/file",
    p / n as f64,
    c / n as f64
  );
}
