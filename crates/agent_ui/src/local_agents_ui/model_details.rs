use super::{BYTES_PER_GB, Row};
use crate::local_models::{Fit, Hardware, update_llama_cpp_settings};
use language_model::{LanguageModel, LanguageModelRegistry};
use language_models::provider::llama_cpp::PROVIDER_ID;
use llama_cpp::ModelEntry;
use settings::LlamaCppModelSettingsContent;
use ui::prelude::*;

pub(super) fn local_language_model(model: &str, cx: &App) -> Option<LanguageModel> {
    LanguageModelRegistry::read_global(cx)
        .provider(&PROVIDER_ID)?
        .provided_models(cx)
        .into_iter()
        .find(|provided| provided.id.0.as_ref() == model)
}

/// The largest context the model was made for.
pub(super) fn max_context(row: &Row, entry: &ModelEntry) -> Option<u64> {
    entry
        .meta
        .as_ref()
        .and_then(|meta| meta.n_ctx_train)
        .or_else(|| row.hub_model.as_ref()?.gguf.as_ref()?.context_length)
}

pub(super) fn update_model_options(
    model: SharedString,
    cx: &App,
    update: impl FnOnce(&mut LlamaCppModelSettingsContent) + Send + 'static,
) {
    update_llama_cpp_settings(cx, move |settings| {
        let models = settings
            .server
            .get_or_insert_default()
            .models
            .get_or_insert_default();
        update(models.entry(model.to_string()).or_default());
        models.retain(|_, options| *options != LlamaCppModelSettingsContent::default());
    });
}

/// The part of a `user/repo:TAG` before the tag. Names of other models, such as
/// paths, have no repository and stay whole.
pub(super) fn repository_of(model: &str) -> &str {
    match model.rsplit_once(':') {
        Some((repository, _)) if is_hub_repository(repository) => repository,
        _ => model,
    }
}

pub(super) fn tag_of(model: &str) -> Option<&str> {
    let (repository, tag) = model.rsplit_once(':')?;
    is_hub_repository(repository).then_some(tag)
}

pub(super) fn is_hub_repository(name: &str) -> bool {
    crate::local_models::is_hub_repository(name)
}

pub(super) fn display_name(repository: &str) -> String {
    let name = repository.rsplit(['/', '\\']).next().unwrap_or(repository);
    let name = name.strip_suffix(".gguf").unwrap_or(name);
    name.strip_suffix("-GGUF").unwrap_or(name).to_string()
}

pub(super) fn describe(row: &Row) -> String {
    let mut parts = Vec::new();
    if let Some(model) = &row.hub_model {
        if let Some(facts) = &model.gguf {
            parts.extend(
                facts
                    .total
                    .map(|count| format!("{} parameters", format_count(count))),
            );
            parts.extend(facts.architecture.clone());
            parts.extend(
                facts
                    .context_length
                    .map(|tokens| format!("{} context", format_count(tokens))),
            );
        }
        parts.extend(
            model
                .downloads
                .map(|count| format!("{} downloads", format_count(count))),
        );
    }
    if parts.is_empty() {
        return if row.installed.is_empty() {
            "No details available".into()
        } else {
            "On this llama.cpp server".into()
        };
    }
    parts.join(" · ")
}

pub(super) fn format_count(count: u64) -> String {
    let count = count as f64;
    if count >= 1e12 {
        format!("{:.1}T", count / 1e12)
    } else if count >= 1e9 {
        format!("{:.0}B", count / 1e9)
    } else if count >= 1e6 {
        format!("{:.0}M", count / 1e6)
    } else if count >= 1e3 {
        format!("{:.0}K", count / 1e3)
    } else {
        format!("{count}")
    }
}

pub(super) fn format_size(bytes: u64) -> String {
    let gigabytes = bytes as f64 / BYTES_PER_GB;
    if gigabytes >= 10. {
        format!("{gigabytes:.0} GB")
    } else if gigabytes >= 1. {
        format!("{gigabytes:.1} GB")
    } else {
        format!("{:.0} MB", gigabytes * 1000.)
    }
}

/// Memory is sold in binary gigabytes, unlike downloads.
fn format_memory(bytes: u64) -> String {
    format!("{:.0} GB", bytes as f64 / (1024. * 1024. * 1024.))
}

pub(super) struct MemoryMeter {
    pub(super) id: &'static str,
    pub(super) used: u64,
    pub(super) total: u64,
    pub(super) label: String,
}

pub(super) fn memory_meters(hardware: &Hardware) -> (Option<SharedString>, Vec<MemoryMeter>) {
    let meter = |id: &'static str, used: u64, total: u64, kind: &str| MemoryMeter {
        id,
        used,
        total,
        label: format!(
            "{} of {} {kind} in use",
            format_memory(used),
            format_memory(total)
        ),
    };
    let gpu = hardware.gpu.as_ref();
    let gpu_memory = gpu.and_then(|gpu| Some((gpu.used_memory, gpu.memory?)));
    // Without its own memory, a GPU uses the computer's shared memory.
    let ram_label = if gpu.is_some() && gpu_memory.is_none() {
        "shared memory"
    } else {
        "RAM"
    };
    let mut meters = Vec::new();
    if let Some((used, total)) = gpu_memory {
        meters.push(meter("local-agents-gpu", used, total, "GPU memory"));
    }
    meters.push(meter(
        "local-agents-memory",
        hardware.used_memory,
        hardware.total_memory,
        ram_label,
    ));
    (gpu.map(|gpu| gpu.name.clone()), meters)
}

pub(super) fn fit_label(fit: Fit) -> Label {
    let (text, color) = match fit {
        Fit::Fits => ("Fits", Color::Success),
        Fit::Tight => ("Might fit, tight", Color::Warning),
        Fit::TooBig => ("Too big", Color::Error),
    };
    Label::new(text).size(LabelSize::Small).color(color)
}
