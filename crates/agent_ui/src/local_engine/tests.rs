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
    let arguments = text(config.arguments());
    assert!(arguments.starts_with("--host 0.0.0.0 --port 18080 --no-webui"));
    assert!(arguments.contains("--models-dir /models"));
    assert!(arguments.contains("--sleep-idle-seconds 900"));
    assert!(!arguments.contains("placeholder-key"));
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
            },
        );
    }
    let config = EngineConfig::new(&custom, "http://localhost:1", None).unwrap();
    assert_eq!(
        config.presets(),
        "[acme/Tiny-1B-GGUF:Q4_K_M]\nctx-size = 262144\n"
    );
    assert!(text(config.arguments()).contains("--models-preset"));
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
