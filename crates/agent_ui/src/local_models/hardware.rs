use super::GIB;
use crate::local_engine::nvidia_smi_program;
use gpui::SharedString;
use util::command::new_command;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gpu {
    pub name: SharedString,
    /// Absent when the GPU shares the computer's memory.
    pub memory: Option<u64>,
    pub used_memory: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hardware {
    pub total_memory: u64,
    pub used_memory: u64,
    pub gpu: Option<Gpu>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fit {
    Fits,
    Tight,
    TooBig,
}

impl Hardware {
    /// Estimates whether a model of this size runs well: in GPU memory with
    /// headroom for the system, or in half of the memory when that is shared
    /// or the GPU's memory is unknown.
    pub fn fit(&self, model_size: u64) -> Fit {
        let needed = model_size
            .saturating_add(model_size / 10)
            .saturating_add(GIB);
        let (comfortable, limit) = match self.gpu.as_ref().and_then(|gpu| gpu.memory) {
            Some(gpu_memory) => {
                let comfortable = gpu_memory / 100 * 85;
                let limit = comfortable.saturating_add(self.total_memory / 100 * 75);
                (comfortable, limit)
            }
            None => (self.total_memory / 2, self.total_memory / 100 * 85),
        };
        if needed <= comfortable {
            Fit::Fits
        } else if needed <= limit {
            Fit::Tight
        } else {
            Fit::TooBig
        }
    }
}

pub(super) async fn detect_nvidia_gpu() -> Option<Gpu> {
    let output = new_command(nvidia_smi_program())
        .args([
            "--query-gpu=memory.total,memory.used,name",
            "--format=csv,noheader,nounits",
        ])
        .kill_on_drop(true)
        .output()
        .await
        // Computers without an NVIDIA GPU don't have this tool.
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_nvidia_smi(&String::from_utf8_lossy(&output.stdout))
}

pub(super) fn parse_nvidia_smi(output: &str) -> Option<Gpu> {
    let mut gpus = output.lines().filter_map(|line| {
        let mut fields = line.splitn(3, ',').map(str::trim);
        let mut bytes = || {
            let field = fields.next()?;
            if let Ok(mebibytes) = field.parse::<u64>() {
                Some(Some(mebibytes.saturating_mul(1024 * 1024)))
            } else if field.starts_with('[') && field.ends_with(']') {
                // Unified-memory GPUs report `[N/A]` or `[Not Supported]`.
                Some(None)
            } else {
                None
            }
        };
        let (memory, used_memory) = (bytes()?, bytes()?);
        let name = fields.next().filter(|name| !name.is_empty())?;
        Some((
            SharedString::from(name.to_string()),
            memory,
            used_memory.unwrap_or(0),
        ))
    });
    let (name, mut memory, mut used_memory) = gpus.next()?;
    for (_, other_memory, other_used_memory) in gpus {
        used_memory = used_memory.saturating_add(other_used_memory);
        memory = memory
            .zip(other_memory)
            .map(|(memory, other)| memory.saturating_add(other));
    }
    Some(Gpu {
        name,
        memory,
        used_memory,
    })
}
