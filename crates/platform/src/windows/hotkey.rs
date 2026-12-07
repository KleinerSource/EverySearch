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

use crate::hotkey::{Chord, HotkeyError, HotkeyStatus, HotkeyTarget, virtual_key};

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

/// Result of registering both global hotkey slots independently.
pub struct RegistrationOutcome {
    /// Live hotkey thread handle when at least one slot registered successfully.
    pub registration: Option<Registration>,
    /// Registration status for the Classic Main Window slot.
    pub main: HotkeyStatus,
    /// Registration status for the Quick Launcher slot.
    pub quick_launcher: HotkeyStatus,
}

type Win32Spec = (HOT_KEY_MODIFIERS, u32, String);
type ReadyTuple = (Option<u32>, HotkeyStatus, HotkeyStatus);

/// Registers configured global hotkeys independently; sends [`HotkeyTarget`] events onto `tx`.
#[must_use]
pub fn register(config: HotkeyConfig<'_>, tx: flume::Sender<HotkeyTarget>) -> RegistrationOutcome {
    let main_prep = prep_slot(config.main_window);
    let launcher_prep = prep_slot(config.quick_launcher);

    let (main_spec, main_pre_err) = match main_prep {
        Ok(spec) => (spec, None),
        Err(st) => (None, Some(st)),
    };
    let (launcher_spec, launcher_pre_err) = match launcher_prep {
        Ok(spec) => (spec, None),
        Err(st) => (None, Some(st)),
    };

    if main_spec.is_none() && launcher_spec.is_none() {
        return RegistrationOutcome {
            registration: None,
            main: main_pre_err.unwrap_or(HotkeyStatus::Disabled),
            quick_launcher: launcher_pre_err.unwrap_or(HotkeyStatus::Disabled),
        };
    }

    let (ready_tx, ready_rx) = flume::bounded::<ReadyTuple>(1);
    let Ok(thread) = std::thread::Builder::new()
        .name("everysearch-hotkeys".into())
        .spawn(move || run(main_spec, launcher_spec, &tx, &ready_tx))
    else {
        return RegistrationOutcome {
            registration: None,
            main: main_pre_err.unwrap_or_else(|| HotkeyStatus::Failed("spawn failed".into())),
            quick_launcher: launcher_pre_err
                .unwrap_or_else(|| HotkeyStatus::Failed("spawn failed".into())),
        };
    };

    if let Ok((maybe_tid, main_st, launcher_st)) = ready_rx.recv() {
        let final_main = main_pre_err.unwrap_or(main_st);
        let final_launcher = launcher_pre_err.unwrap_or(launcher_st);
        if let Some(thread_id) = maybe_tid {
            RegistrationOutcome {
                registration: Some(Registration {
                    thread_id,
                    thread: Some(thread),
                }),
                main: final_main,
                quick_launcher: final_launcher,
            }
        } else {
            let _ = thread.join();
            RegistrationOutcome {
                registration: None,
                main: final_main,
                quick_launcher: final_launcher,
            }
        }
    } else {
        let _ = thread.join();
        RegistrationOutcome {
            registration: None,
            main: main_pre_err.unwrap_or_else(|| HotkeyStatus::Failed("hotkey thread closed".into())),
            quick_launcher: launcher_pre_err
                .unwrap_or_else(|| HotkeyStatus::Failed("hotkey thread closed".into())),
        }
    }
}

fn prep_slot(chord: Option<&Chord>) -> Result<Option<Win32Spec>, HotkeyStatus> {
    let Some(chord) = chord else {
        return Ok(None);
    };
    let (mods, vk) = to_win32(chord).map_err(err_to_status)?;
    Ok(Some((mods, vk, chord.display_label())))
}

fn err_to_status(err: HotkeyError) -> HotkeyStatus {
    match err {
        HotkeyError::Taken => HotkeyStatus::Conflict,
        HotkeyError::Unsupported => HotkeyStatus::Invalid,
        HotkeyError::Failed(msg) => HotkeyStatus::Failed(msg),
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

fn try_register_slot(id: i32, spec: Option<Win32Spec>) -> (bool, HotkeyStatus) {
    let Some((mods, vk, label)) = spec else {
        return (false, HotkeyStatus::Disabled);
    };
    match register_one(id, mods, vk) {
        Ok(()) => (true, HotkeyStatus::Registered(label)),
        Err(err) => (false, err_to_status(err)),
    }
}

fn run(
    main_spec: Option<Win32Spec>,
    launcher_spec: Option<Win32Spec>,
    tx: &flume::Sender<HotkeyTarget>,
    ready: &flume::Sender<ReadyTuple>,
) {
    let mut msg = MSG::default();
    // SAFETY: ensures this thread has a message queue before posting WM_QUIT.
    let _ = unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE) };

    let (reg_main, main_st) = try_register_slot(ID_MAIN, main_spec);
    let (reg_launcher, launcher_st) = try_register_slot(ID_LAUNCHER, launcher_spec);

    if !reg_main && !reg_launcher {
        let _ = ready.send((None, main_st, launcher_st));
        return;
    }

    // SAFETY: pure thread-id query.
    let tid = unsafe { GetCurrentThreadId() };
    let _ = ready.send((Some(tid), main_st, launcher_st));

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
