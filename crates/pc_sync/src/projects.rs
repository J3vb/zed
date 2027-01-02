//! Which folder on this PC is the same project as a folder on the other PC.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use collections::HashMap;
use serde::{Deserialize, Serialize};
use util::{
    command::{Stdio, new_command},
    path_list::PathList,
};

/// A folder of a project, named in a way that both PCs understand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolder {
    /// The Git address when there is one, otherwise the PC and the folder on it.
    pub key: String,
    /// How this project was called before it had a Git address.
    pub old_keys: Vec<String>,
    pub name: String,
    pub git_address: Option<String>,
    /// The folder inside the repository, with forward slashes.
    pub inside: String,
}

impl ProjectFolder {
    fn repository_key(&self) -> &str {
        self.key.split('#').next().unwrap_or(&self.key)
    }
}

/// Whether these are the folders of one project, on whichever PC.
pub fn is_same_project(one: &[ProjectFolder], other: &[ProjectFolder]) -> bool {
    one.len() == other.len()
        && one.iter().zip(other).all(|(one, other)| {
            one.key == other.key
                || one.old_keys.contains(&other.key)
                || other.old_keys.contains(&one.key)
        })
}

/// The folders on this PC of the projects that the other PC knows too.
#[derive(Clone, Debug, Default)]
pub struct KnownFolders {
    by_key: HashMap<String, PathBuf>,
}

impl KnownFolders {
    pub fn new(folders: impl IntoIterator<Item = (String, PathBuf)>) -> Self {
        Self {
            by_key: folders.into_iter().collect(),
        }
    }

    pub fn insert(&mut self, key: String, path: PathBuf) -> bool {
        self.by_key.insert(key, path.clone()) != Some(path)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &PathBuf)> {
        self.by_key.iter()
    }

    /// The folders of a project that both PCs know, when they exist.
    pub fn find(&self, folders: &[ProjectFolder]) -> Option<PathList> {
        let paths = folders
            .iter()
            .map(|folder| {
                std::iter::once(&folder.key)
                    .chain(&folder.old_keys)
                    .find_map(|key| self.by_key.get(key))
                    .filter(|path| path.is_dir())
            })
            .collect::<Option<Vec<&PathBuf>>>()?;
        (!paths.is_empty()).then(|| PathList::new(&paths))
    }

    fn git_key_of(&self, path: &Path) -> Option<String> {
        self.by_key
            .iter()
            .filter(|(key, known)| known.as_path() == path && key.starts_with("git:"))
            .map(|(key, _)| key.clone())
            .min()
    }

    fn keys_of(&self, path: &Path) -> Vec<String> {
        let mut keys: Vec<String> = self
            .by_key
            .iter()
            .filter(|(key, known)| known.as_path() == path && key.starts_with("pc:"))
            .map(|(key, _)| key.clone())
            .collect();
        keys.sort();
        keys
    }

    /// Reads the Git settings of `path`, so call this in the background.
    pub fn describe(&self, path: &Path, this_pc: &str) -> ProjectFolder {
        let name = path
            .file_name()
            .map_or_else(|| "Project".into(), |name| name.to_string_lossy().into());
        let old_keys = self.keys_of(path);
        let from_git = find_repository(path).and_then(|root| {
            let (address, repository) = shared_address(&git_remote(&root)?)?;
            let inside = path
                .strip_prefix(&root)
                .ok()?
                .components()
                .map(|part| part.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()?
                .join("/");
            let key = if inside.is_empty() {
                format!("git:{repository}")
            } else {
                format!("git:{repository}#{inside}")
            };
            Some((key, address, inside))
        });
        let own_key = format!("pc:{this_pc}:{}", path.display());
        match from_git {
            Some((key, address, inside)) => ProjectFolder {
                key,
                old_keys: if old_keys.is_empty() {
                    vec![own_key]
                } else {
                    old_keys
                },
                name,
                git_address: Some(address),
                inside,
            },
            // The other PC can know the Git address before this folder is in Git.
            None => ProjectFolder {
                key: self
                    .git_key_of(path)
                    .or_else(|| old_keys.iter().find(|key| **key != own_key).cloned())
                    .unwrap_or(own_key),
                old_keys: Vec::new(),
                name,
                git_address: None,
                inside: String::new(),
            },
        }
    }

    /// The folder of a project on this PC. A project that is new here gets a
    /// free name in `projects_folder`; nothing is created yet.
    pub fn path_for(&mut self, folder: &ProjectFolder, projects_folder: &Path) -> Result<PathBuf> {
        if let Some(path) = std::iter::once(&folder.key)
            .chain(&folder.old_keys)
            .find_map(|key| self.by_key.get(key))
            .cloned()
        {
            self.by_key.insert(folder.key.clone(), path.clone());
            return Ok(path);
        }
        let inside = PathBuf::from(&folder.inside);
        anyhow::ensure!(
            !folder.inside.contains(['\\', ':'])
                && inside
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))),
            "a project folder that is not safe"
        );
        let repository_key = folder.repository_key().to_string();
        let root = match self.by_key.get(&repository_key) {
            Some(root) => root.clone(),
            None => {
                let name = match &folder.git_address {
                    Some(address) => repository_name(address),
                    None => folder.name.clone(),
                };
                let name = safe_name(&name);
                let root = (1..1000)
                    .map(|number| match number {
                        1 => projects_folder.join(&name),
                        number => projects_folder.join(format!("{name}-{number}")),
                    })
                    .find(|path| {
                        let is_same_repository = folder.git_address.is_some()
                            && path.join(".git").exists()
                            && self.describe(path, "").key == repository_key;
                        is_same_repository
                            || (!path.exists() && !self.by_key.values().any(|known| known == path))
                    })
                    .context("no free folder for the project")?;
                self.by_key.insert(repository_key, root.clone());
                root
            }
        };
        let path = if folder.inside.is_empty() {
            root
        } else {
            root.join(inside)
        };
        self.by_key.insert(folder.key.clone(), path.clone());
        Ok(path)
    }
}

