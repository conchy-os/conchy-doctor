//! Every `.kdl` file in `~/.config/conchy`: does it parse?

use std::path::Path;

use crate::ctx::Ctx;
use crate::report::{Check, Status};

pub fn check(ctx: &Ctx) -> Check {
    let c = Check::new("config", "Configuration");
    let Some(dir) = ctx.conchy_config() else {
        return c.with(Status::Skip, "HOME is not set");
    };
    let mut files = Vec::new();
    for layer_dir in [
        ctx.sys("usr/share/conchy/defaults"),
        ctx.sys("etc/conchy"),
        dir.clone(),
    ] {
        let mut layer_files: Vec<_> = std::fs::read_dir(&layer_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("kdl"))
                    .collect()
            })
            .unwrap_or_default();
        layer_files.sort();
        files.extend(layer_files);
    }
    evaluate(&dir, &files)
}

fn evaluate(dir: &Path, files: &[std::path::PathBuf]) -> Check {
    let mut c = Check::new("config", "Configuration");
    if files.is_empty() {
        return c.with(
            Status::Info,
            format!("No .kdl files in {} (defaults in use)", dir.display()),
        );
    }
    let mut broken = 0;
    for path in files {
        let label_name = if path.starts_with(dir) {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            path.display().to_string()
        };
        match std::fs::read_to_string(path) {
            Ok(text) => match text.parse::<kdl::KdlDocument>() {
                Ok(_) => c.detail(format!("{label_name}: ok")),
                Err(err) => {
                    broken += 1;
                    let (line, col) = line_col(&text, err.span.offset());
                    let mut msg = format!("{label_name}:{line}:{col}: {}", err.kind);
                    if let Some(label) = err.label {
                        msg.push_str(&format!(" ({label})"));
                    }
                    if let Some(help) = err.help {
                        msg.push_str(&format!(" — {help}"));
                    }
                    c.detail(msg);
                }
            },
            Err(err) => {
                broken += 1;
                c.detail(format!("{label_name}: cannot read: {err}"));
            }
        }
    }
    if broken > 0 {
        c.raise(Status::Fail);
        c.summary = format!("{broken} of {} config file(s) do not parse", files.len());
        c.hint("A file that does not parse is ignored as a whole: the program runs on defaults. Fix the line shown above.");
    } else {
        c.summary = format!("{} config file(s) parse", files.len());
    }
    c
}

/// 1-based line and column of a byte offset.
fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_file_is_named_with_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let conchy = dir.path().join("conchy");
        std::fs::create_dir_all(&conchy).unwrap();
        std::fs::write(conchy.join("shell.kdl"), "bar {\n    height 32\n}\n").unwrap();
        std::fs::write(conchy.join("wm.kdl"), "layout {\n    gaps 16\n\n").unwrap();
        std::fs::write(conchy.join("notes.txt"), "not kdl {").unwrap();
        let ctx = Ctx::fake(
            dir.path(),
            &[("XDG_CONFIG_HOME", dir.path().to_str().unwrap())],
        );
        let c = check(&ctx);
        assert_eq!(c.status, Status::Fail, "{c:?}");
        assert_eq!(c.summary, "1 of 2 config file(s) do not parse");
        assert!(c.details.iter().any(|d| d == "shell.kdl: ok"));
        assert!(c.details.iter().any(|d| d.starts_with("wm.kdl:")), "{c:?}");
    }

    #[test]
    fn no_config_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::fake(
            dir.path(),
            &[("XDG_CONFIG_HOME", dir.path().to_str().unwrap())],
        );
        assert_eq!(check(&ctx).status, Status::Info);
    }

    #[test]
    fn offsets_become_lines_and_columns() {
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
        assert_eq!(line_col("ab", 0), (1, 1));
    }
}
