use crate::{SessionStatus, power};
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::Cell,
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            Power::{
                HPOWERNOTIFY, RegisterSuspendResumeNotification,
                UnregisterSuspendResumeNotification,
            },
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_UNLOCK, WTSActive,
                WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSINFOEX_LEVEL1_W, WTSINFOEXW,
                WTSQuerySessionInformationW, WTSRegisterSessionNotification, WTSSessionInfoEx,
                WTSUnRegisterSessionNotification,
            },
            Threading::GetCurrentThreadId,
        },
        UI::{
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::{
                CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DestroyWindow, DispatchMessageW,
                GetMessageW, HWND_MESSAGE, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
                PBT_APMSUSPEND, PostQuitMessage, PostThreadMessageW, WM_APP, WM_NCDESTROY,
                WM_POWERBROADCAST, WM_QUIT, WM_WTSSESSION_CHANGE,
            },
        },
    },
    core::{PWSTR, w},
};

#[derive(Clone, Copy, Default)]
struct Changes {
    invalidated: bool,
    resumed: bool,
}

impl Changes {
    fn status(self, unlocked: bool, previous_wake: u64, last_wake: u64) -> SessionStatus {
        let resumed = self.resumed || last_wake != previous_wake;
        SessionStatus {
            unlocked,
            invalidated: self.invalidated || resumed || !unlocked,
            resumed,
        }
    }
}

// One message loop per monitor keeps receiving notifications while GPUI is busy.
thread_local! {
    static PENDING: Cell<Changes> = Cell::default();
}

pub struct SessionMonitor {
    last_wake: u64,
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
    polls: Sender<Sender<Changes>>,
}

impl SessionMonitor {
    pub fn new() -> Result<Self> {
        let last_wake = power::last_wake()?;
        let (ready, startup) = mpsc::sync_channel(0);
        let (polls, requests) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("personal-session-monitor".into())
            .spawn(move || {
                let _window = match NotificationWindow::new() {
                    Ok(window) => window,
                    Err(error) => {
                        if ready.send(Err(error)).is_err() {
                            log::debug!("Windows session monitor startup was cancelled");
                        }
                        return;
                    }
                };
                if ready.send(Ok(unsafe { GetCurrentThreadId() })).is_err() {
                    return;
                }
                if let Err(error) = message_loop(requests) {
                    log::error!("Windows session monitoring failed: {error:#}");
                }
            })?;
        let thread_id = startup
            .recv_timeout(Duration::from_secs(5))
            .context("Windows session monitor did not start")??;
        Ok(Self {
            last_wake,
            thread_id,
            worker: Some(worker),
            polls,
        })
    }

    /// Poll immediately before granting access as well as periodically. Revoke on any error.
    pub fn poll(&mut self) -> Result<SessionStatus> {
        let unlocked = console_unlocked()?;
        let last_wake = power::last_wake()?;
        let status = self.changes()?.status(unlocked, self.last_wake, last_wake);
        self.last_wake = last_wake;
        Ok(status)
    }

    fn changes(&self) -> Result<Changes> {
        // Queue the poll after earlier notifications, including a complete lock/unlock cycle.
        let (reply, result) = mpsc::channel();
        self.polls
            .send(reply)
            .context("Windows session monitor stopped")?;
        self.post(WM_APP)?;
        result
            .recv_timeout(Duration::from_secs(2))
            .context("Windows session monitor did not respond")
    }

    fn post(&self, message: u32) -> Result<()> {
        unsafe { PostThreadMessageW(self.thread_id, message, WPARAM(0), LPARAM(0)) }
            .context("Cannot notify the Windows session monitor")
    }
}

impl Drop for SessionMonitor {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            if !worker.is_finished()
                && let Err(error) = self.post(WM_QUIT)
            {
                log::error!("Cannot stop the Windows session monitor: {error:#}");
                return;
            }
            if worker.join().is_err() {
                log::error!("Windows session monitor panicked");
            }
        }
    }
}

fn message_loop(requests: Receiver<Sender<Changes>>) -> Result<()> {
    let mut message = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            -1 => return Err(windows::core::Error::from_thread().into()),
            0 => return Ok(()),
            _ => {}
        }
        if message.hwnd.is_invalid() && message.message == WM_APP {
            while let Ok(reply) = requests.try_recv() {
                let changes = PENDING.take();
                if reply.send(changes).is_ok() {
                    break;
                }
                PENDING.set(changes);
            }
        } else {
            unsafe { DispatchMessageW(&message) };
        }
    }
}

unsafe extern "system" fn notification(
    window: HWND,
    message: u32,
    parameter: WPARAM,
    data: LPARAM,
    _subclass_id: usize,
    _reference: usize,
) -> LRESULT {
    let mut changes = PENDING.get();
    match (message, parameter.0 as u32) {
        (WM_WTSSESSION_CHANGE, _) | (WM_POWERBROADCAST, PBT_APMSUSPEND) => {
            changes.invalidated = true;
        }
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMECRITICAL) => {
            changes.invalidated = true;
            changes.resumed = true;
        }
        (WM_NCDESTROY, _) => unsafe { PostQuitMessage(0) },
        _ => {}
    }
    PENDING.set(changes);
    unsafe { DefSubclassProc(window, message, parameter, data) }
}

struct NotificationWindow {
    window: HWND,
    session_registered: bool,
    power: Option<HPOWERNOTIFY>,
}

impl NotificationWindow {
    fn create() -> Result<Self> {
        let window = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                None,
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .context("Cannot create the session notification window")?;
        let registration = Self {
            window,
            session_registered: false,
            power: None,
        };
        ensure!(
            unsafe { SetWindowSubclass(window, Some(notification), 1, 0) }.as_bool(),
            "Cannot receive Windows session notifications"
        );
        Ok(registration)
    }

