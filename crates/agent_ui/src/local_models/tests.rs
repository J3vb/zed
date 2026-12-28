use super::*;

fn file(path: &str, size: u64) -> HubFile {
    HubFile {
        path: path.into(),
        size,
    }
}

fn version(tag: &str, size: u64) -> ModelVersion {
    ModelVersion {
        tag: tag.into(),
        size,
    }
}

#[test]
fn versions_follow_llama_cpp_tags() {
    let versions = versions_from_files(&[
        file("README.md", 1),
        file("mmproj-F16.gguf", 2),
        file("imatrix_unsloth.gguf", 2),
        file("Model-8B-Q4_K_M.gguf", 40),
        file("Model-8B-UD-Q4_K_XL.gguf", 50),
        file("other/Different-Q4_K_M.gguf", 999),
        file("BF16/Model-8B-BF16-00001-of-00002.gguf", 100),
        file("BF16/Model-8B-BF16-00002-of-00002.gguf", 60),
        file("model.q2_k.gguf", 20),
        file("plain.gguf", 5),
    ]);
    assert_eq!(
        versions,
        [
            version("Q2_K", 20),
            version("Q4_K_M", 40),
            version("Q4_K_XL", 50),
            version("BF16", 160),
        ]
    );
}

#[test]
fn fit_depends_on_gpu_and_shared_memory() {
    let shared = Hardware {
        total_memory: 128 * GIB,
        used_memory: 0,
        gpu: Some(Gpu {
            name: "Shared".into(),
            memory: None,
            used_memory: 0,
        }),
    };
    assert_eq!(shared.fit(49 * GIB), Fit::Fits);
    assert_eq!(shared.fit(80 * GIB), Fit::Tight);
    assert_eq!(shared.fit(120 * GIB), Fit::TooBig);

    let separate = Hardware {
        total_memory: 64 * GIB,
        used_memory: 0,
        gpu: Some(Gpu {
            name: "Separate".into(),
            memory: Some(16 * GIB),
            used_memory: 0,
        }),
    };
    assert_eq!(separate.fit(10 * GIB), Fit::Fits);
    assert_eq!(separate.fit(14 * GIB), Fit::Tight);
    assert_eq!(separate.fit(20 * GIB), Fit::Tight);
    assert_eq!(separate.fit(42 * GIB), Fit::Tight);
    assert_eq!(separate.fit(60 * GIB), Fit::TooBig);

    let more_vram_than_ram = Hardware {
        total_memory: 16 * GIB,
        used_memory: 0,
        gpu: Some(Gpu {
            name: "Big GPU".into(),
            memory: Some(24 * GIB),
            used_memory: 0,
        }),
    };
    assert_eq!(more_vram_than_ram.fit(17 * GIB), Fit::Fits);
    assert_eq!(more_vram_than_ram.fit(24 * GIB), Fit::Tight);
    assert_eq!(more_vram_than_ram.fit(32 * GIB), Fit::TooBig);

    let cpu_only = Hardware {
        total_memory: 32 * GIB,
        used_memory: 0,
        gpu: None,
    };
    assert_eq!(cpu_only.fit(10 * GIB), Fit::Fits);
    assert_eq!(cpu_only.fit(20 * GIB), Fit::Tight);
    assert_eq!(cpu_only.fit(28 * GIB), Fit::TooBig);
}

#[test]
fn default_version_prefers_q4_that_fits() {
    let versions = [
        version("Q2_K", 20 * GIB),
        version("Q4_K_S", 38 * GIB),
        version("Q4_K_M", 40 * GIB),
        version("Q8_0", 80 * GIB),
    ];
    let hardware = |total_memory| Hardware {
        total_memory,
        used_memory: 0,
        gpu: None,
    };
    let tag_for = |hardware: Option<&Hardware>| {
        default_version(&versions, hardware).map(|version| version.tag.as_str())
    };
    assert_eq!(tag_for(None), Some("Q4_K_M"));
    assert_eq!(tag_for(Some(&hardware(128 * GIB))), Some("Q4_K_M"));
    assert_eq!(tag_for(Some(&hardware(32 * GIB))), Some("Q2_K"));
    assert_eq!(tag_for(Some(&hardware(4 * GIB))), Some("Q2_K"));
    assert_eq!(default_version(&[], None), None);
}

#[test]
fn nvidia_memory_may_be_shared_or_split() {
    assert_eq!(
        parse_nvidia_smi("16376, 1024, NVIDIA GeForce RTX 4080 SUPER\n"),
        Some(Gpu {
            name: "NVIDIA GeForce RTX 4080 SUPER".into(),
            memory: Some(16376 * 1024 * 1024),
            used_memory: GIB,
        })
    );
    assert_eq!(
        parse_nvidia_smi("[N/A], [N/A], NVIDIA N1X\n"),
        Some(Gpu {
            name: "NVIDIA N1X".into(),
            memory: None,
            used_memory: 0,
        })
    );
    assert_eq!(
        parse_nvidia_smi("1024, 0, A\n1024, 0, B\n").and_then(|gpu| gpu.memory),
        Some(2 * GIB)
    );
    assert_eq!(parse_nvidia_smi("no devices were found"), None);
    assert_eq!(parse_nvidia_smi("Error, failed, driver not found"), None);
}

#[test]
fn only_loopback_servers_are_local() {
    for url in [
        "http://localhost:8080",
        "http://127.0.0.1:18080",
        "http://[::1]:8080",
    ] {
        assert!(is_local_url(url), "{url}");
    }
    for url in ["http://192.168.1.20:8080", "https://example.test", "nope"] {
        assert!(!is_local_url(url), "{url}");
    }
}

#[test]
fn hub_models_tolerate_missing_fields() {
    let models: Vec<HubModel> = serde_json::from_value(serde_json::json!([
        { "id": "a/b" },
        { "id": "c/d", "gated": "manual", "pipeline_tag": "text-to-image" },
        { "id": "e/f", "gated": false, "gguf": { "total": 1000, "architecture": "qwen" } }
    ]))
    .expect("hub models");
    assert!(!models[0].is_gated() && models[0].can_chat());
    assert_eq!(models[0].estimated_size(), None);
    assert!(models[1].is_gated() && !models[1].can_chat());
    assert!(!models[2].is_gated());
    assert_eq!(models[2].estimated_size(), Some(610));
}

#[test]
fn hub_repository_and_download_id_reject_path_traversal() {
    assert!(is_hub_repository("unsloth/Qwen3.5-2B-GGUF"));
    assert!(is_valid_hub_download_id("unsloth/Qwen3.5-2B-GGUF:Q4_K_M"));

    for invalid_repo in [
        "user/..",
        "user/.",
        "../repo",
        "./repo",
        "user/.hidden",
        "user/repo.",
        "user..name/repo",
        "user/repo/sub",
        "user/model.gguf",
    ] {
        assert!(!is_hub_repository(invalid_repo), "{invalid_repo}");
    }

    for invalid_id in [
        "user/..:Q4_K_M",
        "unsloth/Qwen3.5-2B-GGUF:",
        "unsloth/Qwen3.5-2B-GGUF:../evil",
        "unsloth/Qwen3.5-2B-GGUF:Q4/evil",
        "../local.gguf:Q4_K_M",
    ] {
        assert!(!is_valid_hub_download_id(invalid_id), "{invalid_id}");
    }
}
