use super::*;

impl LocalModelStore {
    pub fn engine(&self) -> &EngineState {
        &self.engine
    }

    /// Where the server's program comes from, once known.
    pub fn program(&self) -> Option<ProgramSource> {
        self.program
    }

    #[cfg(test)]
    pub fn set_program(&mut self, program: ProgramSource) {
        self.program = Some(program);
    }

    pub fn detect_program(&mut self, cx: &mut Context<Self>) {
        let settings = LlamaCppLanguageModelProvider::settings(cx).server.clone();
        let fs = <dyn Fs>::global(cx);
        self.program_task = Some(cx.spawn(async move |this, cx| {
            let program = cx
                .background_spawn(
                    async move { ProgramSource::detect(&settings, fs.as_ref()).await },
                )
                .await;
            this.update(cx, |this, cx| {
                this.program = Some(program);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn install_progress(&self) -> Option<&InstallProgress> {
        self.installing.as_ref().map(|(progress, _)| &**progress)
    }

    #[cfg(test)]
    pub fn set_installing(&mut self, progress: Arc<InstallProgress>, cx: &mut Context<Self>) {
        self.installing = Some((
            progress,
            cx.spawn(async move |_, _| futures::future::pending().await),
        ));
        cx.notify();
    }

    /// Downloads llama.cpp and starts it.
    pub fn install_engine(&mut self, cx: &mut Context<Self>) {
        if self.installing.is_some() || self.owns_engine() {
            return;
        }
        self.error = None;
        let progress = Arc::new(InstallProgress::default());
        let installed = cx.background_spawn(install(
            cx.http_client(),
            <dyn Fs>::global(cx),
            cx.background_executor().clone(),
            progress.clone(),
        ));
        let task = cx.spawn(async move |this, cx| {
            let mut installed = installed.fuse();
            let result = loop {
                let timer = cx.background_executor().timer(INSTALL_PROGRESS_INTERVAL);
                futures::select_biased! {
                    result = installed => break result,
                    _ = timer.fuse() => {
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }
            };
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.program = Some(ProgramSource::InstalledByZed);
                        this.start_engine(cx);
                    }
                    Err(error) => this.set_error(format!("{error:#}"), cx),
                }
                this.installing = None;
                cx.notify();
            })
            .ok();
        });
        self.installing = Some((progress, task));
        cx.notify();
    }

    pub fn cancel_install(&mut self, cx: &mut Context<Self>) {
        self.installing = None;
        cx.notify();
    }

    pub fn is_starting_engine(&self) -> bool {
        self.engine_task.is_some()
            || self.engine_process.is_some()
                && matches!(
                    self.engine,
                    EngineState::Offline(_) | EngineState::Connecting
                )
    }

    /// Whether Zed runs the server, instead of another program or computer.
    pub fn owns_engine(&self) -> bool {
        self.engine_process.is_some() || self.engine_task.is_some()
    }

    /// Whether the running server doesn't use the current settings yet.
    pub fn needs_restart(&self, cx: &App) -> bool {
        self.running_config.is_some() && self.running_config != self.engine_config(cx).ok()
    }

    pub fn needs_restart_for(&self, model: &str, cx: &App) -> bool {
        self.running_config.as_ref().is_some_and(|config| {
            let wanted = LlamaCppLanguageModelProvider::settings(cx)
                .server
                .models
                .get(model)
                .and_then(|options| options.context_size);
            config.context_size(model) != wanted
        })
    }

    pub fn api_url(&self) -> &SharedString {
        &self.api_url
    }

    pub fn api_key(&self) -> Option<Arc<str>> {
        self.api_key_state.key(&self.api_url)
    }

    /// The environment variable that holds the API key, which the settings can't change.
    pub fn api_key_variable(&self) -> Option<&SharedString> {
        self.api_key_state
            .is_from_env_var()
            .then(|| self.api_key_state.env_var_name())
    }

    pub fn network_address(&self) -> Option<IpAddr> {
        self.network_address
    }

    pub fn set_error(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    pub fn is_pending(&self, model: &str) -> bool {
        self.pending_actions.contains_key(model)
    }

    pub fn download_progress(&self, model: &str) -> Option<DownloadProgress> {
        self.downloads.get(model).copied()
    }

    pub fn state_of(&self, model: &str) -> Option<ModelState> {
        self.engine
            .entries()
            .iter()
            .find(|entry| entry.id == model)
            .map(ModelState::of)
    }

    /// Memory of this computer, unless the server runs on another one.
    pub fn hardware(&self) -> Option<&Hardware> {
        self.hardware.as_ref().filter(|_| self.is_local())
    }

    #[cfg(test)]
    pub fn set_hardware(&mut self, hardware: Option<Hardware>) {
        self.hardware = hardware;
    }

    pub fn is_local(&self) -> bool {
        is_local_url(&self.api_url)
    }

    pub fn detect_hardware(&mut self, cx: &mut Context<Self>) {
        let has_gpu = self
            .hardware
            .as_ref()
            .is_none_or(|hardware| hardware.gpu.is_some());
        self.hardware_task = Some(cx.spawn(async move |this, cx| {
            let (hardware, network_address) = cx
                .background_spawn(async move {
                    let gpu = if has_gpu {
                        detect_nvidia_gpu().await
                    } else {
                        None
                    };
                    let network_address = network_address();
                    let system = System::new_with_specifics(
                        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
                    );
                    let hardware = Hardware {
                        total_memory: system.total_memory(),
                        used_memory: system.used_memory(),
                        gpu,
                    };
                    (hardware, network_address)
                })
                .await;
            this.update(cx, |this, cx| {
                this.hardware = Some(hardware);
                this.network_address = network_address;
                cx.notify();
            })
            .ok();
        }));
    }
}
