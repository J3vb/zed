use std::{
    ffi::{OsStr, OsString},
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use collections::BTreeMap;
use fs::{Fs, RemoveOptions};
use futures::{FutureExt as _, future::BoxFuture};
use http_client::{CustomHeaders, HttpClient};
use language_models::provider::llama_cpp::LlamaCppServerSettings;
use llama_cpp::{ModelAction, get_models, run_model_action};
use local_engines::{
    Endpoint, EngineProcess, OtherEngine, RunningEngine, ask,
    gateway::{Gateway, GatewayConfig, listen},
    runner::{Runner, free_port},
    wait,
};
use rand::{TryRngCore as _, rngs::OsRng};
use url::Url;
use util::{
    ResultExt as _,
    command::{Stdio, new_std_command},
    process::Child,
};

use crate::{
    local_engine_install::installed_program,
    local_model_templates::{ChatTemplate, templates_for_models_in},
};

const PROGRAM_NAME: &str = "llama-server";
const MAX_CHAT_CACHE_MIB: u64 = 20 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(250);

const SCRUBBED_SECRET_ENV_VARS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AZURE_OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "DEEPSEEK_API_KEY",
    "MISTRAL_API_KEY",
    "XAI_API_KEY",
    "GROQ_API_KEY",
    "ZED_CLIENT_CHECKSUM_SEED",
];

/// Everything that decides how Zed runs `llama-server`.
#[derive(Clone, PartialEq)]
pub(crate) struct EngineConfig {
    program: Option<PathBuf>,
    port: u16,
    models_dir: Option<PathBuf>,
    allow_network: bool,
    sleep_after_minutes: u64,
    remember_chats: bool,
    guess_repeated_text: bool,
    context_sizes: BTreeMap<String, u64>,
    /// The models that another engine runs.
    engines: BTreeMap<String, OtherEngine>,
    api_key: Option<Arc<str>>,
    is_speed_test: bool,
}

/// What `EngineConfig::prepare` found and wrote.
pub(crate) struct PreparedEngine {
    program: PathBuf,
    has_presets: bool,
    supported: SupportedOptions,
}

/// The port for all engines, which is open but doesn't answer yet.
pub(crate) struct PreparedGateway {
    pub gateway: Arc<Gateway>,
    pub serve: BoxFuture<'static, ()>,
    /// Where the gateway expects `llama-server`.
    pub llama_port: u16,
}

/// Options that an older `llama-server` refuses to start with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SupportedOptions {
    chat_cache: bool,
    guess_repeated_text: bool,
}

impl SupportedOptions {
    async fn detect(program: &Path) -> Result<Self> {
        let mut command = util::command::new_command(program);
        command.arg("--help").stdin(Stdio::null());
        for (name, _) in std::env::vars_os() {
            if is_scrubbed(&name) {
                command.env_remove(name);
            }
        }
        let output = command.output().await?;
        ensure!(
            output.status.success(),
            "llama-server --help stopped with {}",
            output.status
        );
        Ok(Self::from_help(&String::from_utf8_lossy(&output.stdout)))
    }

    fn from_help(help: &str) -> Self {
        Self {
            chat_cache: help.contains("--cache-disk-max-size"),
            guess_repeated_text: help.contains("--spec-type") && help.contains("ngram-mod"),
        }
    }
}

