use super::*;

impl AcpThread {
    pub fn create_terminal(
        &self,
        command: String,
        args: Vec<String>,
        extra_env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
        output_byte_limit: Option<u64>,
        sandbox_wrap: Option<SandboxWrap>,
        shell: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Terminal>>> {
        let env = match &cwd {
            Some(dir) => self.project.update(cx, |project, cx| {
                project.environment().update(cx, |env, cx| {
                    env.directory_environment(dir.as_path().into(), cx)
                })
            }),
            None => Task::ready(None).shared(),
        };
        let env = cx.spawn(async move |_, _| {
            let mut env = env.await.unwrap_or_default();

            disable_pagers_through_env(&mut env);

            for (name, value) in extra_env {
                env.insert(name, value);
            }
            env
        });

        let project = self.project.clone();
        let language_registry = project.read(cx).languages().clone();
        let is_windows = project.read(cx).path_style(cx).is_windows();
        // Headless hosts (e.g. the eval CLI) have no controlling TTY, so PTY
        // setup fails with `ENOTTY`. Run the command non-interactively and
        // without a PTY in that case.
        let headless = HeadlessTerminal::is_enabled(cx);

        let terminal_id = acp_v2::TerminalId::new(Uuid::new_v4().to_string());
        let terminal_task = cx.spawn({
            let terminal_id = terminal_id.clone();
            async move |_this, cx| {
                let env = env.await;

                let mut builder = ShellBuilder::new(&Shell::Program(shell), is_windows);
                if headless
                    || (cfg!(any(target_os = "linux", target_os = "windows"))
                        && sandbox_wrap.is_some())
                {
                    builder = builder.non_interactive();
                }
                let (task_command, task_args) = builder
                    .redirect_stdin_to_dev_null()
                    .build(Some(command.clone()), &args);
                // The sandbox owns the network proxy (for restricted-network
                // policies) and injects the child's proxy env vars, returning
                // the env to spawn with.
                let (task_command, task_args, task_env, sandbox) = cx
                    .background_spawn(prepare_sandbox_wrap(
                        task_command,
                        task_args,
                        cwd.clone(),
                        sandbox_wrap,
                        env,
                    ))
                    .await?;
                let terminal = project
                    .update(cx, |project, cx| {
                        project.create_terminal_task(
                            task::SpawnInTerminal {
                                command: Some(task_command),
                                args: task_args,
                                cwd: cwd.clone(),
                                env: task_env,
                                ..Default::default()
                            },
                            cx,
                        )
                    })
                    .await?;

                anyhow::Ok(cx.new(|cx| {
                    Terminal::new(
                        terminal_id,
                        &format!("{} {}", command, args.join(" ")),
                        cwd,
                        output_byte_limit.map(|l| l as usize),
                        terminal,
                        language_registry,
                        sandbox,
                        cx,
                    )
                }))
            }
        });

        cx.spawn(async move |this, cx| {
            let terminal = terminal_task.await?;
            this.update(cx, |this, _cx| {
                this.terminals.insert(terminal_id, terminal.clone());
                terminal
            })
        })
    }

    pub fn kill_terminal(
        &mut self,
        terminal_id: acp_v2::TerminalId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.terminals
            .get(&terminal_id)
            .ok_or_else(|| terminal_not_found(&terminal_id))?
            .update(cx, |terminal, cx| {
                terminal.kill(cx);
            });

        Ok(())
    }

    pub fn release_terminal(
        &mut self,
        terminal_id: acp_v2::TerminalId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.terminals
            .remove(&terminal_id)
            .ok_or_else(|| terminal_not_found(&terminal_id))?
            .update(cx, |terminal, cx| {
                terminal.kill(cx);
            });

        Ok(())
    }

    pub fn terminal(&self, terminal_id: acp_v2::TerminalId) -> Result<Entity<Terminal>> {
        self.terminals
            .get(&terminal_id)
            .cloned()
            .ok_or_else(|| terminal_not_found(&terminal_id))
    }

    pub fn register_terminal_created(
        &mut self,
        terminal_id: acp_v2::TerminalId,
        command_label: String,
        working_dir: Option<PathBuf>,
        output_byte_limit: Option<u64>,
        terminal: Entity<::terminal::Terminal>,
        cx: &mut Context<Self>,
    ) -> Entity<Terminal> {
        let language_registry = self.project.read(cx).languages().clone();

        let entity = cx.new(|cx| {
            Terminal::new(
                terminal_id.clone(),
                &command_label,
                working_dir.clone(),
                output_byte_limit.map(|l| l as usize),
                terminal,
                language_registry,
                // External terminal providers manage their own sandboxing
                // (if any). We don't wrap their commands.
                None,
                cx,
            )
        });
        self.terminals.insert(terminal_id.clone(), entity.clone());
        entity
    }

    pub fn mark_as_subagent_output(&mut self, cx: &mut Context<Self>) {
        for entry in self.entries.iter_mut().rev() {
            if let AgentThreadEntry::AssistantMessage(assistant_message) = entry {
                assistant_message.is_subagent_output = true;
                cx.notify();
                return;
            }
        }
    }

    pub fn upsert_display_terminal(
        &mut self,
        terminal_id: acp_v2::TerminalId,
        patch: DisplayTerminalPatch,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let terminal = self.ensure_display_terminal(terminal_id, cx);
        terminal.update(cx, |terminal, cx| terminal.apply_display_patch(patch, cx))
    }

    pub fn append_display_terminal_output(
        &mut self,
        terminal_id: acp_v2::TerminalId,
        data: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let terminal = self.ensure_display_terminal(terminal_id, cx);
        terminal.update(cx, |terminal, cx| terminal.append_display_bytes(data, cx))
    }

    pub(super) fn ensure_display_terminal(
        &mut self,
        terminal_id: acp_v2::TerminalId,
        cx: &mut Context<Self>,
    ) -> Entity<Terminal> {
        if let Some(terminal) = self.terminals.get(&terminal_id) {
            return terminal.clone();
        }
        let builder = ::terminal::TerminalBuilder::new_display_only(
            ::terminal::terminal_settings::CursorShape::default(),
            ::terminal::terminal_settings::AlternateScroll::On,
            None,
            0,
            cx.background_executor(),
            self.project.read(cx).path_style(cx),
        );
        let terminal = cx.new(|cx| builder.subscribe(cx));
        self.register_display_terminal(terminal_id, None, None, None, terminal, cx)
    }

    fn register_display_terminal(
        &mut self,
        terminal_id: acp_v2::TerminalId,
        command: Option<&str>,
        cwd: Option<PathBuf>,
        output_byte_limit: Option<u64>,
        terminal: Entity<::terminal::Terminal>,
        cx: &mut Context<Self>,
    ) -> Entity<Terminal> {
        let language_registry = self.project.read(cx).languages().clone();
        let entity = cx.new(|cx| {
            Terminal::new_display(
                terminal_id.clone(),
                command,
                cwd,
                output_byte_limit.map(|limit| limit as usize),
                terminal,
                language_registry,
                cx,
            )
        });
        // Provider state can change without another tool-call update.
        cx.observe(&entity, |this, terminal, cx| {
            for (index, entry) in this.entries.iter().enumerate() {
                if entry
                    .terminals()
                    .any(|entry_terminal| entry_terminal == &terminal)
                {
                    cx.emit(AcpThreadEvent::EntryUpdated(index));
                }
            }
            cx.notify();
        })
        .detach();
        self.terminals.insert(terminal_id.clone(), entity.clone());
        if let Some(chunks) = self.pending_terminal_output.remove(&terminal_id) {
            entity.update(cx, |terminal, cx| {
                for data in chunks {
                    terminal.write_display_output(&data, cx);
                }
            });
        }
        if let Some(status) = self.pending_terminal_exit.remove(&terminal_id) {
            entity.update(cx, |terminal, cx| terminal.finish_display(status, cx));
        }
        entity
    }

    pub fn on_terminal_provider_event(
        &mut self,
        event: TerminalProviderEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TerminalProviderEvent::Created {
                terminal_id,
                label,
                cwd,
                output_byte_limit,
                terminal,
            } => {
                let terminal_id = acp_v2::TerminalId::new(terminal_id.0);
                let entity = self
                    .terminals
                    .get(&terminal_id)
                    .cloned()
                    .unwrap_or_else(|| {
                        self.register_display_terminal(
                            terminal_id,
                            Some(&label),
                            cwd.clone(),
                            output_byte_limit,
                            terminal,
                            cx,
                        )
                    });
                // A prior reference may already have a view; keep its renderer when metadata arrives.
                entity.update(cx, |terminal, cx| {
                    terminal.initialize_legacy_display(
                        &label,
                        cwd,
                        output_byte_limit.map(|limit| limit as usize),
                        cx,
                    );
                });

                cx.notify();
            }
            TerminalProviderEvent::Output { terminal_id, data } => {
                let terminal_id = acp_v2::TerminalId::new(terminal_id.0);
                if let Some(entity) = self.terminals.get(&terminal_id) {
                    entity.update(cx, |term, cx| {
                        term.write_display_output(&data, cx);
                    });
                } else {
                    self.pending_terminal_output
                        .entry(terminal_id)
                        .or_default()
                        .push(data);
                }
            }
            TerminalProviderEvent::TitleChanged { terminal_id, title } => {
                let terminal_id = acp_v2::TerminalId::new(terminal_id.0);
                if let Some(entity) = self.terminals.get(&terminal_id) {
                    entity.update(cx, |term, cx| {
                        term.inner().update(cx, |inner, cx| {
                            inner.breadcrumb_text = title;
                            cx.emit(::terminal::Event::BreadcrumbsChanged);
                        })
                    });
                }
            }
            TerminalProviderEvent::Exit {
                terminal_id,
                status,
            } => {
                let terminal_id = acp_v2::TerminalId::new(terminal_id.0);
                if let Some(entity) = self.terminals.get(&terminal_id) {
                    entity.update(cx, |term, cx| term.finish_display(status, cx));
                } else {
                    self.pending_terminal_exit
                        .entry(terminal_id)
                        .or_insert(status);
                }
            }
        }
    }
}
