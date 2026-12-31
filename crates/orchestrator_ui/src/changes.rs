//! Reads the changes of a task, which can come from the other PC as text.

use orchestrator::worktree::NOT_ALL_CHANGES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineKind {
    /// The path of a file, above its lines.
    File,
    Same,
    Added,
    Removed,
    /// Lines that did not change are left out here.
    Gap,
    /// Something Git says about the file, such as that it is not text.
    Remark,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct File {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    /// The place of its first line.
    pub line: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    pub files: Vec<File>,
    pub lines: Vec<Line>,
    /// There are more changes than these.
    pub is_cut_off: bool,
}

fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> Line {
    Line {
        kind,
        old,
        new,
        text: text.replace('\t', "    ").trim_end_matches('\r').into(),
    }
}

/// From "@@ -18,6 +18,11 @@".
fn hunk_start(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.strip_prefix("@@ -")?.split(' ');
    let number = |part: &str| part.split(',').next()?.parse().ok();
    let old = number(parts.next()?)?;
    let new = number(parts.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

/// Without the quotes that Git puts around an unusual name.
fn path_of(text: &str, prefix: &str) -> Option<String> {
    let text = text.trim_end_matches('\t').trim_matches('"');
    Some(text.strip_prefix(prefix)?.to_string())
}

impl Changes {
    pub fn read(text: &str) -> Self {
        let mut changes = Self::default();
        let mut old = 0;
        let mut new = 0;
        let mut in_hunk = false;
        for raw in text.split('\n') {
            if raw == NOT_ALL_CHANGES {
                changes.is_cut_off = true;
                changes.lines.push(line(LineKind::Gap, None, None, ""));
                changes.lines.push(line(
                    LineKind::Remark,
                    None,
                    None,
                    "This task changed more than Zed can show. Look at the rest in its worktree",
                ));
                continue;
            }
            if let Some(names) = raw.strip_prefix("diff --git ") {
                in_hunk = false;
                // Both names are the same, because renames are off.
                let path = names
                    .get(names.len() / 2 + 1..)
                    .and_then(|name| path_of(name, "b/"))
                    .unwrap_or_else(|| names.to_string());
                changes.files.push(File {
                    path: path.clone(),
                    added: 0,
                    removed: 0,
                    line: changes.lines.len(),
                });
                changes.lines.push(line(LineKind::File, None, None, &path));
                continue;
            }
            let Some(file) = changes.files.last_mut() else {
                continue;
            };
            if let Some(start) = hunk_start(raw) {
                if in_hunk || start.0 > 1 {
                    changes.lines.push(line(LineKind::Gap, None, None, ""));
                }
                (old, new) = start;
                in_hunk = true;
                continue;
            }
            if !in_hunk {
                let remark = if raw.starts_with("Binary files") {
                    "Not a text file"
                } else if raw.starts_with("deleted file") {
                    "Deleted"
                } else {
                    continue;
                };
                changes
                    .lines
                    .push(line(LineKind::Remark, None, None, remark));
                continue;
            }
            let next = match raw.split_at_checked(1) {
                Some(("+", rest)) => {
                    file.added += 1;
                    new += 1;
                    line(LineKind::Added, None, Some(new - 1), rest)
                }
                Some(("-", rest)) => {
                    file.removed += 1;
                    old += 1;
                    line(LineKind::Removed, Some(old - 1), None, rest)
                }
                Some((" ", rest)) => {
                    old += 1;
                    new += 1;
                    line(LineKind::Same, Some(old - 1), Some(new - 1), rest)
                }
                _ => continue,
            };
            changes.lines.push(next);
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "diff --git a/src/my index.rs b/src/my index.rs
index 111..222 100644
--- a/src/my index.rs
+++ b/src/my index.rs
@@ -18,3 +18,4 @@ impl Index {
 fn search() {
-    old
+    new
+    --- not a header
 }
@@ -40 +41 @@
-a
+b
\\ No newline at end of file
diff --git a/cover.png b/cover.png
new file mode 100644
index 000..333
Binary files /dev/null and b/cover.png differ
";

    #[test]
    fn test_read() {
        let changes = Changes::read(TEXT);
        let files: Vec<_> = changes
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.added, file.removed, file.line))
            .collect();
        assert_eq!(
            files,
            [("src/my index.rs", 3, 2, 0), ("cover.png", 0, 0, 10)]
        );
        let lines: Vec<_> = changes
            .lines
            .iter()
            .map(|line| (line.kind, line.old, line.new, line.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (LineKind::File, None, None, "src/my index.rs"),
                (LineKind::Gap, None, None, ""),
                (LineKind::Same, Some(18), Some(18), "fn search() {"),
                (LineKind::Removed, Some(19), None, "    old"),
                (LineKind::Added, None, Some(19), "    new"),
                (LineKind::Added, None, Some(20), "    --- not a header"),
                (LineKind::Same, Some(20), Some(21), "}"),
                (LineKind::Gap, None, None, ""),
                (LineKind::Removed, Some(40), None, "a"),
                (LineKind::Added, None, Some(41), "b"),
                (LineKind::File, None, None, "cover.png"),
                (LineKind::Remark, None, None, "Not a text file"),
            ]
        );
        assert!(!changes.is_cut_off);
        assert_eq!(Changes::read(""), Changes::default());

        let changes = Changes::read(&format!("{TEXT}{NOT_ALL_CHANGES}"));
        assert!(changes.is_cut_off);
        assert_eq!(
            changes.lines.last().map(|line| line.kind),
            Some(LineKind::Remark)
        );
    }
}