    fn new() -> Result<Self> {
        let mut registration = Self::create()?;
        let window = registration.window;
        unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) }
            .context("Cannot monitor Windows session changes")?;
        registration.session_registered = true;
        registration.power = Some(
            unsafe {
                RegisterSuspendResumeNotification(HANDLE(window.0), DEVICE_NOTIFY_WINDOW_HANDLE)
            }
            .context("Cannot monitor system suspend and resume")?,
        );
        Ok(registration)
    }
}

impl Drop for NotificationWindow {
    fn drop(&mut self) {
        if let Some(handle) = self.power
            && let Err(error) = unsafe { UnregisterSuspendResumeNotification(handle) }
        {
            log::warn!("Failed to unregister power notifications: {error}");
        }
        if self.session_registered
            && let Err(error) = unsafe { WTSUnRegisterSessionNotification(self.window) }
        {
            log::warn!("Failed to unregister session notifications: {error}");
        }
        if let Err(error) = unsafe { DestroyWindow(self.window) } {
            log::warn!("Failed to destroy the session notification window: {error}");
        }
    }
}

fn console_unlocked() -> Result<bool> {
    let mut buffer = PWSTR::null();
    let mut length = 0;
    unsafe {
        WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut length,
        )
    }
    .context("Cannot read Windows session state")?;
    ensure!(!buffer.is_null(), "Missing Windows session state");
    let result = if (length as usize) < size_of::<WTSINFOEXW>() {
        Err(anyhow::anyhow!("Incomplete Windows session state"))
    } else {
        // WTSSessionInfoEx returns a WTSINFOEXW, despite the string pointer in the API.
        let info = unsafe { &*buffer.0.cast::<WTSINFOEXW>() };
        is_unlocked(info, unsafe { WTSGetActiveConsoleSessionId() })
    };
    unsafe { WTSFreeMemory(buffer.0.cast()) };
    result
}

fn is_unlocked(info: &WTSINFOEXW, console: u32) -> Result<bool> {
    if info.Level != 1 {
        bail!("Unsupported Windows session state format");
    }
    let session: &WTSINFOEX_LEVEL1_W = unsafe { &info.Data.WTSInfoExLevel1 };
    Ok(console != 0
        && console != u32::MAX
        && session.SessionId == console
        && session.SessionState == WTSActive
        && session.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        System::RemoteDesktop::{
            WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNKNOWN, WTSDisconnected, WTSINFOEX_LEVEL_W,
        },
        UI::WindowsAndMessaging::{SendMessageW, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK},
    };

    #[test]
    fn only_the_active_unlocked_local_console_can_grant_access() -> Result<()> {
        let mut session = WTSINFOEX_LEVEL1_W {
            SessionId: 7,
            SessionState: WTSActive,
            SessionFlags: WTS_SESSIONSTATE_UNLOCK as i32,
            ..Default::default()
        };
        let info = |session| WTSINFOEXW {
            Level: 1,
            Data: WTSINFOEX_LEVEL_W {
                WTSInfoExLevel1: session,
            },
        };
        assert!(is_unlocked(&info(session), 7)?);
        assert!(!is_unlocked(&info(session), 8)?);
        assert!(!is_unlocked(&info(session), u32::MAX)?);
        assert!(is_unlocked(&WTSINFOEXW::default(), 7).is_err());
        session.SessionState = WTSDisconnected;
        assert!(!is_unlocked(&info(session), 7)?);
        session.SessionState = WTSActive;
        for flags in [WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNKNOWN] {
            session.SessionFlags = flags as i32;
            assert!(!is_unlocked(&info(session), 7)?);
        }
        Ok(())
    }

    #[test]
    fn synthetic_lock_and_unlock_between_polls_remain_visible_once() -> Result<()> {
        let window = NotificationWindow::create()?;
        for event in [WTS_SESSION_LOCK, WTS_SESSION_UNLOCK] {
            unsafe {
                SendMessageW(
                    window.window,
                    WM_WTSSESSION_CHANGE,
                    Some(WPARAM(event as usize)),
                    None,
                )
            };
        }
        let status = PENDING.take().status(true, 1, 1);
        assert!(status.unlocked && status.invalidated && !status.resumed);
        assert!(!PENDING.take().status(true, 1, 1).invalidated);
        assert!(PENDING.take().status(false, 1, 1).invalidated);
        Ok(())
    }

    #[test]
    fn resume_by_message_or_wake_timestamp_revokes_previous_access() -> Result<()> {
        let window = NotificationWindow::create()?;
        let notify = |event: u32| unsafe {
            SendMessageW(
                window.window,
                WM_POWERBROADCAST,
                Some(WPARAM(event as usize)),
                None,
            )
        };
        notify(PBT_APMSUSPEND);
        let suspended = PENDING.take().status(true, 1, 1);
        assert!(suspended.invalidated && !suspended.resumed);
        notify(PBT_APMRESUMEAUTOMATIC);
        let resumed = PENDING.take().status(true, 1, 1);
        assert!(resumed.invalidated && resumed.resumed);
        assert_eq!(PENDING.take().status(true, 1, 2), resumed);
        Ok(())
    }

    #[test]
    #[ignore = "Requires a Windows desktop with session notification services available"]
    fn notification_worker_starts_polls_and_stops() -> Result<()> {
        let monitor = SessionMonitor::new()?;
        monitor.changes()?;
        monitor.changes()?;
        drop(monitor);
        Ok(())
    }
}
