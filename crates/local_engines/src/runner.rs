//! Starts Basalt or Ollama with one model in memory.

use std::{
    fs::File,
    io::Read as _,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use collections::BTreeMap;
use futures::{FutureExt as _, future::BoxFuture};
use http_client::HttpClient;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use util::{
    ResultExt as _,
    command::{Stdio, new_std_command},
};

use crate::{
    Endpoint, EngineProcess, OtherEngine, RunningEngine, StartEngine, ask, clean_environment,
    install::engine_dir, make_private, model_files::is_split, packs::pack_for, wait,
};

/// Basalt's own advice for the models it runs.
const DEFAULT_CONTEXT: u64 = 262_144;
/// Ollama reserves the whole context for every chat, so less when it is not chosen.
const OLLAMA_CONTEXT: u64 = 65_536;
/// Answers this many chats at the same time, like llama.cpp does by itself.
const PARALLEL_CHATS: u64 = 4;
/// A model of 100 GB from a slow disk.
const LOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(300);

#[derive(Clone)]
pub struct Runner {
    http_client: Arc<dyn HttpClient>,
    context_sizes: BTreeMap<String, u64>,
}

impl Runner {
    pub fn new(http_client: Arc<dyn HttpClient>, context_sizes: BTreeMap<String, u64>) -> Self {
        Self {
            http_client,
            context_sizes,
        }
    }

    async fn start_engine(
        self,
        engine: OtherEngine,
        model: String,
        model_file: Option<PathBuf>,
    ) -> Result<RunningEngine> {
        ensure!(
            engine.is_installed(),
            "{} isn't installed. Install it on the Server tab.",
            engine.name()
        );
        let context = self.context_sizes.get(&model).copied();
        match engine {
            OtherEngine::Basalt => self.start_basalt(&model, context).await,
            OtherEngine::Ollama => {
                let model_file = model_file.context("Zed can't find the file of this model")?;
                self.start_ollama(&model_file, context).await
            }
        }
    }

    async fn start_basalt(&self, model: &str, context: Option<u64>) -> Result<RunningEngine> {
        let pack = pack_for(model).context("Basalt can't run this model")?;
        ensure!(
            pack.is_downloaded(),
            "Download the model file for Basalt first, in the settings of this model."
        );
        let config = json!({
            "version": 2,
            "models": [{
                "model": pack.path(),
                "alias": pack.model,
                "gpu": 0,
                "kv": "int8",
                "max-context": context.unwrap_or(DEFAULT_CONTEXT).min(pack.max_context),
                "max-running": PARALLEL_CHATS,
                "vision": "dynamic",
            }],
            // Zed passes on requests of other computers, which may not read files here.
            "server": { "host": "127.0.0.1", "image-remote-only": true },
        });
        let folder = engine_dir(OtherEngine::Basalt);
        let config_file = folder.join("config.json");
        async_fs::write(&config_file, serde_json::to_vec_pretty(&config)?).await?;
        self.run_basalt(
            &OtherEngine::Basalt.program(),
            &["--config".into(), config_file.into()],
            pack.model,
            &folder,
        )
        .await
    }

    async fn run_basalt(
        &self,
        program: &Path,
        arguments: &[std::ffi::OsString],
        model: &str,
        folder: &Path,
    ) -> Result<RunningEngine> {
        let port = free_port()?;
        // Basalt only takes a key from a file or from its arguments, which every program
        // can see. So this is not the user's key, but one for this start alone.
        let api_key: Arc<str> = Arc::from(format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ));
        make_private(folder);
        let key_file = RemovedFile(folder.join("start.key"));
        async_fs::write(&key_file.0, api_key.as_bytes()).await?;

        let log = folder.join("basalt.log");
        let mut command = new_std_command(program);
        clean_environment(&mut command);
        command
            .arg("serve")
            .args(arguments)
            .arg("--port")
            .arg(port.to_string())
            .arg("--api-key-file")
            .arg(&key_file.0)
            .current_dir(folder)
            .env("PYTHONUTF8", "1")
            .env("BASALT_LOG_COLORS", "off");
        let mut process = spawn(command, &log)?;
        let endpoint = Endpoint {
            api_url: format!("http://127.0.0.1:{port}"),
            api_key: Some(api_key),
            model: model.to_string(),
        };
        let started = Instant::now();
        loop {
            self.check(&mut process, OtherEngine::Basalt, &log, started)?;
            if let Ok(health) = self.ask(&endpoint, "/health", None).await
                && health.get("loaded").and_then(Value::as_bool) == Some(true)
            {
                break;
            }
            wait(POLL_INTERVAL).await;
        }
        drop(key_file);
        let props = self.ask(&endpoint, "/props", None).await?;
        Ok(RunningEngine {
            endpoint,
            props,
            process: Some(process),
        })
    }

    async fn start_ollama(&self, model_file: &Path, context: Option<u64>) -> Result<RunningEngine> {
        ensure!(
            !is_split(model_file),
            "This model is divided over several files, which Ollama can't use."
        );
        self.run_ollama(
            &OtherEngine::Ollama.program(),
            model_file,
            context,
            &engine_dir(OtherEngine::Ollama),
        )
        .await
    }

    async fn run_ollama(
        &self,
        program: &Path,
        model_file: &Path,
        context: Option<u64>,
        folder: &Path,
    ) -> Result<RunningEngine> {
        make_private(folder);
        // A download of llama.cpp can be a link to the real file.
        let real_file = async_fs::canonicalize(model_file)
            .await
            .with_context(|| format!("Couldn't find {}", model_file.display()))?;
        let digest = digest_of(&real_file, &folder.join("checksums.json")).await?;
        let models = folder.join("models");
        link_model(&real_file, &digest, &models).await?;

        let context = context.unwrap_or(OLLAMA_CONTEXT);
        let port = free_port()?;
        let log = folder.join("ollama.log");
        let mut command = new_std_command(program);
        clean_environment(&mut command);
        command
            .arg("serve")
            .current_dir(folder)
            .env("OLLAMA_HOST", format!("127.0.0.1:{port}"))
            .env("OLLAMA_MODELS", &models)
            .env("OLLAMA_NUM_PARALLEL", parallel_chats(context).to_string())
            .env("OLLAMA_MAX_LOADED_MODELS", "1")
            // Zed stops the whole engine instead.
            .env("OLLAMA_KEEP_ALIVE", "-1")
            .env("OLLAMA_LOAD_TIMEOUT", "15m")
            .env("OLLAMA_NO_CLOUD", "1")
            .env("OLLAMA_NOHISTORY", "1");
        if cfg!(target_arch = "aarch64") {
            // The graphics card of this kind of laptop shares its memory.
            command.env("OLLAMA_IGPU_ENABLE", "1");
        }
        let mut process = spawn(command, &log)?;
        let name = format!("zed-{}", digest.get(..12).unwrap_or(&digest));
        let endpoint = Endpoint {
            api_url: format!("http://127.0.0.1:{port}"),
            api_key: None,
            model: name.clone(),
        };
        let started = Instant::now();
        while self.ask(&endpoint, "/api/version", None).await.is_err() {
            self.check(&mut process, OtherEngine::Ollama, &log, started)?;
            wait(POLL_INTERVAL).await;
        }
        let file_name = model_file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "model.gguf".into());
        self.ask(
            &endpoint,
            "/api/create",
            Some(json!({
                "model": name,
                "files": { file_name: format!("sha256:{digest}") },
                "parameters": { "num_ctx": context },
                "stream": false,
            })),
        )
        .await
        .context("Ollama doesn't take this model")?;
        let details = self
            .ask(&endpoint, "/api/show", Some(json!({ "model": name })))
            .await?;
        // Without a question, this only loads the model.
        {
            let load = self.ask(&endpoint, "/api/generate", Some(json!({ "model": name })));
            let mut load = pin!(load.fuse());
            loop {
                futures::select_biased! {
                    loaded = load => {
                        loaded.context("Ollama couldn't load this model")?;
                        break;
                    }
                    _ = pin!(wait(POLL_INTERVAL).fuse()) => {
                        self.check(&mut process, OtherEngine::Ollama, &log, started)?;
                    }
                }
            }
        }
        let loaded = self.ask(&endpoint, "/api/ps", None).await?;
        let context = loaded
            .pointer("/models/0/context_length")
            .and_then(Value::as_u64)
            .unwrap_or(context);
        Ok(RunningEngine {
            endpoint,
            props: ollama_props(&details, context),
            process: Some(process),
        })
    }

    fn check(
        &self,
        process: &mut EngineProcess,
        engine: OtherEngine,
        log: &Path,
        started: Instant,
    ) -> Result<()> {
        if let Some(status) = process.stopped() {
            match last_error(log) {
                Some(reason) => bail!("{reason}"),
                None => bail!("{} stopped ({status})", engine.name()),
            }
        }
        ensure!(
            started.elapsed() < LOAD_TIMEOUT,
            "{} took too long to start",
            engine.name()
        );
        Ok(())
    }

    async fn ask(&self, endpoint: &Endpoint, path: &str, body: Option<Value>) -> Result<Value> {
        ask(self.http_client.as_ref(), endpoint, path, body).await
    }
}