/// Makes sure that the project is on this PC. Zed never pulls into a folder that
/// already has something in it.
pub async fn get_project(folder: &ProjectFolder, path: &Path) -> Result<()> {
    let mut root = path.to_path_buf();
    for _ in folder.inside.split('/').filter(|part| !part.is_empty()) {
        root.pop();
    }
    let is_empty = match fs::read_dir(&root) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => {
            fs::create_dir_all(&root)
                .with_context(|| format!("making the folder {}", root.display()))?;
            true
        }
    };
    let Some(address) = &folder.git_address else {
        return Ok(());
    };
    if !is_empty {
        return Ok(());
    }
    anyhow::ensure!(
        is_safe_address(address),
        "a Git address that Zed does not trust"
    );
    let output = new_command("git")
        .args(["clone", "--quiet", "--", address])
        .arg(&root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null())
        .output()
        .await
        .context("Git does not start on this PC")?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let error = error.lines().last().unwrap_or("Git gave no reason").trim();
        bail!("{error}");
    }
    Ok(())
}

pub fn find_repository(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|folder| folder.join(".git").exists())
        .map(Path::to_path_buf)
}

fn git_remote(root: &Path) -> Option<String> {
    let git = root.join(".git");
    let git = if git.is_file() {
        let text = fs::read_to_string(&git).ok()?;
        let folder = root.join(text.trim().strip_prefix("gitdir:")?.trim());
        match fs::read_to_string(folder.join("commondir")) {
            Ok(common) => folder.join(common.trim()),
            Err(_) => folder,
        }
    } else {
        git
    };
    remote_from_config(&fs::read_to_string(git.join("config")).ok()?)
}

fn remote_from_config(config: &str) -> Option<String> {
    let mut remote = None;
    let mut first = None;
    for line in config.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[') {
            remote = section
                .strip_prefix("remote \"")
                .and_then(|section| section.split('"').next());
        } else if let Some(name) = remote
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let value = value.trim().trim_matches('"').to_string();
            if name == "origin" {
                return Some(value);
            }
            first.get_or_insert(value);
        }
    }
    first
}

/// The address without any login in it, and the name under which both PCs know
/// the repository. Addresses that only work on one PC give nothing.
fn shared_address(address: &str) -> Option<(String, String)> {
    let (scheme, user, host_and_path) = match address.split_once("://") {
        Some((scheme, rest)) => {
            let scheme = scheme.to_ascii_lowercase();
            let host_end = rest.find('/')?;
            let (host, path) = rest.split_at(host_end);
            let (login, host) = match host.rsplit_once('@') {
                Some((login, host)) => (Some(login), host),
                None => (None, host),
            };
            let user = match scheme.as_str() {
                "http" | "https" => None,
                "ssh" => login.and_then(|login| login.split(':').next()),
                _ => return None,
            };
            (Some(scheme), user, format!("{host}{path}"))
        }
        None => {
            let (login, path) = address.split_once(':')?;
            let (user, host) = login.split_once('@')?;
            if host.is_empty() || host.contains(['/', '\\']) {
                return None;
            }
            (
                None,
                Some(user),
                format!("{host}/{}", path.trim_start_matches('/')),
            )
        }
    };
    let address = match (scheme, user) {
        (Some(scheme), Some(user)) => format!("{scheme}://{user}@{host_and_path}"),
        (Some(scheme), None) => format!("{scheme}://{host_and_path}"),
        (None, _) => address.to_string(),
    };
    let name = host_and_path
        .split(['?', '#'])
        .next()?
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_lowercase();
    // The port only says how to get there, and differs between http and ssh.
    let (host, path) = name.split_once('/')?;
    let host = host.split(':').next()?;
    is_safe_address(&address).then(|| (address, format!("{host}/{path}")))
}

