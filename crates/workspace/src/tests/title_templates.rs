use super::*;
use crate::window_title::{WindowTitleContext, WindowTitleNeeds, render_window_title_format};

#[test]
fn test_resize_edge_corners_and_tiling() {
    let shadow_size = theme::CLIENT_SIDE_DECORATION_SHADOW;
    let window_size = size(px(60.), px(60.));
    let untiled = Tiling::default();
    let tiled_top = Tiling {
        top: true,
        ..untiled
    };
    for (x, y, tiling, expected) in [
        (5., 5., untiled, Some(ResizeEdge::TopLeft)),
        (14.5, 14.5, untiled, Some(ResizeEdge::TopLeft)),
        (15., 5., untiled, Some(ResizeEdge::Top)),
        (15., 15., untiled, None),
        (55., 5., untiled, Some(ResizeEdge::TopRight)),
        (5., 55., untiled, Some(ResizeEdge::BottomLeft)),
        (55., 55., untiled, Some(ResizeEdge::BottomRight)),
        (5., 5., tiled_top, Some(ResizeEdge::Left)),
        (30., 5., tiled_top, None),
        (55., 55., Tiling::tiled(), None),
    ] {
        assert_eq!(
            resize_edge(point(px(x), px(y)), shadow_size, window_size, tiling),
            expected,
            "resize edge at ({x}, {y}) with {tiling:?}"
        );
    }
}

#[test]
fn test_resize_edge_includes_bottom_and_right_boundaries() {
    let window_size = size(px(800.), px(600.));
    let shadow_size = theme::CLIENT_SIDE_DECORATION_SHADOW;
    let tiling = Tiling::default();

    assert_eq!(
        resize_edge(point(px(400.), px(0.)), shadow_size, window_size, tiling),
        Some(ResizeEdge::Top)
    );
    assert_eq!(
        resize_edge(
            point(px(400.), window_size.height - shadow_size),
            shadow_size,
            window_size,
            tiling
        ),
        Some(ResizeEdge::Bottom)
    );
    assert_eq!(
        resize_edge(
            point(window_size.width - shadow_size, px(300.)),
            shadow_size,
            window_size,
            tiling
        ),
        Some(ResizeEdge::Right)
    );
}

#[test]
fn test_render_window_title_format_omits_empty_segments() {
    let context = WindowTitleContext {
        project_name: "project".to_string(),
        file_name: None,
        file_path: Some("/tmp/project/src/main.rs".to_string()),
        relative_path: Some("src/main.rs".to_string()),
        file_stem: Some("main".to_string()),
        remote_name: Some("nickname".to_string()),
        remote_host: Some("example.com".to_string()),
        app_name: "Zed",
        branch: Some("main".to_string()),
    };

    assert_eq!(
        render_window_title_format(
            "${projectName}${separator}${fileName}${separator}${remoteHost}",
            " — ",
            &context,
        ),
        "project — example.com"
    );
    assert_eq!(
        render_window_title_format(
            "${fileName}${separator}${projectName}${separator}${remoteName}",
            " — ",
            &context,
        ),
        "project — nickname"
    );
    assert_eq!(
        render_window_title_format(
            "${projectName}${separator}${relativePath}${separator}${remoteName}${separator}${remoteHost}",
            " — ",
            &context,
        ),
        "project — src/main.rs — nickname — example.com"
    );
    assert_eq!(
        render_window_title_format(
            "${projectName}${separator}${remoteHost}${separator}${fileName}",
            " | ",
            &context,
        ),
        "project | example.com"
    );
    assert_eq!(
        render_window_title_format("${projectName}${separator}", " — ", &context),
        "project"
    );
    assert_eq!(
        render_window_title_format("${projectName}${separator}${fileStem}", " — ", &context),
        "project — main"
    );
}

#[test]
fn test_render_window_title_format_omits_unknown_variables() {
    let context = WindowTitleContext {
        project_name: "project".to_string(),
        file_name: Some("main.rs".to_string()),
        file_path: Some("/tmp/project/src/main.rs".to_string()),
        relative_path: Some("src/main.rs".to_string()),
        file_stem: Some("main".to_string()),
        remote_name: None,
        remote_host: None,
        app_name: "Zed",
        branch: None,
    };

    assert_eq!(
        render_window_title_format(
            "${projectName}${separator}${typoName}${separator}${fileName}",
            " — ",
            &context,
        ),
        "project — main.rs"
    );
    assert_eq!(
        render_window_title_format("${typoName}", " — ", &context),
        ""
    );
}

#[test]
fn test_render_window_title_format_renders_new_variables() {
    let context = WindowTitleContext {
        project_name: "project".to_string(),
        app_name: "Zed",
        branch: Some("feature/foo".to_string()),
        ..Default::default()
    };

    assert_eq!(
        render_window_title_format("${projectName}${separator}${appName}", " — ", &context),
        "project — Zed"
    );
    assert_eq!(
        render_window_title_format("${projectName}${separator}${branch}", " — ", &context),
        "project — feature/foo"
    );
}

#[test]
fn test_window_title_needs_from_template() {
    let default = WindowTitleNeeds::from_template("${projectName}${separator}${fileName}");
    assert!(!default.file_path);
    assert!(!default.relative_path);
    assert!(!default.file_stem);
    assert!(!default.remote);
    assert!(!default.app_name);
    assert!(!default.branch);

    let all = WindowTitleNeeds::from_template(
        "${filePath} ${relativePath} ${fileStem} ${remoteName} ${remoteHost} ${appName} ${branch}",
    );
    assert!(all.file_path);
    assert!(all.relative_path);
    assert!(all.file_stem);
    assert!(all.remote);
    assert!(all.app_name);
    assert!(all.branch);

    // `remote` is shared between the two remote-* placeholders; either one
    // flips the flag on its own.
    assert!(WindowTitleNeeds::from_template("${remoteName}").remote);
    assert!(WindowTitleNeeds::from_template("${remoteHost}").remote);
    assert!(!WindowTitleNeeds::from_template("${projectName}").remote);

    // Substrings and unrelated text must not trigger the expensive path.
    let noise = WindowTitleNeeds::from_template("filePath relativePath remote ${projectName}");
    assert!(!noise.file_path);
    assert!(!noise.relative_path);
    assert!(!noise.remote);
    assert!(!noise.branch);
}
