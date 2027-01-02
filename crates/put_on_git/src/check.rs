use crate::git::Git;
use anyhow::{Context as _, Result};
use futures::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, io::BufReader};
use second_brain::secrets::{ScanOptions, scan_filename, scan_text};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
};

/// GitHub refuses a push with a file larger than this.
pub const GITHUB_FILE_LIMIT: u64 = 100 * 1024 * 1024;
/// Reading larger text files for keys takes too long.
const SCAN_LIMIT: u64 = 20 * 1024 * 1024;

/// A finding that the person said is not a key. It holds only for this line in
/// this file, or for these versions of a file that is made for keys, so a change
/// is checked again.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Allowance {
    path: String,
    line: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    /// A file that is made for passwords or keys, such as `.env`.
    SecretFile {
        allowance: Allowance,
    },
    PossibleSecret {
        line: usize,
        /// The name in front of the value. The value itself is never kept.
        name: Option<String>,
        allowance: Allowance,
    },
    TooLarge {
        size: u64,
    },
    /// Another program has the file open, or it can't be read.
    Unreadable,
    /// A folder with its own Git. Its files would not go along.
    OtherGitFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub kind: ProblemKind,
}

impl Problem {
    pub fn allowance(&self) -> Option<&Allowance> {
        match &self.kind {
            ProblemKind::SecretFile { allowance }
            | ProblemKind::PossibleSecret { allowance, .. } => Some(allowance),
            _ => None,
        }
    }

    /// Whether only the person can say what must happen with the file.
    pub fn needs_choice(&self) -> bool {
        matches!(self.kind, ProblemKind::PossibleSecret { .. })
    }
}

/// A folder that tools make or fill, so it does not belong in Git.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LeftOutFolder {
    /// Every folder with this name.
    Named(String),
    /// Only the folder at this place.
    At(String),
}

impl LeftOutFolder {
    pub fn label(&self) -> &str {
        match self {
            Self::Named(label) | Self::At(label) => label,
        }
    }

    pub(crate) fn ignore_line(&self) -> String {
        match self {
            Self::Named(name) => format!("{name}/"),
            Self::At(path) => format!("{}/", ignore_line(path)),
        }
    }

    fn contains(&self, path: &str) -> bool {
        match self {
            Self::Named(name) => {
                let mut parts = path.split('/').rev();
                // The last part is the file itself.
                parts.next();
                parts.any(|part| part == name)
            }
            Self::At(folder) => path
                .strip_prefix(folder.as_str())
                .is_some_and(|rest| rest.starts_with('/')),
        }
    }
}

