use super::*;

#[test]
fn task_files_are_read_replaced_and_removed_inside_one_checkout() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let path = "notes/plan.md";
    for content in ["first", "replacement"] {
        let result = perform(
            root,
            &Tool::WriteFile {
                path: path.to_owned(),
                content: content.into(),
            },
        )?;
        assert!(matches!(result, ToolResult::Success(_)));
        let read = perform(
            root,
            &Tool::ReadFile {
                path: path.to_owned(),
            },
        )?;
        assert!(matches!(read, ToolResult::Success(text) if text == content));
        assert_eq!(fs::read_dir(root.join("notes"))?.count(), 1);
    }
    perform(
        root,
        &Tool::DeleteFile {
            path: path.to_owned(),
        },
    )?;
    assert!(!root.join(path).try_exists()?);
    Ok(())
}

#[test]
fn invalid_components_cannot_even_create_partial_folders() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    for path in [
        "",
        "/",
        "../other",
        "path/.git/config",
        "notes/../outside",
        "C:/file",
        "file:stream",
        "part\\other",
        "folder//file",
        "part/child.",
        "nul.txt",
        "com1",
        "LPT2.log",
    ] {
        assert!(target(root, path, true).is_err(), "{path}");
    }
    assert_eq!(fs::read_dir(root)?.count(), 0);
    Ok(())
}

#[test]
fn large_and_binary_files_are_excluded_from_model_input() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    for bytes in [vec![0, 20], vec![b'a'; 8193]] {
        fs::write(root.join("test.txt"), bytes)?;
        assert!(
            perform(
                root,
                &Tool::ReadFile {
                    path: "test.txt".into()
                }
            )
            .is_err()
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_never_redirect_task_file_access() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    std::os::unix::fs::symlink(outside.path(), directory.path().join("link"))?;
    assert!(target(directory.path(), "link/file.txt", true).is_err());
    Ok(())
}

#[test]
fn only_single_github_remotes_without_embedded_credentials_are_accepted() {
    for remote in [
        "https://github.com/account/repo.git",
        "git@github.com:account/repo",
    ] {
        assert_eq!(github_slug(remote), Some("account/repo"));
    }
    for remote in [
        "https://github.com/example",
        "file:///tmp/project",
        "https://github.com/user/repo.git\nhttps://github.com/user/other.git",
        "https://github.com/user/../project",
        "https://example.invalid/account/repo",
        "https://<token>@github.com/account/repo.git",
        "https://github.com/user/repo?q=1",
    ] {
        assert!(github_slug(remote).is_none());
    }
}

#[test]
fn file_search_hides_private_names_and_limits_model_context() {
    let entry = |path: &str| (path.to_owned(), String::new());
    let paths = listing(vec![
        entry("docs/readme.md"),
        entry(".env"),
        entry(".git/config"),
        entry("../private"),
        entry("id_rsa"),
    ]);
    assert_eq!(paths, "docs/readme.md\n");
    let paths = listing(vec![entry("file.rs"); 101]);
    assert!(paths.ends_with("Narrow the search to see more files."));
    assert!(paths.len() < 8192);
}