impl EngineConfig {
    pub fn new(
        settings: &LlamaCppServerSettings,
        api_url: &str,
        api_key: Option<Arc<str>>,
    ) -> Result<Self> {
        let api_key = match api_key {
            Some(raw_key) => {
                let trimmed = raw_key.trim();
                ensure!(
                    !trimmed.chars().any(|character| character.is_control()),
                    "The llama.cpp API key contains invalid control characters."
                );
                if trimmed.is_empty() {
                    None
                } else if trimmed.len() == raw_key.len() {
                    Some(raw_key)
                } else {
                    Some(Arc::from(trimmed))
                }
            }
            None => None,
        };
        ensure!(
            !settings.allow_network || api_key.is_some(),
            "Set an API key before you let other PCs in."
        );
        let program = settings
            .path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        if let Some(program_path) = &program {
            ensure!(
                is_program_path(program_path),
                "Choose the program that is called llama-server."
            );
        }
        Ok(Self {
            program,
            port: port_of(api_url).context("The llama.cpp address has no port")?,
            models_dir: settings
                .models_dir
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
            allow_network: settings.allow_network,
            sleep_after_minutes: settings.sleep_after_minutes,
            remember_chats: settings.remember_chats,
            guess_repeated_text: settings.guess_repeated_text,
            context_sizes: settings
                .models
                .iter()
                .filter_map(|(model, options)| Some((model.clone(), options.context_size?)))
                .collect(),
            engines: settings
                .models
                .iter()
                .filter_map(|(model, options)| {
                    let engine = OtherEngine::from_id(options.engine.as_deref()?)?;
                    Some((model.clone(), engine))
                })
                .collect(),
            api_key,
            is_speed_test: false,
        })
    }

    /// The same server for one model, apart from all chats.
    pub fn for_speed_test(mut self, model: &str, context_size: u64) -> Self {
        self.allow_network = false;
        self.sleep_after_minutes = 0;
        self.context_sizes = BTreeMap::from_iter([(model.to_string(), context_size)]);
        self.engines = BTreeMap::default();
        self.api_key = Some(generate_api_key().into());
        self.is_speed_test = true;
        self
    }

    pub fn engines(&self) -> &BTreeMap<String, OtherEngine> {
        &self.engines
    }

    /// Opens the port for all engines, when llama.cpp is not the only one.
    pub async fn open_gateway(
        &self,
        http_client: Arc<dyn HttpClient>,
    ) -> Result<Option<PreparedGateway>> {
        if self.engines.is_empty() {
            return Ok(None);
        }
        let host = if self.allow_network {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        };
        let listener = listen((host, self.port).into()).await?;
        let llama_port = free_port()?;
        let gateway = Gateway::new(
            GatewayConfig {
                api_key: self.api_key.clone().context("Set an API key first.")?,
                llama_url: format!("http://127.0.0.1:{llama_port}"),
                engines: self.engines.clone(),
                stop_after: (self.sleep_after_minutes > 0)
                    .then(|| Duration::from_secs(self.sleep_after_minutes.saturating_mul(60))),
            },
            http_client.clone(),
            Arc::new(Runner::new(http_client, self.context_sizes.clone())),
        );
        Ok(Some(PreparedGateway {
            serve: gateway.clone().serve(listener).boxed(),
            gateway,
            llama_port,
        }))
    }

