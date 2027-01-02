//! Installs Basalt and Ollama in Zed's own folder. The versions are fixed, because a
//! new one can change the settings that Zed writes for it.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, ensure};
use futures::StreamExt as _;
use http_client::HttpClient;
use util::{
    ResultExt as _,
    command::{Stdio, new_std_command},
};

use crate::{
    OtherEngine, clean_environment,
    download::{Download, Progress},
    make_private,
};

pub(crate) const BASALT_VERSION: &str = "0.12.0";
pub(crate) const OLLAMA_VERSION: &str = "0.40.26";
const PYTHON_VERSION: &str = "3.13";

const GITHUB: &str = "https://github.com";
/// The release branch of NVIDIA's driver that Basalt needs on this processor.
const MIN_DRIVER: u32 = if cfg!(target_arch = "aarch64") {
    616
} else {
    580
};
/// The generation of graphics cards that Basalt was built for.
const BASALT_CARD: &str = if cfg!(target_arch = "aarch64") {
    "12.1"
} else {
    "12.0"
};

struct File {
    path: &'static str,
    size: u64,
    sha256: &'static str,
}

/// The files of one engine for one kind of processor.
struct Files {
    program: File,
    /// NVIDIA's math library, which Basalt does not bring along.
    libraries: Option<File>,
    /// Makes the Python environment for the server of Basalt.
    uv: Option<File>,
}

const BASALT_ARM64: Files = Files {
    program: File {
        path: "jesdga95/basalt/releases/download/v0.12.0/basalt-v0.12.0-windows-arm64.zip",
        size: 80_598_407,
        sha256: "da57167f61ac09960415403832fba00fb7cae7e7e32e098903de5ccac2eb9bca",
    },
    libraries: Some(File {
        path: "ggml-org/llama.cpp/releases/download/b13731/cudart-llama-bin-win-cuda-13.5-arm64.zip",
        size: 278_821_062,
        sha256: "f89e7b2457f627d052dd99f42205ddfd01964454809754cdc649cffc74320dca",
    }),
    uv: Some(File {
        path: "astral-sh/uv/releases/download/0.11.32/uv-aarch64-pc-windows-msvc.zip",
        size: 23_901_645,
        sha256: "a7427ea0440bb826b6716d1837ff3d173b8e7d496cb09ee8f456b4e023a2fdcd",
    }),
};

const BASALT_X64: Files = Files {
    program: File {
        path: "jesdga95/basalt/releases/download/v0.12.0/basalt-v0.12.0-windows-x64.zip",
        size: 83_197_970,
        sha256: "80cb6ca543be672c2c8e9bbd63cfaf6680dfaf6cd9686bf8a2d43c2adaf626a8",
    },
    libraries: Some(File {
        path: "ggml-org/llama.cpp/releases/download/b13731/cudart-llama-bin-win-cuda-13.5-x64.zip",
        size: 426_314_199,
        sha256: "c2bf4cc202bfbaaa7a0b75f5082457c3811326947bb216059b72839d844e9cba",
    }),
    uv: Some(File {
        path: "astral-sh/uv/releases/download/0.11.32/uv-x86_64-pc-windows-msvc.zip",
        size: 25_726_255,
        sha256: "acfde570451cfdb8689fa159a138ee805ba4e241c466432750302c86254b0984",
    }),
};

const OLLAMA_ARM64: Files = Files {
    program: File {
        path: "ollama/ollama/releases/download/v0.40.26/ollama-windows-arm64.zip",
        size: 467_698_014,
        sha256: "fe1fd4d173883f2f4cc2dee2b33df05412afdc7ca4635690a3048aaa67687984",
    },
    libraries: None,
    uv: None,
};

const OLLAMA_X64: Files = Files {
    program: File {
        path: "ollama/ollama/releases/download/v0.40.26/ollama-windows-amd64.zip",
        size: 1_812_044_673,
        sha256: "29af00634c3e9122d0c48bc4973b96b5a1fd62ce359b0a25043c36c522bfc891",
    },
    libraries: None,
    uv: None,
};

