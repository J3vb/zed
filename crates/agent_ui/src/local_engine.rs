use std::{
    ffi::OsString,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, ensure};
use collections::BTreeMap;
use fs::Fs;
use language_models::provider::llama_cpp::LlamaCppServerSettings;
use url::Url;
use util::{
    command::{Stdio, new_std_command},
    process::Child,
};

use crate::local_engine_install::installed_program;

const PROGRAM_NAME: &str = "llama-server";

/// Everything that decides how Zed runs `llama-server`.
#[derive(Clone, PartialEq)]
pub(crate) struct EngineConfig {
    program: Option<PathBuf>,
    port: u16,
    models_dir: Option<PathBuf>,
    allow_network: bool,
    sleep_after_minutes: u64,
    context_sizes: BTreeMap<String, u64>,
    api_key: Option<Arc<str>>,
}

impl EngineConfig {
    pub fn new(
        settings: &LlamaCppServerSettings,
        api_url: &str,
        api_key: Option<Arc<str>>,
    ) -> Result<Self> {
        ensure!(
            !settings.allow_network || api_key.is_some(),
            "Set an API key before you let other PCs in."
        );
        Ok(Self {
            program: settings.path.as_ref().map(PathBuf::from),
            port: port_of(api_url).context("The llama.cpp address has no port")?,
            models_dir: settings.models_dir.as_ref().map(PathBuf::from),
            allow_network: settings.allow_network,
            sleep_after_minutes: settings.sleep_after_minutes,
            context_sizes: settings
                .models
                .iter()
                .filter_map(|(model, options)| Some((model.clone(), options.context_size?)))
                .collect(),
            api_key,
        })
    }

    pub fn context_size(&self, model: &str) -> Option<u64> {
        self.context_sizes.get(model).copied()
    }

    /// Writes the options per model, which llama.cpp only takes from a file.
    ///
    /// Returns the program to run: the user's choice, else what Zed installed, else
    /// what the PATH holds.
    pub async fn prepare(&self, fs: &dyn Fs) -> Result<PathBuf> {
        if let Some(program) = &self.program {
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
        fs.create_dir(&engine_dir()).await?;
        fs.atomic_write(presets_path(), self.presets()).await?;
        // Reset the log file on each start so it never grows without bound.
        fs.atomic_write(log_path(), String::new()).await?;
        if let Some(program) = &self.program {
            return Ok(program.clone());
        }
        let installed = installed_program();
        Ok(if fs.is_file(&installed).await {
            installed
        } else {
            PROGRAM_NAME.into()
        })
    }

    fn presets(&self) -> String {
        self.context_sizes
            .iter()
            .filter(|(model, _)| !model.contains([']', '\n', '\r']))
            .map(|(model, size)| format!("[{model}]\nctx-size = {size}\n"))
            .collect()
    }

    fn arguments(&self) -> Vec<OsString> {
        let host = if self.allow_network {
            "0.0.0.0"
        } else {
            "127.0.0.1"
        };
        let mut arguments: Vec<OsString> = vec![
            "--host".into(),
            host.into(),
            "--port".into(),
            self.port.to_string().into(),
            "--log-file".into(),
            log_path().into(),
        ];
        if let Some(models_dir) = &self.models_dir {
            arguments.extend(["--models-dir".into(), models_dir.into()]);
        }
        if !self.context_sizes.is_empty() {
            arguments.extend(["--models-preset".into(), presets_path().into()]);
        }
        if self.sleep_after_minutes > 0 {
            let seconds = self.sleep_after_minutes.saturating_mul(60);
            arguments.extend(["--sleep-idle-seconds".into(), seconds.to_string().into()]);
        }
        arguments
    }

    /// Starts the server without a model, so that it can download and switch models.
    pub fn spawn(&self, program: &Path) -> Result<Child> {
        let mut command = new_std_command(program);
        command.args(self.arguments());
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

pub(crate) fn engine_dir() -> PathBuf {
    paths::data_dir().join("llama.cpp")
}

fn presets_path() -> PathBuf {
    engine_dir().join("models.ini")
}

pub(crate) fn log_path() -> PathBuf {
    engine_dir().join("llama-server.log")
}

/// Reads at most the last 16 KiB of the server log so a large log never spikes memory.
pub(crate) fn read_log_tail(path: &Path) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    const MAX_TAIL_BYTES: u64 = 16 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(MAX_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The last thing the server wrote, to tell why it stopped.
pub(crate) fn last_log_line(log: &str) -> Option<&str> {
    log.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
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
        if settings.path.is_some() {
            Self::Chosen
        } else if fs.is_file(&installed_program()).await {
            Self::InstalledByZed
        } else if which::which(PROGRAM_NAME).is_ok() {
            Self::Path
        } else {
            Self::Missing
        }
    }
}

pub(crate) fn is_program_path(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case(PROGRAM_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::LlamaCppModelSettingsContent;

    fn settings() -> LlamaCppServerSettings {
        LlamaCppServerSettings {
            models: [
                (
                    "acme/Tiny-1B-GGUF:Q4_K_M".to_string(),
                    LlamaCppModelSettingsContent {
                        context_size: Some(262_144),
                        thinking: None,
                    },
                ),
                (
                    "only-thinking".to_string(),
                    LlamaCppModelSettingsContent {
                        context_size: None,
                        thinking: Some("low".into()),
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
        let arguments = text(config.arguments());
        assert!(arguments.starts_with("--host 127.0.0.1 --port 18080"));
        for absent in ["--models-dir", "--models-preset", "--sleep-idle-seconds"] {
            assert!(!arguments.contains(absent), "{arguments}");
        }

        let mut shared = settings();
        shared.allow_network = true;
        shared.sleep_after_minutes = 15;
        shared.models_dir = Some("/models".into());
        assert!(EngineConfig::new(&shared, url, None).is_err());
        let config = EngineConfig::new(&shared, url, Some("secret".into())).unwrap();
        let arguments = text(config.arguments());
        assert!(arguments.starts_with("--host 0.0.0.0"));
        assert!(arguments.contains("--models-dir /models"));
        assert!(arguments.contains("--sleep-idle-seconds 900"));
        assert!(!arguments.contains("secret"));
    }

    #[test]
    fn presets_hold_the_context_sizes() {
        let config = EngineConfig::new(&settings(), "http://localhost:1", None).unwrap();
        assert_eq!(
            config.presets(),
            "[acme/Tiny-1B-GGUF:Q4_K_M]\nctx-size = 262144\n"
        );
        assert!(text(config.arguments()).contains("--models-preset"));
    }

    #[test]
    fn finds_the_reason_in_the_log() {
        assert_eq!(last_log_line("a\nport in use\n\n"), Some("port in use"));
        assert_eq!(last_log_line("\n"), None);
    }
}