impl StartEngine for Runner {
    fn start(
        &self,
        engine: OtherEngine,
        model: &str,
        model_file: Option<PathBuf>,
    ) -> BoxFuture<'static, Result<RunningEngine>> {
        self.clone()
            .start_engine(engine, model.to_string(), model_file)
            .boxed()
    }
}

/// Describes a model of Ollama like llama.cpp would.
fn ollama_props(details: &Value, context: u64) -> Value {
    let can = |ability: &str| {
        details
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|abilities| abilities.iter().any(|found| found == ability))
    };
    let levels = details
        .pointer("/thinking/values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|level| level.is_string())
        .collect::<Vec<_>>();
    json!({
        "default_generation_settings": { "n_ctx": context },
        "modalities": { "vision": can("vision") },
        "chat_template": details.get("template"),
        "chat_template_caps": {
            "supports_tools": can("tools"),
            "supports_preserve_reasoning": can("thinking"),
            "reasoning_effort_levels": levels,
        },
    })
}

/// Removes a file when it is not needed anymore.
struct RemovedFile(PathBuf);

impl Drop for RemovedFile {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).log_err();
    }
}

fn spawn(command: std::process::Command, log: &Path) -> Result<EngineProcess> {
    let output = File::create(log)?;
    let errors = output.try_clone()?;
    Ok(EngineProcess::new(util::process::Child::spawn(
        command,
        Stdio::null(),
        output.into(),
        errors.into(),
    )?))
}

