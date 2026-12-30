//! Opens Zed when the user signs in to Windows, through the list that Windows
//! keeps for that. The user sees it there too, under "Startup apps".

use anyhow::Result;

#[cfg(windows)]
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub(crate) const IS_SUPPORTED: bool = cfg!(windows);

#[cfg(windows)]
pub(crate) fn is_on() -> bool {
    windows_registry::CURRENT_USER
        .open(RUN)
        .and_then(|key| key.get_string(release_channel::app_identifier()))
        .is_ok()
}

#[cfg(windows)]
pub(crate) fn set(is_on: bool) -> Result<()> {
    let key = windows_registry::CURRENT_USER.create(RUN)?;
    let name = release_channel::app_identifier();
    if is_on {
        let zed = std::env::current_exe()?;
        key.set_string(name, format!("\"{}\"", zed.display()))?;
    } else if self::is_on() {
        key.remove_value(name)?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn is_on() -> bool {
    false
}

#[cfg(not(windows))]
pub(crate) fn set(_: bool) -> Result<()> {
    Ok(())
}