/// The line in `.gitignore` for one file or folder.
pub(crate) fn ignore_line(path: &str) -> String {
    let mut line = String::from("/");
    for character in path.trim_end_matches('/').chars() {
        if "\\*?[]".contains(character) {
            line.push('\\');
        }
        line.push(character);
    }
    if line.ends_with(' ') {
        line.insert(line.len() - 1, '\\');
    }
    line
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderCheck {
    /// The files that go into Git, without those that have a problem.
    pub files: Vec<String>,
    pub size: u64,
    /// Folders that are in the folder and are best left out.
    pub folders: Vec<LeftOutFolder>,
    pub problems: Vec<Problem>,
    /// Text files that are too large to look through for keys.
    pub not_looked_through: usize,
}

const ALWAYS_LEFT_OUT: &[&str] = &[
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".vs",
    ".gradle",
    ".next",
    "CMakeFiles",
];

/// Folder names that only hold made files next to such a project file.
const LEFT_OUT_NEXT_TO: &[(&[&str], &[&str])] = &[
    (&["target"], &["cargo.toml", "pom.xml"]),
    (&["dist", "build"], &["package.json"]),
    (&["build", "out"], &["cmakelists.txt"]),
    (&["build"], &["build.gradle", "build.gradle.kts"]),
    (&["bin", "obj"], &[".csproj", ".fsproj"]),
    (
        &["debug", "release", "x64", "x86", "win32", "arm64", "ipch"],
        &[".sln", ".slnx", ".vcxproj"],
    ),
];

fn folders_to_leave_out(paths: &[String]) -> Vec<LeftOutFolder> {
    let mut children: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut folders = BTreeSet::new();
    for path in paths {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        children.entry(parent).or_default().insert(name);
        let mut folder = parent;
        while !folder.is_empty() && folders.insert(folder) {
            folder = folder.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
    }

    let mut left_out = BTreeSet::new();
    for folder in &folders {
        let (parent, name) = folder.rsplit_once('/').unwrap_or(("", folder));
        if ALWAYS_LEFT_OUT.contains(&name) {
            left_out.insert(LeftOutFolder::Named(name.to_string()));
            continue;
        }
        let name = name.to_ascii_lowercase();
        let is_made = LEFT_OUT_NEXT_TO.iter().any(|(names, markers)| {
            names.contains(&name.as_str())
                && children.get(parent).is_some_and(|files| {
                    files.iter().any(|file| {
                        let file = file.to_ascii_lowercase();
                        markers.iter().any(|marker| {
                            file == *marker || { marker.starts_with('.') && file.ends_with(marker) }
                        })
                    })
                })
        });
        if is_made {
            left_out.insert(LeftOutFolder::At(folder.to_string()));
        }
    }

    let inside_another = |candidate: &LeftOutFolder| match candidate {
        LeftOutFolder::Named(_) => false,
        LeftOutFolder::At(path) => left_out
            .iter()
            .any(|other| other != candidate && other.contains(path)),
    };
    left_out
        .iter()
        .filter(|folder| !inside_another(folder))
        .cloned()
        .collect()
}

/// Looks at everything that would go into the first version, without changing
/// the folder. `kept_folders` are the folders that the person wants in Git
/// although they are best left out.
pub async fn check_folder(
    path: PathBuf,
    kept_folders: HashSet<LeftOutFolder>,
) -> Result<FolderCheck> {
    let paths = files_for_first_version(&path).await?;
    let folders = folders_to_leave_out(&paths);
    let mut check = FolderCheck::default();
    for file in paths {
        if folders
            .iter()
            .any(|folder| !kept_folders.contains(folder) && folder.contains(&file))
        {
            continue;
        }
        smol::future::yield_now().await;
        if let Some(folder) = file.strip_suffix('/') {
            check.problems.push(Problem {
                path: folder.to_string(),
                kind: ProblemKind::OtherGitFolder,
            });
            continue;
        }
        let absolute_path = path.join(&file);
        let metadata = match std::fs::symlink_metadata(&absolute_path) {
            Ok(metadata) => metadata,
            // It was removed since the list was made.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                check.problems.push(Problem {
                    path: file,
                    kind: ProblemKind::Unreadable,
                });
                continue;
            }
        };
        let problems = if metadata.len() > GITHUB_FILE_LIMIT {
            vec![ProblemKind::TooLarge {
                size: metadata.len(),
            }]
        } else if let Some(problem) = secret_file(&file) {
            vec![problem]
        } else if metadata.is_symlink() {
            // Git keeps where a link points to, not what is there.
            Vec::new()
        } else if metadata.len() > SCAN_LIMIT {
            match is_binary_file(&absolute_path) {
                Ok(is_binary) => {
                    check.not_looked_through += usize::from(!is_binary);
                    Vec::new()
                }
                Err(_) => vec![ProblemKind::Unreadable],
            }
        } else {
            match std::fs::read(&absolute_path) {
                Ok(content) => possible_secrets(&file, &content),
                Err(_) => vec![ProblemKind::Unreadable],
            }
        };
        if problems.is_empty() || problems.iter().all(is_choice) {
            check.size += metadata.len();
            check.files.push(file.clone());
        }
        check
            .problems
            .extend(problems.into_iter().map(|kind| Problem {
                path: file.clone(),
                kind,
            }));
    }
    // What the person must choose goes first.
    check
        .problems
        .sort_by_key(|problem| !problem.needs_choice());
    check.folders = folders;
    Ok(check)
}

fn is_choice(kind: &ProblemKind) -> bool {
    matches!(kind, ProblemKind::PossibleSecret { .. })
}