/// Chats of llama.cpp and Basalt share one context, but Ollama keeps a whole one free
/// for each of them. Only a computer that shares its memory has room for that.
fn parallel_chats(context: u64) -> u64 {
    let room = if cfg!(target_arch = "aarch64") {
        4 * DEFAULT_CONTEXT
    } else {
        DEFAULT_CONTEXT
    };
    (room / context.max(1)).clamp(1, PARALLEL_CHATS)
}

/// A port that no program uses at this moment.
pub fn free_port() -> Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port())
}

/// The line of a log that says what went wrong.
fn last_error(log: &Path) -> Option<String> {
    let log = std::fs::read(log).ok()?;
    let start = log.len().saturating_sub(16 * 1024);
    let text = String::from_utf8_lossy(log.get(start..)?).into_owned();
    let lines = || text.lines().rev().map(str::trim);
    lines()
        .find(|line| line.to_ascii_lowercase().contains("error"))
        .or_else(|| lines().find(|line| !line.is_empty()))
        .map(|line| line.chars().take(300).collect())
}

/// Lets Ollama use the file that is already there, instead of a copy.
async fn link_model(model_file: &Path, digest: &str, models: &Path) -> Result<()> {
    // Old links would keep a model on the disk after the user removed it.
    forget_models(models)?;
    let blobs = models.join("blobs");
    async_fs::create_dir_all(&blobs).await?;
    let link = blobs.join(format!("sha256-{digest}"));
    if let Err(error) = async_fs::hard_link(model_file, &link).await {
        log::info!("local engines: no hard link to the model: {error}");
        #[cfg(unix)]
        let linked = async_fs::unix::symlink(model_file, &link).await;
        #[cfg(windows)]
        let linked = async_fs::windows::symlink_file(model_file, &link).await;
        linked.context("Ollama can only use a model on the same drive as Zed's own files")?;
    }
    Ok(())
}