    /// Starts the server and waits until the model is in memory.
    pub async fn start_with_model(
        mut self,
        model: String,
        fs: Arc<dyn Fs>,
        http_client: Arc<dyn HttpClient>,
    ) -> Result<RunningEngine> {
        self.port = free_port()?;
        let prepared = self.prepare(fs.as_ref()).await?;
        let mut process = EngineProcess::new(self.spawn(&prepared, None)?);
        let endpoint = Endpoint {
            api_url: format!("http://127.0.0.1:{}", self.port),
            api_key: self.api_key.clone(),
            model: model.clone(),
        };
        let mut asked = false;
        loop {
            wait(POLL_INTERVAL).await;
            if let Some(status) = process.stopped() {
                bail!("llama-server stopped ({status}){}", reason_in_log());
            }
            let Ok(entries) = get_models(
                http_client.as_ref(),
                &endpoint.api_url,
                endpoint.api_key.as_deref(),
                &CustomHeaders::default(),
            )
            .await
            else {
                continue;
            };
            let status = entries
                .iter()
                .find(|entry| entry.id == model)
                .with_context(|| format!("llama.cpp can't find {model}"))?
                .status
                .as_ref()
                .context("This llama.cpp can't switch models")?;
            if status.value == "loaded" {
                break;
            }
            ensure!(
                !(asked && status.failed),
                "llama.cpp couldn't load this model{}",
                reason_in_log()
            );
            if !asked {
                asked = true;
                run_model_action(
                    http_client.as_ref(),
                    &endpoint.api_url,
                    endpoint.api_key.as_deref(),
                    ModelAction::Load,
                    &model,
                    &CustomHeaders::default(),
                )
                .await?;
            }
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("model", &model)
            .finish();
        let props = ask(
            http_client.as_ref(),
            &endpoint,
            &format!("/props?{query}"),
            None,
        )
        .await?;
        Ok(RunningEngine {
            endpoint,
            props,
            process: Some(process),
        })
    }

    pub fn context_size(&self, model: &str) -> Option<u64> {
        self.context_sizes.get(model).copied()
    }

    /// Writes the options per model, which llama.cpp only takes from a file.
    ///
    /// Reads the start of every model file, so call this away from the main thread.
    pub async fn prepare(&self, fs: &dyn Fs) -> Result<PreparedEngine> {
        if let Some(program) = &self.program {
            ensure!(
                is_program_path(program),
                "Choose the program that is called llama-server."
            );
            ensure!(
                fs.is_file(program).await,
                "Couldn't find {}. Choose the llama.cpp program again.",
                program.display()
            );
        }
        if let Some(models_dir) = &self.models_dir {
            ensure!(
                fs.is_dir(models_dir).await,
                "Couldn't find the model folder {}.",
                models_dir.display()
            );
        }
        let dir = engine_dir();
        fs.create_dir(&dir).await?;
        tighten_unix_dir_permissions(&dir);
        let templates = match &self.models_dir {
            Some(models_dir) => templates_for_models_in(models_dir)
                .log_err()
                .unwrap_or_default(),
            None => BTreeMap::default(),
        };
        for template in templates.values() {
            let template_file = dir.join(template.file_name);
            fs.atomic_write(template_file.clone(), template.content.to_string())
                .await?;
            tighten_unix_file_permissions(&template_file);
        }
        let presets = self.presets(&templates);
        let has_presets = !presets.is_empty();
        let presets_file = presets_path();
        fs.atomic_write(presets_file.clone(), presets).await?;
        tighten_unix_file_permissions(&presets_file);
        // Reset the log file on each start so it never grows without bound.
        let log_file = log_path();
        fs.atomic_write(log_file.clone(), String::new()).await?;
        tighten_unix_file_permissions(&log_file);
        let chat_cache = chat_cache_dir();
        if self.remember_chats {
            fs.create_dir(&chat_cache).await?;
            tighten_unix_dir_permissions(&chat_cache);
        } else {
            fs.remove_dir(
                &chat_cache,
                RemoveOptions {
                    recursive: true,
                    ignore_if_not_exists: true,
                },
            )
            .await
            .log_err();
        }
        let program = self.find_program(fs).await?;
        let supported = if self.remember_chats || self.guess_repeated_text {
            SupportedOptions::detect(&program)
                .await
                .log_err()
                .unwrap_or_default()
        } else {
            SupportedOptions::default()
        };
        Ok(PreparedEngine {
            program,
            has_presets,
            supported,
        })
    }

    /// The user's choice, else what Zed installed, else an absolute binary path
    /// resolved from safe `PATH` directories.
    async fn find_program(&self, fs: &dyn Fs) -> Result<PathBuf> {
        if let Some(program) = &self.program {
            return Ok(program.clone());
        }
        let installed = installed_program();
        if fs.is_file(&installed).await {
            return Ok(installed);
        }
        find_program_on_path().context(
            "Couldn't find llama-server. Install llama.cpp or choose the program on the Server tab.",
        )
    }

    fn presets(&self, templates: &BTreeMap<String, &ChatTemplate>) -> String {
        let mut sections: BTreeMap<&str, String> = BTreeMap::default();
        for (model, size) in &self.context_sizes {
            sections
                .entry(model)
                .or_default()
                .push_str(&format!("ctx-size = {size}\n"));
        }
        for (model, template) in templates {
            // Relative to the folder the server runs in, because the presets file
            // can't hold every path.
            sections
                .entry(model)
                .or_default()
                .push_str(&format!("chat-template-file = {}\n", template.file_name));
        }
        sections
            .into_iter()
            .filter(|(model, _)| is_safe_preset_section_name(model))
            .map(|(model, options)| format!("[{model}]\n{options}"))
            .collect()
    }

    fn arguments(
        &self,
        has_presets: bool,
        supported: SupportedOptions,
        gateway_port: Option<u16>,
    ) -> Vec<OsString> {
        let host = if self.allow_network && gateway_port.is_none() {
            "0.0.0.0"
        } else {
            "127.0.0.1"
        };
        let mut arguments: Vec<OsString> = vec![
            "--host".into(),
            host.into(),
            "--port".into(),
            gateway_port.unwrap_or(self.port).to_string().into(),
            "--no-webui".into(),
            "--log-file".into(),
            log_path().into(),
        ];
        if let Some(models_dir) = &self.models_dir {
            arguments.extend(["--models-dir".into(), models_dir.into()]);
        }
        if has_presets {
            arguments.extend(["--models-preset".into(), presets_path().into()]);
        }
        if self.sleep_after_minutes > 0 {
            let seconds = self.sleep_after_minutes.saturating_mul(60);
            arguments.extend(["--sleep-idle-seconds".into(), seconds.to_string().into()]);
        }
        // The questions of a speed test would push out real chats.
        if self.remember_chats && supported.chat_cache && !self.is_speed_test {
            arguments.extend([
                "--cache-disk".into(),
                chat_cache_dir().into(),
                "--cache-disk-max-size".into(),
                MAX_CHAT_CACHE_MIB.to_string().into(),
            ]);
        }
        if self.guess_repeated_text && supported.guess_repeated_text {
            arguments.extend(["--spec-type".into(), "ngram-mod".into()]);
        }
        arguments
    }

    /// Starts the server without a model, so that it can download and switch models.
    /// Behind a gateway, it uses the port that the gateway sends requests to.
    pub fn spawn(&self, prepared: &PreparedEngine, gateway_port: Option<u16>) -> Result<Child> {
        let mut command = new_std_command(&prepared.program);
        let working_dir = engine_dir();
        if working_dir.is_dir() {
            command.current_dir(working_dir);
        }
        command.args(self.arguments(prepared.has_presets, prepared.supported, gateway_port));
        scrub_inherited_environment(&mut command);
        if let Some(api_key) = &self.api_key {
            // Unlike an argument, this doesn't show up in the list of processes.
            command.env("LLAMA_API_KEY", &**api_key);
        }
        Child::spawn(command, Stdio::null(), Stdio::null(), Stdio::null()).map_err(|error| {
            let not_found = error.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io_error| io_error.kind() == std::io::ErrorKind::NotFound)
            });
            if not_found {
                anyhow::anyhow!(
                    "Couldn't find llama-server. Install llama.cpp or choose the program on the Server tab."
                )
            } else {
                error.context("Couldn't start llama-server")
            }
        })
    }
}

