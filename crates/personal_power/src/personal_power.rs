use anyhow::{Result, ensure};
use std::net::Ipv4Addr;

#[cfg(windows)]
mod network;
#[cfg(windows)]
mod session;

#[cfg(windows)]
pub use network::PrivateNetwork;
#[cfg(windows)]
pub use session::SessionMonitor;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerStatus {
    pub source: PowerSource,
    pub keeping_awake: bool,
}

#[derive(Default)]
pub struct PowerManager {
    #[cfg(windows)]
    request: Option<(u64, power::Request)>,
}

impl PowerManager {
    /// Pass whether any task is actively working, including on ticks when only power may have changed.
    #[cfg(windows)]
    pub fn update(&mut self, working: bool, keep_awake_on_battery: bool) -> Result<PowerStatus> {
        update_request(
            &mut self.request,
            power::supply(),
            working,
            keep_awake_on_battery,
            power::Request::new,
        )
    }

    #[cfg(not(windows))]
    pub fn update(&mut self, working: bool, _keep_awake_on_battery: bool) -> Result<PowerStatus> {
        ensure!(
            !working,
            "System sleep requests are only supported on Windows"
        );
        Ok(PowerStatus {
            source: PowerSource::Unknown,
            keeping_awake: false,
        })
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
struct Supply {
    last_wake: u64,
    source: PowerSource,
    critical: bool,
}

#[cfg(any(windows, test))]
fn update_request<T>(
    request: &mut Option<(u64, T)>,
    supply: Result<Supply>,
    working: bool,
    keep_awake_on_battery: bool,
    acquire: impl FnOnce() -> Result<T>,
) -> Result<PowerStatus> {
    let supply = supply.inspect_err(|_| *request = None)?;
    let allowed = match supply.source {
        PowerSource::Ac => true,
        PowerSource::Battery => keep_awake_on_battery,
        PowerSource::Unknown => false,
    };
    if !working || !allowed || supply.critical {
        *request = None;
    } else if request
        .as_ref()
        .is_none_or(|(previous, _)| *previous != supply.last_wake)
    {
        // Windows cancels outstanding requests on manual sleep, even if the handle survives.
        *request = None;
        *request = Some((supply.last_wake, acquire()?));
    }
    Ok(PowerStatus {
        source: supply.source,
        keeping_awake: request.is_some(),
    })
}

#[cfg(windows)]
mod power {
    use super::{PowerSource, Supply};
    use anyhow::{Context, Result};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::{
        Win32::{
            Foundation::HANDLE,
            System::{
                Power::{
                    CallNtPowerInformation, GetSystemPowerStatus, LastWakeTime, PowerClearRequest,
                    PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
                    SYSTEM_POWER_STATUS,
                },
                SystemServices::POWER_REQUEST_CONTEXT_VERSION,
                Threading::{
                    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
                },
                WindowsProgramming::{
                    AC_LINE_OFFLINE, AC_LINE_ONLINE, BATTERY_FLAG_CRITICAL, BATTERY_FLAG_UNKNOWN,
                },
            },
        },
        core::PWSTR,
    };

    pub(super) fn last_wake() -> Result<u64> {
        let mut time = 0u64;
        unsafe {
            CallNtPowerInformation(
                LastWakeTime,
                None,
                0,
                Some((&raw mut time).cast()),
                size_of::<u64>() as u32,
            )
        }
        .ok()
        .context("Cannot read the last Windows wake time")?;
        Ok(time)
    }

    pub(super) fn supply() -> Result<Supply> {
        let mut status = SYSTEM_POWER_STATUS::default();
        unsafe { GetSystemPowerStatus(&mut status) }.context("Cannot read Windows power status")?;
        Ok(decode(status, last_wake()?))
    }

    fn decode(status: SYSTEM_POWER_STATUS, last_wake: u64) -> Supply {
        let flags = u32::from(status.BatteryFlag);
        let source = match u32::from(status.ACLineStatus) {
            AC_LINE_ONLINE => PowerSource::Ac,
            AC_LINE_OFFLINE => PowerSource::Battery,
            _ => PowerSource::Unknown,
        };
        Supply {
            last_wake,
            source,
            critical: if flags == BATTERY_FLAG_UNKNOWN {
                source != PowerSource::Ac
            } else {
                flags & BATTERY_FLAG_CRITICAL != 0
            },
        }
    }

    #[test]
    fn decodes_power_flags_conservatively() {
        let decode_flags = |line: u8, flags: u8| {
            decode(
                SYSTEM_POWER_STATUS {
                    ACLineStatus: line,
                    BatteryFlag: flags,
                    ..Default::default()
                },
                0,
            )
        };
        let desktop = decode_flags(1, 128);
        assert_eq!(desktop.source, PowerSource::Ac);
        assert!(!desktop.critical);
        assert_eq!(decode_flags(0, 0).source, PowerSource::Battery);
        assert!(decode_flags(0, 4 | 8).critical);
        assert!(decode_flags(0, 255).critical);
        assert_eq!(decode_flags(255, 0).source, PowerSource::Unknown);
    }

    pub(super) struct Request(OwnedHandle);

    impl Request {
        pub(super) fn new() -> Result<Self> {
            let mut reason: Vec<u16> = "Zed Personal is running a task\0".encode_utf16().collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: PWSTR(reason.as_mut_ptr()),
                },
            };
            let handle = unsafe { PowerCreateRequest(&context) }
                .context("Cannot create a Windows sleep request")?;
            // Take ownership before the fallible call so its error path also closes the handle.
            let owned = unsafe { OwnedHandle::from_raw_handle(handle.0) };
            unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) }
                .context("Cannot defer automatic system sleep")?;
            Ok(Self(owned))
        }
    }

    impl Drop for Request {
        fn drop(&mut self) {
            let handle = HANDLE(self.0.as_raw_handle());
            if let Err(error) = unsafe { PowerClearRequest(handle, PowerRequestSystemRequired) } {
                log::warn!("Failed to clear the Windows sleep request before closing it: {error}");
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionStatus {
    pub unlocked: bool,
    /// Revoke previous requests and sessions before using the current unlocked state.
    pub invalidated: bool,
    pub resumed: bool,
}

/// Recheck before binding and during service. A changed identity invalidates the old binding.
pub fn validate_private_ipv4(address: Ipv4Addr) -> Result<PrivateNetwork> {
    ensure!(address.is_private(), "Choose a private LAN IPv4 address");
    #[cfg(windows)]
    {
        network::validate(address)
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("Private network validation is only supported on Windows")
    }
}

#[cfg(not(windows))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrivateNetwork {
    _private: (),
}

#[cfg(not(windows))]
pub struct SessionMonitor {
    _private: (),
}

#[cfg(not(windows))]
impl SessionMonitor {
    pub fn new() -> Result<Self> {
        anyhow::bail!("Local session monitoring is only supported on Windows")
    }

    pub fn poll(&mut self) -> Result<SessionStatus> {
        anyhow::bail!("Local session monitoring is only supported on Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    const MAINS: Supply = Supply {
        source: PowerSource::Ac,
        critical: false,
        last_wake: 1,
    };

    #[test]
    fn only_active_work_on_an_allowed_supply_holds_a_request() -> Result<()> {
        let mut request = None;
        for (source, working, opt_in, critical, expected) in [
            (PowerSource::Ac, false, false, false, false),
            (PowerSource::Ac, true, false, false, true),
            (PowerSource::Battery, true, false, false, false),
            (PowerSource::Battery, true, true, false, true),
            (PowerSource::Battery, true, true, true, false),
            (PowerSource::Battery, false, true, false, false),
            (PowerSource::Unknown, true, true, false, false),
        ] {
            let supply = Supply {
                source,
                critical,
                ..MAINS
            };
            let status = update_request(&mut request, Ok(supply), working, opt_in, || Ok(()))?;
            assert_eq!(
                status,
                PowerStatus {
                    source,
                    keeping_awake: expected
                }
            );
            assert_eq!(request.is_some(), expected);
        }
        Ok(())
    }

    #[test]
    fn one_request_survives_overlapping_work_and_is_renewed_after_wake() -> Result<()> {
        let owner = Rc::new(());
        let acquired = Cell::new(0);
        let acquire = || {
            acquired.set(acquired.get() + 1);
            Ok(owner.clone())
        };
        let mut request = None;
        for active_count in [1, 2, 1] {
            update_request(&mut request, Ok(MAINS), active_count > 0, false, acquire)?;
        }
        assert_eq!(acquired.get(), 1);
        assert_eq!(Rc::strong_count(&owner), 2);
        let resumed = Supply {
            last_wake: 2,
            ..MAINS
        };
        update_request(&mut request, Ok(resumed), true, false, acquire)?;
        assert_eq!(acquired.get(), 2);
        assert_eq!(Rc::strong_count(&owner), 2);
        update_request(&mut request, Ok(resumed), false, false, acquire)?;
        assert_eq!(Rc::strong_count(&owner), 1);
        update_request(&mut request, Ok(resumed), true, false, acquire)?;
        drop(request);
        assert_eq!(Rc::strong_count(&owner), 1);
        Ok(())
    }

    #[test]
    fn failures_leave_no_request_and_allow_retry() -> Result<()> {
        let owner = Rc::new(());
        let mut request = Some((MAINS.last_wake, owner.clone()));
        let unavailable = Err(anyhow::anyhow!("supply unavailable"));
        assert!(
            update_request(&mut request, unavailable, true, true, || Ok(owner.clone())).is_err()
        );
        assert_eq!(Rc::strong_count(&owner), 1);
        assert!(
            update_request(&mut request, Ok(MAINS), true, false, || anyhow::bail!(
                "unavailable"
            ))
            .is_err()
        );
        assert!(request.is_none());
        let status = update_request(&mut request, Ok(MAINS), true, false, || Ok(owner.clone()))?;
        assert!(status.keeping_awake);
        Ok(())
    }

    #[test]
    fn rejects_non_lan_addresses_before_platform_checks() {
        for address in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::BROADCAST,
            Ipv4Addr::new(169, 254, 1, 1),
            Ipv4Addr::new(172, 32, 0, 1),
            Ipv4Addr::new(192, 0, 2, 1),
            Ipv4Addr::new(224, 0, 0, 1),
        ] {
            assert!(validate_private_ipv4(address).is_err());
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn unsupported_platforms_refuse_server_authorization() {
        assert!(SessionMonitor::new().is_err());
        assert!(validate_private_ipv4(Ipv4Addr::new(192, 168, 1, 1)).is_err());
        assert!(PowerManager::default().update(true, true).is_err());
    }
}