fn files_for(engine: OtherEngine) -> &'static Files {
    let is_arm = cfg!(target_arch = "aarch64");
    match engine {
        OtherEngine::Basalt if is_arm => &BASALT_ARM64,
        OtherEngine::Basalt => &BASALT_X64,
        OtherEngine::Ollama if is_arm => &OLLAMA_ARM64,
        OtherEngine::Ollama => &OLLAMA_X64,
    }
}

impl OtherEngine {
    pub fn version(self) -> &'static str {
        match self {
            Self::Basalt => BASALT_VERSION,
            Self::Ollama => OLLAMA_VERSION,
        }
    }

    pub fn download_size(self) -> u64 {
        let files = files_for(self);
        [
            Some(&files.program),
            files.libraries.as_ref(),
            files.uv.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|file| file.size)
        .sum()
    }

    pub fn is_installed(self) -> bool {
        let folder = program_dir(self);
        self.program().is_file()
            && std::fs::read_to_string(folder.join(VERSION_FILE))
                .is_ok_and(|version| version.trim() == self.version())
    }

    /// What the engine wrote since its last start.
    pub fn log(self) -> PathBuf {
        engine_dir(self).join(format!("{}.log", self.id()))
    }

    pub(crate) fn program(self) -> PathBuf {
        let suffix = std::env::consts::EXE_SUFFIX;
        match self {
            Self::Basalt => program_dir(self)
                .join("bin")
                .join(format!("basalt{suffix}")),
            Self::Ollama if cfg!(windows) => program_dir(self).join("ollama.exe"),
            Self::Ollama => program_dir(self).join("bin").join("ollama"),
        }
    }
}

/// Written last, so that half an installation does not count.
const VERSION_FILE: &str = "zed-version.txt";

pub(crate) fn engine_dir(engine: OtherEngine) -> PathBuf {
    paths::data_dir().join("engines").join(engine.id())
}

fn program_dir(engine: OtherEngine) -> PathBuf {
    engine_dir(engine).join("program")
}

