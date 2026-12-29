#[cfg(windows)]
use anyhow::Context as _;
use anyhow::Result;
#[cfg(any(test, windows))]
use anyhow::ensure;
use gpui::AppContext as _;

#[derive(Clone, Copy)]
pub(crate) enum ListenerCheck {
    System,
    #[cfg(test)]
    SimulatedStopped,
}

impl ListenerCheck {
    pub(crate) async fn run(
        self,
        port: u16,
        expected: ModelListener,
        cx: &gpui::AsyncApp,
    ) -> Result<()> {
        #[cfg(test)]
        if matches!(self, Self::SimulatedStopped) {
            ensure!(
                matches!(expected, ModelListener::Stopped),
                "No managed model in this test"
            );
            return Ok(());
        }
        use futures::FutureExt as _;
        let mut timeout = cx
            .background_executor()
            .timer(std::time::Duration::from_secs(5))
            .fuse();
        let mut check = cx
            .background_spawn(check_model_listener(port, expected))
            .fuse();
        futures::select_biased! {
            result = check => result,
            _ = timeout => anyhow::bail!("Timed out checking the model port. Try again on the laptop."),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ModelListener {
    Stopped,
    #[cfg_attr(not(windows), expect(dead_code))]
    Managed {
        process_id: u32,
        allow_network: bool,
    },
}

#[cfg(windows)]
async fn check_model_listener(port: u16, expected: ModelListener) -> Result<()> {
    let windows =
        std::env::var_os("SystemRoot").context("Cannot locate Windows to check the model port")?;
    let output =
        util::command::new_command(std::path::PathBuf::from(windows).join("System32/netstat.exe"))
            .arg("-ano")
            .kill_on_drop(true)
            .output()
            .await
            .context("Cannot check the model port. Check Windows netstat and try again.")?;
    ensure!(
        output.status.success(),
        "Cannot check the model port. Check Windows netstat and try again."
    );
    verify_listeners(&String::from_utf8_lossy(&output.stdout), port, expected)
}

#[cfg(not(windows))]
async fn check_model_listener(_port: u16, _expected: ModelListener) -> Result<()> {
    anyhow::bail!("The model listener check for personal server mode requires Windows.")
}

#[cfg(any(test, windows))]
fn verify_listeners(table: &str, port: u16, expected: ModelListener) -> Result<()> {
    let mut found = false;
    let mut valid_table = false;
    for line in table.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() != Some("TCP") {
            continue;
        }
        let Some(address) = fields.next() else {
            continue;
        };
        // The state text is localized. A listening TCP socket has no remote port.
        if !matches!(fields.next(), Some("0.0.0.0:0" | "[::]:0")) {
            continue;
        }
        valid_table = true;
        let Some((host, local_port)) = address.rsplit_once(':') else {
            continue;
        };
        let owner = fields.last().and_then(|value| value.parse::<u32>().ok());
        if local_port.parse::<u16>().ok() != Some(port) {
            if let ModelListener::Managed {
                process_id,
                allow_network: false,
            } = expected
                && owner == Some(process_id)
            {
                ensure!(
                    matches!(host, "127.0.0.1" | "[::1]"),
                    "The model process also listens on the network. After work finishes, disable all shared model ports and restart llama.cpp in Local Agents → Server."
                );
            }
            continue;
        }
        let ModelListener::Managed {
            process_id,
            allow_network,
        } = expected
        else {
            anyhow::bail!(
                "Port {port} is still in use. Let all work finish, stop the model server, then retry."
            );
        };
        let expected_host = if allow_network {
            "0.0.0.0"
        } else {
            "127.0.0.1"
        };
        ensure!(
            owner == Some(process_id) && host == expected_host,
            "Another listener or a network binding was found on model port {port}. After work finishes, close direct access and start llama.cpp from Local Agents → Server on a private port."
        );
        found = true;
    }
    ensure!(
        valid_table && (found || matches!(expected, ModelListener::Stopped)),
        "Cannot verify Zed's model port {port}. Check Local Agents → Server and try again."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_managed_loopback_listener_passes() {
        let local = "TCP 127.0.0.1:8080 0.0.0.0:0 LISTENING 41";
        let managed = |process_id| ModelListener::Managed {
            process_id,
            allow_network: false,
        };
        assert!(verify_listeners(local, 8080, managed(41)).is_ok());
        let unrelated = "TCP 0.0.0.0:9090 0.0.0.0:0 LISTENING 42";
        assert!(verify_listeners(&format!("{local}\n{unrelated}"), 8080, managed(41)).is_ok());
        assert!(verify_listeners(local, 8080, managed(43)).is_err());
        assert!(verify_listeners(local, 9080, managed(41)).is_err());
        assert!(verify_listeners(local, 8080, ModelListener::Stopped).is_err());
        assert!(verify_listeners(local, 9080, ModelListener::Stopped).is_ok());
        assert!(verify_listeners("", 8080, ModelListener::Stopped).is_err());
        for other in [
            "TCP 0.0.0.0:8080 0.0.0.0:0 LISTENING 41",
            "TCP 0.0.0.0:9090 0.0.0.0:0 LISTENING 41",
            "TCP [::]:8080 [::]:0 LISTENING 41",
            "TCP 192.0.2.1:8080 0.0.0.0:0 LISTENING 42",
            "TCP [::1]:8080 [::]:0 LISTENING 42",
        ] {
            assert!(verify_listeners(&format!("{local}\n{other}"), 8080, managed(41)).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_checks_the_process_owning_a_temporary_local_port() -> Result<()> {
        use std::net::{Ipv4Addr, TcpListener};
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let managed = ModelListener::Managed {
            process_id: std::process::id(),
            allow_network: false,
        };
        futures::executor::block_on(async {
            check_model_listener(port, managed).await?;
            assert!(
                check_model_listener(port, ModelListener::Stopped)
                    .await
                    .is_err()
            );
            Ok(())
        })
    }
}