/// Git's own answer, so that every ignore rule counts. A folder without Git
/// gets a temporary one outside of it.
async fn files_for_first_version(path: &Path) -> Result<Vec<String>> {
    let list = [
        "ls-files",
        "-z",
        "--others",
        "--cached",
        "--exclude-standard",
    ];
    let files = if path.join(".git").exists() {
        Git::new(path).list(&list).await?
    } else {
        let temporary = tempfile::tempdir()?;
        Git::new(temporary.path())
            .run(&["init", "-q", "--template=", "."])
            .await?;
        let git_folder = temporary.path().join(".git");
        let git_folder = git_folder.to_str().context("The path is not valid text")?;
        let work_tree = path.to_str().context("The path is not valid text")?;
        let mut arguments = vec!["--git-dir", git_folder, "--work-tree", work_tree];
        arguments.extend(list);
        Git::new(path).list(&arguments).await?
    };
    Ok(files
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}

/// Looks through every version of every file up to `commit`, because all of
/// them go to GitHub.
pub async fn check_history(path: PathBuf, commit: String) -> Result<Vec<Problem>> {
    let git = Git::new(&path);
    let objects = git
        .run(&[
            "-c",
            "core.quotePath=false",
            "rev-list",
            "--objects",
            &commit,
        ])
        .await?;

    let mut running = git.spawn(&["cat-file", "--batch-command"])?;
    let child = running.child();
    let mut requests = child.stdin.take().context("Git has no input")?;
    let mut answers = BufReader::new(child.stdout.take().context("Git has no output")?);
    // The pipe must not fill up, and the exit status already tells of a failure.
    drop(child.stderr.take());

    let mut problems = Vec::new();
    let mut seen = HashSet::new();
    let mut secret_files: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in objects.lines() {
        let Some((object, file)) = line.split_once(' ') else {
            continue;
        };
        if file.is_empty() {
            continue;
        }
        requests
            .write_all(format!("info {object}\n").as_bytes())
            .await?;
        requests.flush().await?;
        let mut answer = String::new();
        answers.read_line(&mut answer).await?;
        let mut parts = answer.split_whitespace().skip(1);
        if parts.next() != Some("blob") {
            continue;
        }
        let size: u64 = parts
            .next()
            .and_then(|size| size.parse().ok())
            .context("Git gave an unexpected answer")?;

        let kinds = if size > GITHUB_FILE_LIMIT {
            vec![ProblemKind::TooLarge { size }]
        } else if secret_file(file).is_some() {
            secret_files
                .entry(file.to_string())
                .or_default()
                .insert(object.to_string());
            Vec::new()
        } else if size > SCAN_LIMIT {
            Vec::new()
        } else {
            requests
                .write_all(format!("contents {object}\n").as_bytes())
                .await?;
            requests.flush().await?;
            answer.clear();
            answers.read_line(&mut answer).await?;
            // The content ends with a line break that is not part of it.
            let mut content = vec![0; size as usize + 1];
            answers.read_exact(&mut content).await?;
            content.pop();
            possible_secrets(file, &content)
        };
        problems.extend(
            kinds
                .into_iter()
                .filter(|kind| match kind {
                    ProblemKind::PossibleSecret { allowance, .. } => seen.insert(allowance.clone()),
                    _ => true,
                })
                .map(|kind| Problem {
                    path: file.to_string(),
                    kind,
                }),
        );
    }
    drop(requests);
    anyhow::ensure!(
        running.status().await?.success(),
        "Git could not read the earlier versions."
    );
    problems.extend(secret_files.into_iter().map(|(path, versions)| {
        let versions = versions.into_iter().collect::<Vec<_>>().join(" ");
        Problem {
            kind: ProblemKind::SecretFile {
                allowance: allowance(&path, &versions),
            },
            path,
        }
    }));
    Ok(problems)
}

fn secret_file(path: &str) -> Option<ProblemKind> {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let is_example = name.starts_with(".env.")
        && [".example", ".sample", ".template", ".dist"]
            .iter()
            .any(|ending| name.ends_with(ending));
    if is_example || scan_filename(path).is_empty() {
        return None;
    }
    Some(ProblemKind::SecretFile {
        allowance: allowance(path, ""),
    })
}

fn allowance(path: &str, line: &str) -> Allowance {
    Allowance {
        path: path.to_string(),
        line: Sha256::digest(line.trim().as_bytes()).into(),
    }
}

fn is_binary_file(path: &Path) -> std::io::Result<bool> {
    use std::io::Read as _;
    let mut start = Vec::new();
    std::fs::File::open(path)?
        .take(8000)
        .read_to_end(&mut start)?;
    Ok(text(&start).is_none())
}

/// Old Windows tools write text as UTF-16, which looks like a binary file.
fn text(content: &[u8]) -> Option<String> {
    let wide = |read: fn([u8; 2]) -> u16| {
        let units = content
            .chunks_exact(2)
            .skip(1)
            .map(|pair| read([pair[0], pair[1]]))
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&units)
    };
    if content.starts_with(&[0xff, 0xfe]) {
        return Some(wide(u16::from_le_bytes));
    }
    if content.starts_with(&[0xfe, 0xff]) {
        return Some(wide(u16::from_be_bytes));
    }
    if content.iter().take(8000).any(|byte| *byte == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(content).into_owned())
}

