use super::{Mode, Panel, input};
use editor::Editor;
use gpui::{App, Context, Entity, Task, Window};
use personal_backup::RecoveryCode;
use std::time::Duration;
use util::ResultExt as _;

pub(super) struct SecretFields {
    pub mode: Mode,
    pub password: Entity<Editor>,
    pub recovery: Entity<Editor>,
    pub code: Option<RecoveryCode>,
    reveal: Option<Task<()>>,
}

impl SecretFields {
    pub fn new(mode: Mode, window: &mut Window, cx: &mut App) -> Self {
        Self {
            mode,
            password: input("Server password", "", true, window, cx),
            recovery: input(
                "Recovery code, or blank for this laptop",
                "",
                true,
                window,
                cx,
            ),
            code: None,
            reveal: None,
        }
    }

    pub fn showing(&self) -> bool {
        self.code.is_some() || self.reveal.as_ref().is_some_and(|task| !task.is_ready())
    }
}

impl Panel {
    pub(super) fn toggle_code(&mut self, cx: &mut Context<Self>) {
        if self.secrets.showing() {
            self.secrets.reveal = None;
            self.secrets.code = None;
            cx.notify();
            return;
        }
        let read = cx.spawn(async move |_, cx| crate::backup::recovery(cx, false).await);
        self.display_code(read, cx);
    }

    pub(super) fn display_code(
        &mut self,
        read: Task<anyhow::Result<RecoveryCode>>,
        cx: &mut Context<Self>,
    ) {
        // Keeping this task on the panel also cancels a late keychain reply on navigation.
        self.secrets.reveal = Some(cx.spawn(async move |this, cx| {
            let code = match read.await {
                Ok(code) => code,
                Err(error) => {
                    this.update(cx, |panel, cx| {
                        panel
                            .controller
                            .update(cx, |state, cx| state.fail(error, cx));
                        cx.notify();
                    })
                    .log_err();
                    return;
                }
            };
            if this
                .update(cx, |panel, cx| {
                    panel.secrets.code = Some(code);
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_secs(60))
                .await;
            this.update(cx, |panel, cx| {
                panel.secrets.code = None;
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }
}
