//! The Flow converter against the blanking path (`flow_converter::force`):
//! whole transforms, output compared byte for byte (code, source map,
//! metadata, errors, warnings), then per-file time, interleaved.
//!
//! cargo run --release --features bench-mimalloc --example flow_converter_ab -- <list> [--options file.json] [--root DIR] [--iters N]

use std::fs;
use std::time::Instant;

use stylex_frontend_oxc::flow_converter;
use stylex_swc_plugin::{transform_source, StyleXTransformOptions};

fn main() {
    // The compiler parses on its own large stack; run there too.
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

fn outcome(source: &str, path: &str, options: &StyleXTransformOptions) -> String {
    match std::panic::catch_unwind(|| transform_source(source, path, options)) {
        Ok(Ok(out)) => format!(
            "code:{}\nmap:{:?}\nmeta:{:?}\nerrors:{:?}\nwarnings:{:?}",
            out.code, out.source_map, out.metadata_stylex, out.errors, out.warnings
        ),
        Ok(Err(error)) => format!("error:{error:#}"),
        Err(_) => "panic".into(),
    }
}

fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let iters: usize = flag("--iters").and_then(|v| v.parse().ok()).unwrap_or(0);
    let root = flag("--root").unwrap_or_else(|| "/".into());
    // Every file is parsed (the pre-parse gate skips files without StyleX);
    // an options file can turn the gate back on.
    let mut value = serde_json::json!({
        "__preParseGate": false,
        "dev": false,
        "test": false,
        "unstable_moduleResolution": { "type": "commonJS", "rootDir": root },
    });
    if let Some(path) = flag("--options") {
        let extra: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        for (k, v) in extra.as_object().unwrap() {
            value[k] = v.clone();
        }
    }
    let options: StyleXTransformOptions = serde_json::from_value(value).expect("options");
    let files: Vec<String> = fs::read_to_string(&args[0])
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect();
    let csv = flag("--csv").map(|p| std::cell::RefCell::new(fs::File::create(p).unwrap()));
    let (mut same, mut different, mut errors_same, mut unreadable) = (0, 0, 0, 0);
    let (mut on_total, mut off_total, mut timed) = (0u128, 0u128, 0);
    for path in &files {
        let Ok(source) = fs::read_to_string(path) else {
            println!("UNREADABLE {path}");
            unreadable += 1;
            continue;
        };
        flow_converter::force(true);
        let on = outcome(&source, path, &options);
        flow_converter::force(false);
        let off = outcome(&source, path, &options);
        if on != off {
            different += 1;
            println!("DIFF {path}");
            continue;
        }
        same += 1;
        if on.starts_with("error:") || on == "panic" {
            errors_same += 1;
            continue;
        }
        if iters == 0 {
            continue;
        }
        let mut times = [Vec::with_capacity(iters), Vec::with_capacity(iters)];
        for i in 0..iters * 2 {
            let converter = (i + i / 2) % 2 == 0;
            flow_converter::force(converter);
            let t = Instant::now();
            let _ = transform_source(&source, path, &options);
            times[usize::from(!converter)].push(t.elapsed().as_nanos());
        }
        for t in &mut times {
            t.sort_unstable();
        }
        if let Some(csv) = &csv {
            use std::io::Write;
            writeln!(
                csv.borrow_mut(),
                "{path},{},{}",
                times[0][iters / 2],
                times[1][iters / 2]
            )
            .unwrap();
        }
        on_total += times[0][iters / 2];
        off_total += times[1][iters / 2];
        timed += 1;
    }
    let (converted, fallbacks) = flow_converter::stats();
    println!(
        "files {} | same {same} (errors on both {errors_same}) | different {different}",
        files.len()
    );
    println!("converted parses {converted} | fallbacks {fallbacks:?}");
    if unreadable > 0 {
        println!("unreadable files: {unreadable}");
        if !args.iter().any(|a| a == "--allow-missing") {
            println!("FAILED: unreadable files (pass --allow-missing to accept)");
            std::process::exit(1);
        }
    }
    if timed > 0 {
        println!(
            "timed {timed}: converter {:.4} ms/file, blanking path {:.4} ms/file (median of {iters} each, interleaved)",
            on_total as f64 / timed as f64 / 1e6,
            off_total as f64 / timed as f64 / 1e6
        );
    }
    if different > 0 {
        println!("FAILED: {different} different");
        std::process::exit(1);
    }
}
