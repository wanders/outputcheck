use anyhow::{bail, Context, Result};
use regex::Regex;
use shell_words;
use std::{
    fs,
    io::{self},
    path::{Path, PathBuf},
    process::Command,
};

mod parser;
mod patterns;

pub use parser::{Directive, DirectiveKind, TestSpec};

/// Run output checks for each test file in `files`.
/// Panics on failure (so it fits nicely into `cargo test`).
pub fn run<I, P>(files: I)
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    let mut failures = Vec::new();

    for file in files {
        let file = file.as_ref();
        match run_one(file) {
            Ok(()) => { /* pass */ }
            Err(e) => {
                eprintln!("\n[outputcheck] FAILED: {}\n{}", file.display(), e);
                failures.push(file.to_path_buf());
            }
        }
    }

    if !failures.is_empty() {
        panic!(
            "outputcheck: {} test(s) failed:\n{}",
            failures.len(),
            failures
                .into_iter()
                .map(|p| format!("  - {}", p.display()))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}

fn run_one(file: &Path) -> Result<()> {
    let text = fs::read_to_string(file)
        .with_context(|| format!("reading {}", file.display()))?;
    let spec = parser::parse_test_file(file, &text)?;

    // 1) Run the command
    let stdout = execute_run(&spec.run_command, file)?;

    // 2) Evaluate directives against stdout
    evaluate(&spec, &stdout)
}

fn execute_run(run_line: &str, current_file: &Path) -> Result<String> {
    // Substitute %s with absolute path to current file
    let abs = current_file
        .canonicalize()
        .with_context(|| format!("canonicalizing {}", current_file.display()))?;
    let cmdline = run_line.replace("%s", abs.to_str().unwrap_or("%s"));

    let argv = shell_words::split(&cmdline)
        .with_context(|| format!("parsing RUN command: {cmdline}"))?;
    if argv.is_empty() {
        bail!("RUN command is empty");
    }

    let (prog, args) = argv.split_first().unwrap();
    let output = Command::new(prog).args(args).output().with_context(|| {
        format!("spawning RUN command: {} {:?}", prog, args)
    })?;

    if !output.status.success() {
        bail!(
            "RUN command exited with non-zero status {}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let stdout = String::from_utf8(output.stdout)
        .context("RUN stdout was not valid UTF-8")?;
    Ok(stdout)
}

fn evaluate(spec: &TestSpec, stdout: &str) -> Result<()> {
    // FileCheck-like scanning:
    // - We maintain "blocks" delineated by CHECK-LABEL.
    // - Inside a block, we have a sequence of directives (CHECK and CHECK-NOT).
    // - CHECK advances a cursor through stdout.
    // - CHECK-NOT is verified between the previous positive match end and the next positive match start;
    //   for the last group in a block, CHECK-NOT is verified from the last match end to the block end.
    //
    // Implementation approach:
    // 1) Split directives into blocks on CHECK-LABEL.
    // 2) For each block, find the label (or start=0 for the first block).
    // 3) Walk directives in order, performing searches from a moving cursor.

    let mut blocks: Vec<Vec<&Directive>> = Vec::new();
    let mut cur_block: Vec<&Directive> = Vec::new();

    for d in &spec.directives {
        if matches!(d.kind, DirectiveKind::CheckLabel) {
            if !cur_block.is_empty() {
                blocks.push(cur_block);
                cur_block = Vec::new();
            }
            blocks.push(vec![d]); // a label is its own header before following checks
        } else {
            cur_block.push(d);
        }
    }
    if !cur_block.is_empty() {
        blocks.push(cur_block);
    }

    let mut search_start = 0usize; // global cursor

    let mut i = 0;
    while i < blocks.len() {
        let block = &blocks[i];

        // If this block starts with a label, find it, and set the next block's start after it.
        let mut local_start = search_start;

        if !block.is_empty() {
            if block.len() == 1 && matches!(block[0].kind, DirectiveKind::CheckLabel) {
                let d = block[0];
                let (m_start, m_end) = patterns::find(stdout, local_start, &d.pattern).ok_or_else(
                    || pretty_miss("CHECK-LABEL", &spec.path, d, stdout, local_start),
                )?;
                // LABEL found; next content block starts searching after label
                search_start = m_end;
                i += 1;
                continue; // move to next block (the post-label checks)
            }
        }

        // Regular block (no label header)
        let mut cursor = local_start;
        let mut positives: Vec<(usize, usize, &Directive)> = Vec::new();
        let mut nots: Vec<&Directive> = Vec::new();

        // Partition directives into ordered positives and NOTs (in between)
        for d in block {
            match d.kind {
                DirectiveKind::Check => positives.push((usize::MAX, usize::MAX, d)),
                DirectiveKind::CheckNot => nots.push(d),
                DirectiveKind::CheckLabel => unreachable!(),
            }
        }

        // Find positives in order
        for tup in positives.iter_mut() {
            let d = tup.2;
            let (m_start, m_end) = patterns::find(stdout, cursor, &d.pattern).ok_or_else(|| {
                pretty_miss("CHECK", &spec.path, d, stdout, cursor)
            })?;
            tup.0 = m_start;
            tup.1 = m_end;
            cursor = m_end;
        }

        // Determine NOT windows:
        // - From local_start to first positive
        // - Between positives
        // - From last positive to end-of-output (or to next label’s start if you later add multi-block scoping)
        let mut windows: Vec<(usize, usize)> = Vec::new();
        if positives.is_empty() {
            windows.push((local_start, stdout.len()));
        } else {
            windows.push((local_start, positives[0].0));
            for pair in positives.windows(2) {
                windows.push((pair[0].1, pair[1].0));
            }
            windows.push((positives.last().unwrap().1, stdout.len()));
        }

        // Verify NOT patterns do not occur in any window
        for d in &nots {
            for &(ws, we) in &windows {
                if patterns::find_in_window(stdout, ws, we, &d.pattern).is_some() {
                    return Err(pretty_not_hit(&spec.path, d, stdout, ws, we));
                }
            }
        }

        // Advance global start after the last positive (or leave as-is if none)
        if let Some((_, end, _)) = positives.last() {
            search_start = *end;
        }

        i += 1;
    }

    Ok(())
}

/// Pretty build a miss error for CHECK / LABEL
fn pretty_miss(
    kind: &str,
    path: &Path,
    d: &Directive,
    stdout: &str,
    from: usize,
) -> anyhow::Error {
    let excerpt = excerpt_from(stdout, from);
    anyhow::anyhow!(
        "{}:{}:{}: {} failed: expected to find pattern here:\n  pattern: {}\n\n---- stdout (from search cursor) ----\n{}",
        path.display(),
        d.line,
        d.col,
        kind,
        d.raw_pattern_for_display(),
        excerpt
    )
}

/// Pretty build a failure for CHECK-NOT
fn pretty_not_hit(path: &Path, d: &Directive, stdout: &str, ws: usize, we: usize) -> anyhow::Error {
    let excerpt = &stdout[ws..we.min(stdout.len())];
    anyhow::anyhow!(
        "{}:{}:{}: CHECK-NOT failed: pattern unexpectedly present in window [{}..{}]\n  pattern: {}\n\n---- offending window ----\n{}",
        path.display(),
        d.line,
        d.col,
        ws,
        we,
        d.raw_pattern_for_display(),
        excerpt
    )
}

fn excerpt_from(s: &str, start: usize) -> String {
    let tail = &s[start.min(s.len())..];
    let lines: Vec<_> = tail.lines().take(20).collect();
    lines.join("\n")
}