fn is_safe_address(address: &str) -> bool {
    let has_known_scheme = ["https://", "http://", "ssh://"]
        .iter()
        .any(|scheme| address.starts_with(scheme));
    let is_short_ssh = !address.contains("::")
        && !address.starts_with('-')
        && address
            .split_once(':')
            .is_some_and(|(login, _)| login.contains('@') && !login.contains('/'));
    (has_known_scheme || is_short_ssh) && !address.contains(char::is_control)
}

fn repository_name(address: &str) -> String {
    address
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("project")
        .to_string()
}

fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|character| match character {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            character if character.is_control() => '-',
            character => character,
        })
        .collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() {
        "project".into()
    } else {
        name.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_repository_has_one_name_and_no_login() {
        for (address, shared) in [
            (
                "https://github.com/Someone/App.git",
                "https://github.com/Someone/App.git",
            ),
            (
                "https://someone:<token>@github.com/Someone/App.git",
                "https://github.com/Someone/App.git",
            ),
            (
                "git@github.com:Someone/App.git",
                "git@github.com:Someone/App.git",
            ),
            (
                "ssh://git:<password>@github.com:22/Someone/App/",
                "ssh://git@github.com:22/Someone/App/",
            ),
        ] {
            assert_eq!(
                shared_address(address),
                Some((shared.into(), "github.com/someone/app".into())),
                "{address}"
            );
        }
        for address in [
            "ext::sh -c anything",
            "/home/someone/app",
            "D:\\Repos\\app",
            "file:///home/app",
            "--upload-pack=x@y:z",
        ] {
            assert_eq!(shared_address(address), None, "{address}");
        }
    }

    #[test]
    fn the_origin_remote_wins() {
        let config = "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://a.example/up.git\n\
                      [remote \"origin\"]\n\turl = https://a.example/own.git\n\tfetch = +refs\n";
        assert_eq!(
            remote_from_config(config).as_deref(),
            Some("https://a.example/own.git")
        );
    }

    #[test]
    fn finds_or_makes_a_folder_for_a_project() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let own = temp.path().join("own");
        fs::create_dir_all(own.join("app/.git"))?;
        fs::create_dir_all(own.join("app/part"))?;
        fs::write(
            own.join("app/.git/config"),
            "[remote \"origin\"]\nurl = https://a.example/x/app.git\n",
        )?;
        fs::create_dir_all(own.join("plain"))?;
        let sender = KnownFolders::default();
        let app = sender.describe(&own.join("app"), "one");
        let part = sender.describe(&own.join("app/part"), "one");
        let plain = sender.describe(&own.join("plain"), "one");
        assert_eq!(app.key, "git:a.example/x/app");
        assert_eq!(part.key, "git:a.example/x/app#part");
        assert_eq!(plain.git_address, None);

        let projects = temp.path().join("projects");
        fs::create_dir_all(projects.join("plain"))?;
        let mut receiver = KnownFolders::default();
        assert_eq!(
            receiver.path_for(&part, &projects)?,
            projects.join("app/part")
        );
        assert_eq!(receiver.path_for(&app, &projects)?, projects.join("app"));
        let received = receiver.path_for(&plain, &projects)?;
        assert_eq!(received, projects.join("plain-2"));

        // It is still the same project when the receiver talks about it.
        fs::create_dir_all(&received)?;
        assert_eq!(receiver.describe(&received, "two").key, plain.key);

        // Later it gets a Git address: it stays in the folder that it has.
        fs::create_dir_all(own.join("plain/.git"))?;
        fs::write(
            own.join("plain/.git/config"),
            "[remote \"origin\"]\nurl = https://a.example/x/plain.git\n",
        )?;
        let plain = sender.describe(&own.join("plain"), "one");
        assert_eq!(receiver.path_for(&plain, &projects)?, received);
        // Both PCs use the new name, also when the receiver has no copy from Git yet.
        assert_eq!(receiver.describe(&received, "two").key, plain.key);
        Ok(())
    }
}
