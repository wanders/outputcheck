use crate::patterns::{compile_filecheck_like, Pattern};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct TestSpec {
    pub path: PathBuf,
    pub run_command: String,
    pub directives: Vec<Directive>,
}

#[derive(Debug, Clone)]
pub struct Directive {
    pub kind: DirectiveKind,
    pub pattern: Pattern,
    pub line: usize,
    pub col: usize,
    pub raw: String,
}

impl Directive {
    pub fn raw_pattern_for_display(&self) -> String {
        self.raw.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectiveKind {
    Check,
    CheckNot,
    CheckLabel,
}

pub fn parse_test_file(path: &Path, text: &str) -> Result<TestSpec> {
    let mut run: Option<String> = None;
    let mut directives = Vec::new();

    for (idx, line) in text.lines().enumerate() {
        let ln = idx + 1;

        // Support both // and # comments
        let trimmed = line.trim_start();
        let (prefix, rest) = if let Some(r) = trimmed.strip_prefix("//") {
            ("//", r.trim_start())
        } else if let Some(r) = trimmed.strip_prefix('#') {
            ("#", r.trim_start())
        } else {
            continue;
        };

        // RUN:
        if let Some(r) = rest.strip_prefix("RUN:") {
            if run.is_some() {
                bail!("{}:{ln}: multiple RUN directives not supported (yet)", path.display());
            }
            run = Some(r.trim().to_string());
            continue;
        }

        // CHECK family
        let (kind, after) = if let Some(r) = rest.strip_prefix("CHECK-LABEL:") {
            (DirectiveKind::CheckLabel, r.trim())
        } else if let Some(r) = rest.strip_prefix("CHECK-NOT:") {
            (DirectiveKind::CheckNot, r.trim())
        } else if let Some(r) = rest.strip_prefix("CHECK:") {
            (DirectiveKind::Check, r.trim())
        } else {
            continue;
        };

        let (pattern, raw) = compile_filecheck_like(after)
            .with_context(|| format!("{}:{ln}: compiling pattern", path.display()))?;
        let col = line.find("CHECK").or_else(|| line.find("RUN")).unwrap_or(1) + 1;

        directives.push(Directive {
            kind,
            pattern,
            line: ln,
            col,
            raw,
        });
    }

    let run_command = run.ok_or_else(|| {
        anyhow::anyhow!("{}: missing RUN directive (e.g., `// RUN: cargo run -- --input=%s`)", path.display())
    })?;

    Ok(TestSpec {
        path: path.to_path_buf(),
        run_command,
        directives,
    })
}