/// Why an engine can't run on this computer.
pub async fn why_unavailable(engine: OtherEngine, nvidia_smi: PathBuf) -> Option<String> {
    if engine == OtherEngine::Ollama {
        return (!cfg!(windows) && !engine.is_installed())
            .then(|| "Zed can only install it on Windows.".into());
    }
    let output = util::command::new_command(nvidia_smi)
        .args([
            "--query-gpu=name,driver_version,compute_cap",
            "--format=csv,noheader",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .ok()
        .filter(|output| output.status.success());
    let Some(output) = output else {
        return Some("It needs a newer NVIDIA graphics card: RTX 50 or RTX Spark.".into());
    };
    if !cfg!(windows) && !engine.is_installed() {
        return Some("Zed can only install it on Windows.".into());
    }
    why_card_is_too_old(&String::from_utf8_lossy(&output.stdout))
}

fn why_card_is_too_old(cards: &str) -> Option<String> {
    let first = cards.lines().find(|line| !line.trim().is_empty())?;
    let mut fields = first.split(',').map(str::trim);
    let name = fields.next()?;
    let driver = fields.next()?.split('.').next()?.parse::<u32>().ok()?;
    let generation = fields.next()?;
    if generation != BASALT_CARD {
        Some(format!(
            "It doesn't run on this graphics card ({name}). It needs RTX 50 or RTX Spark."
        ))
    } else if driver < MIN_DRIVER {
        Some(format!(
            "Update the NVIDIA driver first. It needs version {MIN_DRIVER} or newer."
        ))
    } else {
        None
    }
}

/// Downloads an engine and everything it needs.
pub async fn install(
    engine: OtherEngine,
    http_client: Arc<dyn HttpClient>,
    progress: Arc<Progress>,
) -> Result<()> {
    ensure!(cfg!(windows), "Zed can only install this engine on Windows");
    install_files(
        engine,
        files_for(engine),
        &engine_dir(engine),
        http_client,
        &progress,
    )
    .await
}

async fn install_files(
    engine: OtherEngine,
    files: &Files,
    folder: &Path,
    http_client: Arc<dyn HttpClient>,
    progress: &Progress,
) -> Result<()> {
    async_fs::create_dir_all(folder).await?;
    make_private(folder);
    let new_program = folder.join("program-new");
    remove_folder(&new_program).await?;

    let get = async |file: &File, step: &'static str, destination: &Path| -> Result<()> {
        let name = file.path.rsplit('/').next().unwrap_or(file.path);
        let archive = folder.join(name);
        progress.start(step, file.size);
        Download {
            url: &format!("{GITHUB}/{}", file.path),
            size: file.size,
            sha256: file.sha256,
        }
        .save(&archive, &http_client, progress)
        .await?;
        progress.start("Unpacking…", 0);
        async_fs::create_dir_all(destination).await?;
        let reader = async_fs::File::open(&archive).await?;
        util::archive::extract_zip(destination, reader).await?;
        async_fs::remove_file(&archive).await?;
        Ok(())
    };

    let uv_dir = folder.join("uv");
    if let Some(uv) = &files.uv {
        get(uv, "Downloading the Python installer", &uv_dir).await?;
    }
    get(&files.program, "Downloading the engine", &new_program).await?;
    let new_program = only_folder_in(&new_program).await?;
    if let Some(libraries) = &files.libraries {
        // Next to the program, where Windows looks for them first.
        get(
            libraries,
            "Downloading NVIDIA's libraries",
            &new_program.join("bin"),
        )
        .await?;
    }

    let program = folder.join("program");
    remove_folder(&program)
        .await
        .context("Couldn't remove the old version. Stop the engine first.")?;
    async_fs::rename(&new_program, &program).await?;
    remove_folder(&folder.join("program-new")).await?;
    if files.uv.is_some() {
        progress.start("Setting up Python…", 0);
        let uv = uv_dir.join(format!("uv{}", std::env::consts::EXE_SUFFIX));
        set_up_python(&uv, &program, folder).await?;
    }
    async_fs::write(program.join(VERSION_FILE), engine.version()).await?;
    Ok(())
}

/// The versions of everything come from the lock file that Basalt ships.
async fn set_up_python(uv: &Path, program: &Path, folder: &Path) -> Result<()> {
    let mut command = new_std_command(uv);
    clean_environment(&mut command);
    command
        .args(["sync", "--locked", "--no-config", "--color", "never"])
        .current_dir(program)
        .env("UV_PYTHON", PYTHON_VERSION)
        .env("UV_PYTHON_PREFERENCE", "only-managed")
        .env("UV_PYTHON_INSTALL_DIR", folder.join("python"))
        .env("UV_PYTHON_INSTALL_BIN", "0")
        .env("UV_PYTHON_INSTALL_REGISTRY", "0")
        .env("UV_CACHE_DIR", folder.join("uv-cache"))
        .env("UV_LINK_MODE", "copy")
        .env("UV_NO_PROGRESS", "1");
    let output =
        util::process::Child::spawn(command, Stdio::null(), Stdio::piped(), Stdio::piped())?
            .output()
            .await?;
    ensure!(
        output.status.success(),
        "Couldn't set up Python: {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("no reason given")
    );
    remove_folder(&folder.join("uv-cache")).await.log_err();
    Ok(())
}

/// Removes an engine with its own model files, but not those of llama.cpp.
pub async fn uninstall(engine: OtherEngine) -> Result<()> {
    remove_folder(&engine_dir(engine)).await
}

async fn remove_folder(folder: &Path) -> Result<()> {
    match async_fs::remove_dir_all(folder).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("Couldn't remove {}", folder.display()))
        }
        _ => Ok(()),
    }
}

/// Some archives hold everything in one folder that is named after the version.
async fn only_folder_in(folder: &Path) -> Result<PathBuf> {
    let mut entries = async_fs::read_dir(folder).await?;
    let mut found = Vec::new();
    while let Some(entry) = entries.next().await {
        found.push(entry?.path());
    }
    Ok(match found.as_slice() {
        [only] if only.is_dir() => only.clone(),
        _ => folder.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basalt_only_runs_on_new_cards() {
        let too_old = why_card_is_too_old("NVIDIA GeForce RTX 4080 SUPER, 621.47, 8.9\n");
        assert!(too_old.unwrap().contains("RTX 4080 SUPER"));
        let good = format!("Some card, {MIN_DRIVER}.10, {BASALT_CARD}\n");
        assert_eq!(why_card_is_too_old(&good), None);
        let old_driver = format!("Some card, 570.10, {BASALT_CARD}\n");
        assert!(why_card_is_too_old(&old_driver).unwrap().contains("driver"));
    }
}
