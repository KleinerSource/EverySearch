//! Global hotkeys (`RegisterHotKey` on a dedicated `GetMessageW` thread, zero CPU when idle).

use std::thread::JoinHandle;

use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
};

use crate::hotkey::{Chord, HotkeyError, HotkeyTarget, virtual_key};

const ID_MAIN: i32 = 1;
const ID_LAUNCHER: i32 = 2;

/// Active global hotkey registrations. Dropping unregisters all keys and stops the thread.
pub struct Registration {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

/// Pair of optional chords to register (`main_window`, `quick_launcher`).
pub struct HotkeyConfig<'a> {
    /// Chord to toggle the Classic Main Window.
    pub main_window: Option<&'a Chord>,
    /// Chord to toggle the Quick Launcher floating window.
    pub quick_launcher: Option<&'a Chord>,
}

/// Registers configured global hotkeys; sends [`HotkeyTarget`] events onto `tx`.
pub fn register(
    config: HotkeyConfig<'_>,
    tx: flume::Sender<HotkeyTarget>,
) -> Result<Registration, HotkeyError> {
    let main_spec = config.main_window.map(to_win32).transpose()?;
    let launcher_spec = config.quick_launcher.map(to_win32).transpose()?;

    let (ready_tx, ready_rx) = flume::bounded::<Result<u32, HotkeyError>>(1);
    let thread = std::thread::Builder::new()
        .name("everysearch-hotkeys".into())
        .spawn(move || run(main_spec, launcher_spec, &tx, &ready_tx))
        .map_err(|err| HotkeyError::Failed(err.to_string()))?;

    match ready_rx.recv() {
        Ok(Ok(thread_id)) => Ok(Registration {
            thread_id,
            thread: Some(thread),
        }),
        Ok(Err(err)) => {
            let _ = thread.join();
            Err(err)
        }
        Err(_) => Err(HotkeyError::Failed("hotkey thread ended unexpectedly".into())),
    }
}

fn to_win32(chord: &Chord) -> Result<(HOT_KEY_MODIFIERS, u32), HotkeyError> {
    let vk = virtual_key(&chord.key).ok_or(HotkeyError::Unsupported)?;
    let mut modifiers = MOD_NOREPEAT;
    for (on, flag) in [
        (chord.ctrl, MOD_CONTROL),
        (chord.alt, MOD_ALT),
        (chord.shift, MOD_SHIFT),
        (chord.win, MOD_WIN),
    ] {
        if on {
            modifiers = HOT_KEY_MODIFIERS(modifiers.0 | flag.0);
        }
    }
    Ok((modifiers, vk))
}

fn register_one(id: i32, mods: HOT_KEY_MODIFIERS, vk: u32) -> Result<(), HotkeyError> {
    // SAFETY: NULL hwnd posts WM_HOTKEY directly to this thread's message queue.
    if let Err(err) = unsafe { RegisterHotKey(None, id, mods, vk) } {
        let taken = err.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult();
        return Err(if taken {
            HotkeyError::Taken
        } else {
            HotkeyError::Failed(err.to_string())
        });
    }
    Ok(())
}

fn run(
    main_spec: Option<(HOT_KEY_MODIFIERS, u32)>,
    launcher_spec: Option<(HOT_KEY_MODIFIERS, u32)>,
    tx: &flume::Sender<HotkeyTarget>,
    ready: &flume::Sender<Result<u32, HotkeyError>>,
) {
    let mut msg = MSG::default();
    // SAFETY: ensures this thread has a message queue before posting WM_QUIT.
    let _ = unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE) };

    let mut reg_main = false;
    let mut reg_launcher = false;

    if let Some((m, vk)) = main_spec {
        if let Err(err) = register_one(ID_MAIN, m, vk) {
            let _ = ready.send(Err(err));
            return;
        }
        reg_main = true;
    }
    if let Some((m, vk)) = launcher_spec {
        if let Err(err) = register_one(ID_LAUNCHER, m, vk) {
            if reg_main {
                // SAFETY: ID_MAIN was registered on this thread above.
                let _ = unsafe { UnregisterHotKey(None, ID_MAIN) };
            }
            let _ = ready.send(Err(err));
            return;
        }
        reg_launcher = true;
    }

    // SAFETY: pure thread-id query.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = ready.send(Ok(tid));

    loop {
        // SAFETY: msg is valid; blocks cleanly until WM_HOTKEY or WM_QUIT arrives.
        let r = unsafe { GetMessageW(&raw mut msg, None, 0, 0) };
        if r.0 <= 0 {
            break;
        }
        if msg.message == WM_HOTKEY {
            let target = match i32::try_from(msg.wParam.0) {
                Ok(ID_MAIN) => Some(HotkeyTarget::MainWindow),
                Ok(ID_LAUNCHER) => Some(HotkeyTarget::QuickLauncher),
                _ => None,
            };
            if let Some(t) = target {
                let _ = tx.try_send(t);
            }
        }
    }

    if reg_main {
        // SAFETY: registered on this thread.
        let _ = unsafe { UnregisterHotKey(None, ID_MAIN) };
    }
    if reg_launcher {
        // SAFETY: registered on this thread.
        let _ = unsafe { UnregisterHotKey(None, ID_LAUNCHER) };
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: posts WM_QUIT to the hotkey thread's message queue so GetMessageW exits.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
