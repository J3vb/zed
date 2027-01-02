use crate::git::Git;
use anyhow::{Context as _, Result, anyhow, bail};
use futures::AsyncReadExt as _;
use http_client::{AsyncBody, HttpClient, Method, Request, StatusCode};
use serde::Deserialize;
use std::{path::Path, sync::Arc};

const NAME_LIMIT: usize = 100;

/// The signed-in person. It has no `Debug`, so the token can't end up in a log.
#[derive(Clone)]
pub struct Account {
    pub login: String,
    pub(crate) name: Option<String>,
    pub(crate) id: u64,
    token: Arc<str>,
}

impl Account {
    #[cfg(test)]
    pub(crate) fn for_test(login: &str) -> Self {
        Self {
            login: login.into(),
            name: None,
            id: 7,
            token: "fake-token".into(),
        }
    }

    /// The address that GitHub gives to people who keep theirs private.
    pub(crate) fn email(&self) -> String {
        format!("{}+{}@users.noreply.github.com", self.id, self.login)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameOnGitHub {
    Free,
    Empty { private: bool },
    HasFiles,
}

#[derive(Clone)]
pub struct GitHub {
    http_client: Arc<dyn HttpClient>,
    api_address: String,
    web_address: String,
}

/// The sign-in in the form that `git credential` reads and writes.
struct SavedSignIn {
    text: String,
    token: Arc<str>,
}

impl GitHub {
    pub fn new(http_client: Arc<dyn HttpClient>) -> Self {
        Self {
            http_client,
            api_address: "https://api.github.com".into(),
            web_address: "https://github.com".into(),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(http_client: Arc<dyn HttpClient>, web_address: String) -> Self {
        Self {
            http_client,
            api_address: "https://api.github.com".into(),
            web_address,
        }
    }

    pub fn page(&self, login: &str, name: &str) -> String {
        format!("{}/{login}/{name}", self.web_address)
    }

    /// The account of the sign-in that Git already has on this PC. It never
    /// opens a window.
    pub async fn account(&self) -> Result<Option<Account>> {
        let Some(sign_in) = saved_sign_in(false).await? else {
            return Ok(None);
        };
        self.account_for(&sign_in).await
    }

    /// Lets Git's own sign-in program open the browser.
    pub async fn sign_in(&self) -> Result<Account> {
        // A sign-in that no longer works must go first, or it comes back.
        if let Some(sign_in) = saved_sign_in(false).await? {
            if let Some(account) = self.account_for(&sign_in).await? {
                return Ok(account);
            }
            credential("reject", &sign_in.text, false).await?;
        }
        let sign_in = saved_sign_in(true).await?.context(
            "Git has no program to sign in with on this PC. Git for Windows brings one along.",
        )?;
        let account = self
            .account_for(&sign_in)
            .await?
            .context("GitHub did not accept the sign-in. Try again.")?;
        credential("approve", &sign_in.text, false).await?;
        Ok(account)
    }

    async fn account_for(&self, sign_in: &SavedSignIn) -> Result<Option<Account>> {
        #[derive(Deserialize)]
        struct User {
            login: String,
            id: u64,
            name: Option<String>,
        }
        let (status, body) = self
            .request(Method::GET, "/user", &sign_in.token, None)
            .await?;
        if status == StatusCode::UNAUTHORIZED {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(unexpected(status, &body));
        }
        let user: User = serde_json::from_str(&body).context("GitHub gave an unexpected answer")?;
        Ok(Some(Account {
            login: user.login,
            id: user.id,
            name: user.name.filter(|name| !name.trim().is_empty()),
            token: sign_in.token.clone(),
        }))
    }

    pub async fn look_up(&self, account: &Account, name: &str) -> Result<NameOnGitHub> {
        #[derive(Deserialize)]
        struct Repository {
            private: bool,
        }
        let address = format!("/repos/{}/{name}", account.login);
        let (status, body) = self
            .request(Method::GET, &address, &account.token, None)
            .await?;
        // A renamed project leaves a redirect behind, and its old name is free.
        if status == StatusCode::NOT_FOUND || status.is_redirection() {
            return Ok(NameOnGitHub::Free);
        }
        if !status.is_success() {
            return Err(unexpected(status, &body));
        }
        let repository: Repository =
            serde_json::from_str(&body).context("GitHub gave an unexpected answer")?;
        let (status, body) = self
            .request(
                Method::GET,
                &format!("{address}/commits?per_page=1"),
                &account.token,
                None,
            )
            .await?;
        if status == StatusCode::CONFLICT {
            Ok(NameOnGitHub::Empty {
                private: repository.private,
            })
        } else if status.is_success() {
            Ok(NameOnGitHub::HasFiles)
        } else {
            Err(unexpected(status, &body))
        }
    }

    pub(crate) async fn create(&self, account: &Account, name: &str, private: bool) -> Result<()> {
        let body = serde_json::json!({ "name": name, "private": private }).to_string();
        let (status, body) = self
            .request(Method::POST, "/user/repos", &account.token, Some(body))
            .await?;
        match status {
            status if status.is_success() => Ok(()),
            StatusCode::UNPROCESSABLE_ENTITY => {
                bail!("GitHub did not accept the name {name}. It may already be in use.")
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
                bail!("This GitHub sign-in may not make new projects.")
            }
            _ => Err(unexpected(status, &body)),
        }
    }

    async fn request(
        &self,
        method: Method,
        address: &str,
        token: &str,
        body: Option<String>,
    ) -> Result<(StatusCode, String)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("{}{address}", self.api_address))
            .header("Accept", "application/vnd.github+json")
            .header("Content-Type", "application/json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("Authorization", format!("Bearer {token}"))
            .body(body.map_or_else(AsyncBody::empty, AsyncBody::from))
            // The error could repeat the header with the token.
            .map_err(|_| anyhow!("The saved GitHub sign-in can't be used. Sign in again."))?;
        let mut response = self
            .http_client
            .send(request)
            .await
            .context("GitHub can't be reached. Check your internet connection.")?;
        let mut body = String::new();
        response
            .body_mut()
            .read_to_string(&mut body)
            .await
            .context("The connection to GitHub was lost.")?;
        Ok((response.status(), body))
    }
}

fn unexpected(status: StatusCode, body: &str) -> anyhow::Error {
    #[derive(Deserialize)]
    struct Message {
        message: String,
    }
    match serde_json::from_str::<Message>(body) {
        Ok(Message { message }) => anyhow!("GitHub says: {message}"),
        Err(_) => anyhow!("GitHub gave an unexpected answer ({status})."),
    }
}

async fn credential(action: &str, input: &str, may_open_window: bool) -> Result<Option<String>> {
    // Outside of any project, so that a project's own settings can't choose
    // which program gets to see the sign-in.
    let directory = tempfile::tempdir()?;
    let mut git = Git::new(directory.path());
    if !may_open_window {
        git = git.without_windows();
    }
    let (status, output, _) = git
        .output(&["credential", action], input.as_bytes())
        .await?;
    Ok(status
        .success()
        .then(|| String::from_utf8_lossy(&output).into_owned()))
}

async fn saved_sign_in(may_open_window: bool) -> Result<Option<SavedSignIn>> {
    let Some(text) = credential(
        "fill",
        "protocol=https\nhost=github.com\n\n",
        may_open_window,
    )
    .await?
    else {
        return Ok(None);
    };
    let token = text
        .lines()
        .find_map(|line| line.strip_prefix("password="))
        .filter(|token| !token.is_empty())
        .map(Arc::from);
    Ok(token.map(|token| SavedSignIn { text, token }))
}

/// A name that GitHub accepts, made from the name of the folder.
pub fn name_for_folder(path: &Path) -> String {
    let folder = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut name = String::new();
    for character in folder.trim().chars().take(NAME_LIMIT) {
        if character.is_ascii_alphanumeric() || "-_.".contains(character) {
            name.push(character);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    name.trim_matches('-').trim_end_matches(".git").to_string()
}

pub fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("Give it a name.")
    } else if name.len() > NAME_LIMIT {
        Some("The name can have 100 characters at most.")
    } else if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
    {
        Some("Use only letters, numbers, and - _ . in the name.")
    } else if name == "." || name == ".." || name.ends_with(".git") {
        Some("GitHub does not accept this name.")
    } else {
        None
    }
}