fn forget_models(models: &Path) -> Result<()> {
    match std::fs::remove_dir_all(models) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Removes the links of Ollama, so that removing a model also frees the disk.
pub fn forget_ollama_models() -> Result<()> {
    forget_models(&engine_dir(OtherEngine::Ollama).join("models"))
}

/// Removes only the links to models that the user removed, because Ollama can still
/// need the others.
pub fn forget_removed_ollama_models() -> Result<()> {
    forget_removed_models(&engine_dir(OtherEngine::Ollama))
}

fn forget_removed_models(folder: &Path) -> Result<()> {
    let known: BTreeMap<String, Checksum> = match std::fs::read(folder.join("checksums.json")) {
        Ok(text) => serde_json::from_slice(&text)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let (kept, removed): (Vec<_>, Vec<_>) = known
        .into_iter()
        .partition(|(file, _)| !matches!(Path::new(file).try_exists(), Ok(false)));
    for (_, checksum) in removed {
        if kept
            .iter()
            .any(|(_, other)| other.sha256 == checksum.sha256)
        {
            continue;
        }
        let link = folder
            .join("models")
            .join("blobs")
            .join(format!("sha256-{}", checksum.sha256));
        match std::fs::remove_file(&link) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Checksum {
    size: u64,
    modified: u64,
    sha256: String,
}

/// Ollama finds a model by its checksum, which takes long for a large file, so it is kept.
async fn digest_of(model_file: &Path, cache: &Path) -> Result<String> {
    let metadata = async_fs::metadata(model_file)
        .await
        .with_context(|| format!("Couldn't find {}", model_file.display()))?;
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let key = model_file.to_string_lossy().into_owned();
    let mut known: BTreeMap<String, Checksum> = match async_fs::read(cache).await {
        Ok(text) => serde_json::from_slice(&text).log_err().unwrap_or_default(),
        Err(_) => BTreeMap::default(),
    };
    if let Some(checksum) = known.get(&key)
        && checksum.size == metadata.len()
        && checksum.modified == modified
    {
        return Ok(checksum.sha256.clone());
    }
    let path = model_file.to_path_buf();
    let sha256 = smol::unblock(move || -> Result<String> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 4 * 1024 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(buffer.get(..count).unwrap_or_default());
        }
        Ok(format!("{:x}", hasher.finalize()))
    })
    .await?;
    known.insert(
        key,
        Checksum {
            size: metadata.len(),
            modified,
            sha256: sha256.clone(),
        },
    );
    async_fs::write(cache, serde_json::to_vec(&known)?).await?;
    Ok(sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_only_removed_models_lose_their_link() {
        let folder = tempfile::tempdir().expect("a folder");
        let models = folder.path().join("ours");
        let blobs = folder.path().join("models").join("blobs");
        std::fs::create_dir_all(&models).expect("a folder");
        smol::block_on(async {
            for name in ["kept", "removed", "twin", "twin-removed"] {
                let content = if name.starts_with("twin") {
                    "twin"
                } else {
                    name
                };
                let file = models.join(name);
                std::fs::write(&file, content).expect("a file");
                let digest = digest_of(&file, &folder.path().join("checksums.json"))
                    .await
                    .expect("a checksum");
                std::fs::create_dir_all(&blobs).expect("a folder");
                let link = blobs.join(format!("sha256-{digest}"));
                if !link.exists() {
                    std::fs::hard_link(&file, &link).expect("a link");
                }
            }
        });
        std::fs::remove_file(models.join("removed")).expect("it is gone");
        std::fs::remove_file(models.join("twin-removed")).expect("it is gone");

        forget_removed_models(folder.path()).expect("links are removed");
        let mut left = std::fs::read_dir(&blobs)
            .expect("the links")
            .map(|entry| std::fs::read_to_string(entry.expect("a link").path()).expect("text"))
            .collect::<Vec<_>>();
        left.sort();
        assert_eq!(left, ["kept", "twin"]);

        forget_removed_models(folder.path()).expect("nothing to do");
    }
}
