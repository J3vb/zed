use super::validation::is_valid_git_ref_component;
use super::*;

#[test]
fn sync_path_filter_only_allows_notes_and_meta_never_settings() {
    assert!(is_sync_managed_path("notes/shared/notes/hello.md"));
    assert!(is_sync_managed_path("notes/projects/demo/project.md"));
    assert!(is_sync_managed_path("_meta/projects.yaml"));
    assert!(!is_sync_managed_path("settings/local.json"));
    assert!(!is_sync_managed_path("settings/nested/prefs.toml"));
    assert!(!is_sync_managed_path("README.md"));
    assert!(!is_sync_managed_path(".cache/index.sqlite"));
    assert!(!is_sync_managed_path("notes/.gitattributes"));
    assert!(!is_sync_managed_path("_meta/.gitignore"));
    assert!(!is_sync_managed_path("notes/../settings/local.json"));
}

#[test]
fn redacts_tokens_and_url_credentials_in_git_errors() {
    let fake_pass = ["FakeGit", "Token998877"].concat();
    let fake_pat = ["ghp_", "0123456789abcdefghijklmnopqrstuvwxyz"].concat();
    let raw = format!(
        "fatal: unable to access 'https://user:{fake_pass}@github.com/org/repo.git/'\n\
         remote: invalid token {fake_pat}\n\
         normal diagnostic line"
    );
    let redacted = redact_git_message(&raw);
    assert!(!redacted.contains(&fake_pass));
    assert!(!redacted.contains(&fake_pat));
    assert!(redacted.contains("https://[REDACTED]@github.com/org/repo.git/"));
    assert!(redacted.contains("normal diagnostic line"));
}

#[test]
fn parses_porcelain_z_paths_including_renames() {
    let raw = b" M notes/shared/a.md\0R  notes/shared/new.md\0notes/shared/old.md\0?? _meta/projects.yaml\0";
    let paths = parse_porcelain_z_paths(raw);
    assert_eq!(
        paths,
        vec![
            "_meta/projects.yaml",
            "notes/shared/a.md",
            "notes/shared/new.md",
            "notes/shared/old.md",
        ]
    );
}

#[test]
fn remote_url_and_ref_validation_block_unsafe_transports_and_embedded_tokens() {
    assert!(validate_remote_url_safety("https://github.com/example/notes.git").is_ok());
    assert!(validate_remote_url_safety("git@github.com:example/notes.git").is_ok());
    assert!(validate_remote_url_safety("ssh://git@github.com/example/notes.git").is_ok());
    assert!(validate_remote_url_safety("/tmp/local-bare-remote.git").is_ok());

    let embedded_https = [
        "https://",
        "fakeurltoken998877",
        "@github.com/example/notes.git",
    ]
    .concat();
    for unsafe_url in [
        "-oProxyCommand=evil",
        "ext::sh -c evil",
        "http://github.com/example/notes.git",
        "git://github.com/example/notes.git",
        r"\\attacker.example\share\notes.git",
        "//attacker.example/share/notes.git",
        "file://attacker.example/share/notes.git",
        embedded_https.as_str(),
    ] {
        assert!(
            validate_remote_url_safety(unsafe_url).is_err(),
            "expected unsafe git URL to be rejected: {unsafe_url}"
        );
    }

    assert!(is_valid_git_ref_component("origin"));
    assert!(is_valid_git_ref_component("feature/notes-sync"));
    assert!(!is_valid_git_ref_component("--upload-pack=evil"));
    assert!(!is_valid_git_ref_component("-u"));
    assert!(!is_valid_git_ref_component("bad..ref"));
}