fn possible_secrets(path: &str, content: &[u8]) -> Vec<ProblemKind> {
    let Some(text) = text(content) else {
        return Vec::new();
    };
    let findings = scan_text(&text, ScanOptions::default());
    if findings.is_empty() {
        return Vec::new();
    }
    let lines = text.lines().collect::<Vec<_>>();
    let mut seen = HashSet::new();
    let mut problems = Vec::new();
    for finding in findings {
        if !seen.insert(finding.line) {
            continue;
        }
        let line = finding
            .line
            .checked_sub(1)
            .and_then(|index| lines.get(index))
            .copied()
            .unwrap_or_default();
        let name = (finding.rule == "credential_assignment")
            .then(|| name_at(line, finding.column))
            .flatten();
        problems.push(ProblemKind::PossibleSecret {
            line: finding.line,
            name,
            allowance: allowance(path, line),
        });
    }
    problems
}

fn name_at(line: &str, column: usize) -> Option<String> {
    let name = line
        .get(column.checked_sub(1)?..)?
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || "_-.".contains(*character))
        .collect::<String>();
    (!name.is_empty() && name.len() <= 40).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_folders_to_leave_out() {
        let paths = [
            "Game.sln",
            "src/Main.vcxproj",
            "src/Debug/main.obj",
            "x64/Release/game.exe",
            ".vs/Game/v17/.suo",
            "web/package.json",
            "web/dist/index.js",
            "web/node_modules/a/build/b.js",
            "docs/build/how-to.md",
            "docs/x64/notes.md",
        ]
        .map(ToString::to_string);
        assert_eq!(
            folders_to_leave_out(&paths),
            [
                LeftOutFolder::Named(".vs".into()),
                LeftOutFolder::Named("node_modules".into()),
                LeftOutFolder::At("src/Debug".into()),
                LeftOutFolder::At("web/dist".into()),
                LeftOutFolder::At("x64".into()),
            ]
        );
    }

    #[test]
    fn test_possible_secrets_never_hold_the_value() {
        let value = ["wK7pQz", "93nVbT", "55xRmLc8"].concat();
        let content = format!("const a = 1;\nconst apiKey = \"{value}\";\n");
        let problems = possible_secrets("src/a.ts", content.as_bytes());
        let [ProblemKind::PossibleSecret { line, name, .. }] = problems.as_slice() else {
            panic!("expected one finding: {problems:?}");
        };
        assert_eq!((*line, name.as_deref()), (2, Some("apiKey")));
        assert!(!format!("{problems:?}").contains(&value));

        let wide = std::iter::once(0xfeff)
            .chain(content.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(possible_secrets("src/a.ts", &wide).len(), 1);
    }

    #[test]
    fn test_secret_file() {
        assert!(secret_file("server/.env").is_some());
        assert!(secret_file("server/.env.local").is_some());
        assert!(secret_file("server/.env.example").is_none());
        assert!(secret_file("src/environment.rs").is_none());
    }

    #[test]
    fn test_ignore_line() {
        assert_eq!(ignore_line("a [1]/b*.txt"), "/a \\[1\\]/b\\*.txt");
        assert_eq!(ignore_line("#notes "), "/#notes\\ ");
    }
}
