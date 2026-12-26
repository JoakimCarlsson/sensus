//! Reads every script of test262 and checks which ones are refused.

use js::syntax::arena::Arena;
use js::syntax::parser::{Options, parse};
use std::path::{Path, PathBuf};

/// Features that are not part of the language yet.
const SKIPPED: &[&str] = &["decorators", "source-phase-imports-module-source"];

/// Collects the scripts below a folder.
fn collect(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "js")
            && !path.to_string_lossy().contains("_FIXTURE")
        {
            out.push(path);
        }
    }
}

/// Returns what went wrong with a script.
fn check(path: &Path) -> Option<String> {
    let source = std::fs::read(path).unwrap();
    let text = String::from_utf8_lossy(&source);
    let header = text.split("/*---").nth(1)?.split("---*/").next()?;
    if SKIPPED.iter().any(|feature| header.contains(feature)) {
        return None;
    }
    let has_flag = |flag: &str| {
        let flags = header.split("\nflags:").nth(1).unwrap_or_default();
        let end = flags.find(':').unwrap_or(flags.len());
        flags[..end].contains(flag)
    };
    let must_fail = header.contains("phase: parse");
    let is_module = has_flag("module");
    let strict = has_flag("onlyStrict");
    let modes: &[bool] = if is_module || strict {
        &[true]
    } else if has_flag("noStrict") || has_flag("raw") {
        &[false]
    } else {
        &[false, true]
    };
    for strict in modes {
        let arena = Arena::default();
        let options = Options {
            is_module,
            strict: *strict,
            ..Options::default()
        };
        match (parse(&source, &arena, options), must_fail) {
            (Ok(_), true) => return Some("was accepted".to_owned()),
            (Err(error), false) => {
                let line = source[..error.at as usize]
                    .iter()
                    .filter(|byte| **byte == b'\n');
                return Some(format!("{}: {}", line.count() + 1, error.message));
            }
            _ => {}
        }
    }
    None
}

#[test]
fn scripts_of_test262_are_told_apart() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/suites/test262/test");
    if !root.exists() {
        eprintln!("skipped: {} is missing", root.display());
        return;
    }
    let mut paths = Vec::new();
    collect(&root, &mut paths);
    paths.sort();
    let workers = std::thread::available_parallelism().map_or(1, usize::from) / 2;
    let chunk = paths.len().div_ceil(workers.max(1));
    let mut failures = Vec::new();
    let run = |paths: &[PathBuf]| -> Vec<String> {
        let failed = paths.iter().filter_map(|path| {
            let short = path.strip_prefix(&root).unwrap_or(path).display();
            check(path).map(|reason| format!("{short}: {reason}"))
        });
        failed.collect()
    };
    std::thread::scope(|scope| {
        let run = &run;
        let threads: Vec<_> = paths
            .chunks(chunk)
            .map(|paths| scope.spawn(move || run(paths)))
            .collect();
        for thread in threads {
            failures.extend(thread.join().unwrap());
        }
    });
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
