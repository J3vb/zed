use super::*;
use personal_update::Installation;

impl AutoUpdater {
    pub(super) async fn update_personal(
        this: Entity<Self>,
        installation: Installation,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let (client, current_version, previous_status) = this.update(cx, |this, cx| {
            let previous_status = mem::replace(&mut this.status, AutoUpdateStatus::Checking);
            cx.notify();
            (
                this.client.http_client(),
                this.current_version.clone(),
                previous_status,
            )
        });
        let current_version = match &previous_status {
            AutoUpdateStatus::Updated { version } => version.clone(),
            _ => current_version,
        };

        let release = installation.latest_release(client.clone()).await?;
        if !release.is_newer_than(&current_version) {
            this.update(cx, |this, cx| {
                this.status = if previous_status.is_updated() {
                    previous_status
                } else {
                    if this.update_check_type.is_manual() {
                        cx.emit(AutoUpdateEvent::UpToDate);
                    }
                    AutoUpdateStatus::Idle
                };
                cx.notify();
            });
            return Ok(());
        }

        let is_downloaded = cx
            .background_spawn({
                let release = release.clone();
                async move { release.is_downloaded().await }
            })
            .await;
        if !is_downloaded {
            release.prepare_download().await?;
            this.update(cx, |this, cx| {
                this.status = AutoUpdateStatus::Downloading {
                    version: release.version.clone(),
                    progress: None,
                };
                cx.notify();
            });
            let progress_entity = this.clone();
            let mut progress_cx = cx.clone();
            download_release(
                &release.partial_download(),
                ReleaseAsset {
                    version: release.version.to_string(),
                    url: release.url.clone(),
                },
                client,
                move |new_progress| {
                    progress_entity.update(&mut progress_cx, |this, cx| {
                        if let AutoUpdateStatus::Downloading { progress, .. } = &mut this.status {
                            *progress = new_progress;
                            cx.notify();
                        }
                    });
                },
            )
            .await
            .context("Failed to download the update")?;
            cx.background_spawn({
                let release = release.clone();
                async move { release.finish_download().await }
            })
            .await?;
        }

        let installer_arguments = installation.installer_arguments()?;
        this.update(cx, |this, cx| {
            // The installer can only replace Zed after it has quit, so it takes Zed's place in the
            // restart and opens the new version when it is done.
            cx.set_restart_path(release.installer.clone());
            cx.set_restart_arguments(installer_arguments);
            this.set_should_show_update_notification(true, cx)
                .detach_and_log_err(cx);
            this.status = AutoUpdateStatus::Updated {
                version: release.version.clone(),
            };
            cx.notify();
        });
        release.remove_other_downloads().await
    }
}
