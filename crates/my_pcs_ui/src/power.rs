#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Power {
    PluggedIn,
    Battery { percent: u8 },
}

#[cfg(windows)]
pub(crate) fn now() -> Power {
    use anyhow::Context as _;
    use util::ResultExt as _;
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is valid for the whole call.
    let result = unsafe { GetSystemPowerStatus(&mut status) };
    if result
        .context("could not read the power status")
        .log_err()
        .is_none()
    {
        return Power::PluggedIn;
    }
    from_windows(status.ACLineStatus, status.BatteryLifePercent)
}

#[cfg(any(windows, test))]
fn from_windows(line: u8, percent: u8) -> Power {
    const OFFLINE: u8 = 0;
    if line == OFFLINE {
        // 255 means that Windows does not know it.
        Power::Battery { percent }
    } else {
        Power::PluggedIn
    }
}

#[cfg(not(windows))]
pub(crate) fn now() -> Power {
    let Ok(supplies) = std::fs::read_dir("/sys/class/power_supply") else {
        return Power::PluggedIn;
    };
    supplies
        .flatten()
        .find_map(|supply| {
            let read = |file| std::fs::read_to_string(supply.path().join(file)).ok();
            if read("status")?.trim() != "Discharging" {
                return None;
            }
            let percent = read("capacity")?.trim().parse().ok()?;
            Some(Power::Battery { percent })
        })
        .unwrap_or(Power::PluggedIn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reads_the_windows_values() {
        assert_eq!(from_windows(0, 40), Power::Battery { percent: 40 });
        assert_eq!(from_windows(0, 255), Power::Battery { percent: 255 });
        assert_eq!(from_windows(1, 40), Power::PluggedIn);
        assert_eq!(from_windows(255, 255), Power::PluggedIn);
    }
}