fn is_safe_preset_section_name(model: &str) -> bool {
    let trimmed = model.trim();
    !trimmed.is_empty()
        && trimmed != "*"
        && !trimmed.eq_ignore_ascii_case("version")
        && !trimmed.starts_with([';', '#'])
        && !model
            .chars()
            .any(|character| character.is_control() || matches!(character, '[' | ']' | '='))
}

fn scrub_inherited_environment(command: &mut std::process::Command) {
    for (name, _) in std::env::vars_os() {
        if is_scrubbed(&name) {
            command.env_remove(name);
        }
    }
}

fn is_scrubbed(variable: &OsStr) -> bool {
    // Windows doesn't tell upper and lower case apart in these names.
    variable.to_str().is_some_and(|name| {
        let name = name.to_ascii_uppercase();
        name == "LLAMA_API_KEY"
            || name.starts_with("LLAMA_ARG_")
            || SCRUBBED_SECRET_ENV_VARS.contains(&name.as_str())
    })
}

#[cfg_attr(not(unix), allow(unused_variables))]
pub(crate) fn tighten_unix_dir_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        use util::ResultExt as _;
        if let Ok(metadata) = std::fs::symlink_metadata(path)
            && metadata.file_type().is_dir()
        {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).log_err();
        }
    }
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn tighten_unix_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        use util::ResultExt as _;
        if let Ok(metadata) = std::fs::symlink_metadata(path)
            && metadata.file_type().is_file()
        {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).log_err();
        }
    }
}

pub(crate) fn generate_api_key() -> String {
    let mut bytes = [0u8; 32];
    if OsRng.try_fill_bytes(&mut bytes).is_ok() {
        return bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    }
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn safe_absolute_path_env() -> Option<OsString> {
    let raw_path = std::env::var_os("PATH")?;
    let absolute_dirs: Vec<PathBuf> = std::env::split_paths(&raw_path)
        .filter(|directory| !directory.as_os_str().is_empty() && directory.is_absolute())
        .collect();
    std::env::join_paths(absolute_dirs).ok()
}

pub(crate) fn find_program_on_path() -> Option<PathBuf> {
    let filtered_path = safe_absolute_path_env()?;
    which::which_in_global(PROGRAM_NAME, Some(filtered_path))
        .ok()
        .and_then(|mut matches| matches.next())
}

/// Resolves `nvidia-smi` via trusted system directories on Windows or absolute
/// `PATH` entries on Unix so `CreateProcessW` never searches the current directory.
pub(crate) fn nvidia_smi_program() -> PathBuf {
    if cfg!(windows) {
        let system_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let system32_candidate = system_root.join("System32").join("nvidia-smi.exe");
        if system32_candidate.is_file() {
            return system32_candidate;
        }
        let program_files = std::env::var_os("ProgramW6432")
            .or_else(|| std::env::var_os("ProgramFiles"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        let nvsmi_candidate = program_files
            .join("NVIDIA Corporation")
            .join("NVSMI")
            .join("nvidia-smi.exe");
        if nvsmi_candidate.is_file() {
            return nvsmi_candidate;
        }
        return system32_candidate;
    }
    safe_absolute_path_env()
        .and_then(|filtered_path| {
            which::which_in_global("nvidia-smi", Some(filtered_path))
                .ok()
                .and_then(|mut matches| matches.next())
        })
        .unwrap_or_else(|| PathBuf::from("/usr/bin/nvidia-smi"))
}

pub(crate) fn engine_dir() -> PathBuf {
    paths::data_dir().join("llama.cpp")
}

fn presets_path() -> PathBuf {
    engine_dir().join("models.ini")
}

/// Holds the text of chats, as `llama-server` read them.
fn chat_cache_dir() -> PathBuf {
    engine_dir().join("chat-cache")
}

pub(crate) fn log_path() -> PathBuf {
    engine_dir().join("llama-server.log")
}

/// Reads at most the last 16 KiB of the server log so a large log never spikes memory.
pub(crate) fn read_log_tail(path: &Path) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    const MAX_TAIL_BYTES: u64 = 16 * 1024;
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let len = metadata.len();
    let start = len.saturating_sub(MAX_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.take(MAX_TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The last thing the server wrote, to tell why it stopped.
pub(crate) fn last_log_line(log: &str) -> Option<&str> {
    log.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
}

fn reason_in_log() -> String {
    read_log_tail(&log_path())
        .as_deref()
        .and_then(last_log_line)
        .map(|line| format!(": {line}"))
        .unwrap_or_default()
}

pub(crate) fn port_of(api_url: &str) -> Option<u16> {
    Url::parse(api_url).ok()?.port_or_known_default()
}

/// The address of this computer on its network. Connecting a UDP socket only
/// looks up the route, so nothing is sent to the documentation address used here.
pub(crate) fn network_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

/// Where Zed gets `llama-server` from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgramSource {
    Chosen,
    InstalledByZed,
    Path,
    Missing,
}

impl ProgramSource {
    pub async fn detect(settings: &LlamaCppServerSettings, fs: &dyn Fs) -> Self {
        if settings
            .path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty())
        {
            Self::Chosen
        } else if fs.is_file(&installed_program()).await {
            Self::InstalledByZed
        } else if find_program_on_path().is_some() {
            Self::Path
        } else {
            Self::Missing
        }
    }
}

pub(crate) fn is_program_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case(PROGRAM_NAME) || name.eq_ignore_ascii_case("llama-server.exe")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_model_templates::tests::gguf;
    use settings::LlamaCppModelSettingsContent;

    fn settings() -> LlamaCppServerSettings {
        LlamaCppServerSettings {
            models: [
                (
                    "acme/Tiny-1B-GGUF:Q4_K_M".to_string(),
                    LlamaCppModelSettingsContent {
                        context_size: Some(262_144),
                        thinking: None,
                        engine: None,
                    },
                ),
                (
                    "only-thinking".to_string(),
                    LlamaCppModelSettingsContent {
                        context_size: None,
                        thinking: Some("low".into()),
                        engine: None,
                    },
                ),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        }
    }

    fn text(arguments: Vec<OsString>) -> String {
        arguments
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn listens_on_this_computer_unless_allowed() {
        let url = "http://localhost:18080";
        let config = EngineConfig::new(&LlamaCppServerSettings::default(), url, None).unwrap();
        let arguments = text(config.arguments(false, SupportedOptions::default(), None));
        assert!(
            arguments.starts_with("--host 127.0.0.1 --port 18080 --no-webui"),
            "{arguments}"
        );
        for absent in ["--models-dir", "--models-preset", "--sleep-idle-seconds"] {
            assert!(!arguments.contains(absent), "{arguments}");
        }

        let mut shared = settings();
        shared.allow_network = true;
        shared.sleep_after_minutes = 15;
        shared.models_dir = Some("/models".into());
        assert!(EngineConfig::new(&shared, url, None).is_err());
        assert!(EngineConfig::new(&shared, url, Some("   ".into())).is_err());
        let config = EngineConfig::new(&shared, url, Some("placeholder-key".into())).unwrap();
        let arguments = text(config.arguments(false, SupportedOptions::default(), None));
        assert!(arguments.starts_with("--host 0.0.0.0 --port 18080 --no-webui"));
        assert!(arguments.contains("--models-dir /models"));
        assert!(arguments.contains("--sleep-idle-seconds 900"));
        assert!(!arguments.contains("placeholder-key"));
    }

    #[test]
    fn another_engine_puts_llama_cpp_behind_the_shared_port() {
        let mut custom = settings();
        custom.allow_network = true;
        for (model, engine) in [("a", "ollama"), ("b", "basalt"), ("c", "unknown")] {
            custom.models.insert(
                model.into(),
                LlamaCppModelSettingsContent {
                    engine: Some(engine.into()),
                    ..Default::default()
                },
            );
        }
        let key = Some("placeholder-key".into());
        let config = EngineConfig::new(&custom, "http://localhost:18080", key).unwrap();
        assert_eq!(
            config.engines().values().copied().collect::<Vec<_>>(),
            [OtherEngine::Ollama, OtherEngine::Basalt]
        );
        let arguments = text(config.arguments(false, SupportedOptions::default(), Some(4321)));
        assert!(
            arguments.starts_with("--host 127.0.0.1 --port 4321"),
            "{arguments}"
        );

        custom.remember_chats = true;
        let supported = SupportedOptions {
            chat_cache: true,
            guess_repeated_text: false,
        };
        let key = Some("placeholder-key".into());
        let config = EngineConfig::new(&custom, "http://localhost:18080", key)
            .unwrap()
            .for_speed_test("a", 65_536);
        assert!(config.engines().is_empty());
        let arguments = text(config.arguments(false, supported, None));
        assert!(arguments.starts_with("--host 127.0.0.1"), "{arguments}");
        assert!(!arguments.contains("--cache-disk"), "{arguments}");
    }

    #[test]
    fn presets_hold_the_context_sizes_and_reject_ini_injection() {
        let mut custom = settings();
        for unsafe_name in [
            "*",
            "version",
            "VERSION",
            "bad[section",
            "bad]section",
            "key=value",
            ";comment",
            "line\nbreak",
        ] {
            custom.models.insert(
                unsafe_name.to_string(),
                LlamaCppModelSettingsContent {
                    context_size: Some(8192),
                    thinking: None,
                    engine: None,
                },
            );
        }
        let config = EngineConfig::new(&custom, "http://localhost:1", None).unwrap();
        assert_eq!(
            config.presets(&BTreeMap::default()),
            "[acme/Tiny-1B-GGUF:Q4_K_M]\nctx-size = 262144\n"
        );
        assert!(
            text(config.arguments(true, SupportedOptions::default(), None))
                .contains("--models-preset")
        );
    }

    #[test]
    fn presets_replace_a_template_without_tools() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["Chonk-Q4", "Chonk-Q8"] {
            std::fs::write(
                dir.path().join(format!("{name}.gguf")),
                gguf("nemochonk", None),
            )
            .unwrap();
        }
        let mut custom = settings();
        custom.models.insert(
            "Chonk-Q8".into(),
            LlamaCppModelSettingsContent {
                context_size: Some(65_536),
                thinking: None,
                engine: None,
            },
        );
        let config = EngineConfig::new(&custom, "http://localhost:1", None).unwrap();
        let templates = templates_for_models_in(dir.path()).unwrap();
        assert_eq!(
            config.presets(&templates),
            "[Chonk-Q4]\nchat-template-file = nemochonk.jinja\n\
             [Chonk-Q8]\nctx-size = 65536\nchat-template-file = nemochonk.jinja\n\
             [acme/Tiny-1B-GGUF:Q4_K_M]\nctx-size = 262144\n"
        );
    }

    #[test]
    fn newer_options_are_only_used_when_wanted_and_supported() {
        let help =
            "--cache-disk PATH\n--cache-disk-max-size N\n--spec-type none,draft-simple,ngram-mod\n";
        let supported = SupportedOptions::from_help(help);
        assert_eq!(
            SupportedOptions::from_help("--cache-ram N\n--spec-type none,draft-simple\n"),
            SupportedOptions::default()
        );

        let url = "http://localhost:1";
        let mut wanted = settings();
        let config = EngineConfig::new(&wanted, url, None).unwrap();
        let arguments = text(config.arguments(false, supported, None));
        assert!(!arguments.contains("--cache-disk"), "{arguments}");
        assert!(!arguments.contains("--spec-type"), "{arguments}");

        wanted.remember_chats = true;
        wanted.guess_repeated_text = true;
        let config = EngineConfig::new(&wanted, url, None).unwrap();
        let arguments = text(config.arguments(false, SupportedOptions::default(), None));
        assert!(!arguments.contains("--cache-disk"), "{arguments}");
        assert!(!arguments.contains("--spec-type"), "{arguments}");
        let arguments = text(config.arguments(false, supported, None));
        assert!(arguments.contains("--cache-disk "), "{arguments}");
        assert!(
            arguments.contains("--cache-disk-max-size 20480 --spec-type ngram-mod"),
            "{arguments}"
        );
    }

    #[test]
    fn program_path_accepts_only_llama_server_binary_names() {
        assert!(is_program_path(Path::new("/usr/local/bin/llama-server")));
        assert!(is_program_path(Path::new("/opt/llama/llama-server.exe")));
        assert!(!is_program_path(Path::new("/tmp/llama-server.sh")));
        assert!(!is_program_path(Path::new("/tmp/llama-server.bat")));
        assert!(!is_program_path(Path::new("/usr/bin/sh")));
        #[cfg(windows)]
        {
            assert!(is_program_path(Path::new(r"C:\llama\llama-server.exe")));
            assert!(!is_program_path(Path::new(r"C:\Windows\System32\cmd.exe")));
        }
    }

    #[test]
    fn finds_the_reason_in_the_log() {
        assert_eq!(last_log_line("a\nport in use\n\n"), Some("port in use"));
        assert_eq!(last_log_line("\n"), None);
    }
}
