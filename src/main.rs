//! mousebatt — tray battery monitor for Pulsar / VAXEE wireless mice.
//! Zero-CPU design: blocked in GetMessage, woken by a coarse poll timer,
//! device-change broadcasts, resume-from-sleep, and — only when
//! `mousebatt.ini` asks for them — focus-change events and hotkeys.
#![windows_subsystem = "windows"]
// False positive in clippy 1.98: the thread_local! initializers below are already `const`.
#![allow(clippy::missing_const_for_thread_local)]
#![warn(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

mod config;
mod flyout;
mod hid;
mod i18n;
mod icon;
mod protocol;
mod sound;
mod theme;
mod ui;
mod watch;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use config::{Action, Config, Fallback, SoundMode};
use i18n::Lang;
use icon::{BatteryGlyph, Hicon};
use protocol::{
    read_battery, set_polling, BatteryStatus, PollingInfo, ReadResult, PULSAR_RATES,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegQueryValueExW, RegSetKeyValueW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_SZ,
    RRF_RT_REG_DWORD,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetMessageW,
    KillTimer, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SetTimer, TranslateMessage, CW_USEDEFAULT, MSG, WM_APP, WM_CREATE, WM_DESTROY, WM_LBUTTONUP,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};

const POLL_INTERVAL_MS: u32 = 4 * 60 * 1000; // user preference: every 3-5 minutes
const DEBOUNCE_MS: u32 = 2500; // one replug fires many WM_DEVICECHANGE broadcasts

const WMAPP_TRAY: u32 = WM_APP + 1;
const WMAPP_POLLDONE: u32 = WM_APP + 2;
const WMAPP_REDRAW: u32 = WM_APP + 3;
const WMAPP_WARN: u32 = WM_APP + 4;
/// Posted by Windows (through `watch`) when a tracked program exits.
const WMAPP_PROCESS_EXIT: u32 = WM_APP + 8;
const TIMER_POLL: usize = 1;
const TIMER_DEBOUNCE: usize = 2;
const TIMER_THEME: usize = 3;
/// One-shot: fires `delay_ms` after the focus settled on a program whose rule
/// differs from the rate currently wanted.
const TIMER_AUTO: usize = 4;
/// One-shot: another try at a rate the mouse didn't confirm (asleep, lost write).
const TIMER_RETRY: usize = 5;
/// One-shot, only for a tracked program Windows would not let us watch: look
/// again whether it has exited (a few times, a few seconds apart).
const TIMER_RECHECK: usize = 6;

// Not re-exported cleanly by windows-sys; values are stable Win32 ABI.
const WM_DEVICECHANGE: u32 = 0x0219;
const DBT_DEVNODES_CHANGED: usize = 0x0007;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const WM_SETTINGCHANGE: u32 = 0x001A;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_HOTKEY: u32 = 0x0312;
const MOD_NOREPEAT: u32 = 0x4000;
const MB_OK: u32 = 0x0;
const MB_ICONWARNING: u32 = 0x30;
const SW_SHOWNORMAL: i32 = 1;

/// Flags the poll worker sends along with its result (`WPARAM`).
/// A rate was written (or found already in place) and read back.
const POLL_TRIED: usize = 1;
/// ... and the mouse really reports the wanted rate.
const POLL_VERIFIED: usize = 2;
/// ... and the user asked for a sound once it is confirmed.
const POLL_ANNOUNCE: usize = 4;
/// Waits before the successive retries of an unconfirmed rate.
const RETRY_DELAYS_MS: [u32; 3] = [3_000, 10_000, 30_000];

static POLLING: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
/// Polling rate the user picked from the menu, applied by the next poll
/// thread before it reads the battery (0 = nothing pending).
static REQUESTED_HZ: AtomicU16 = AtomicU16::new(0);
/// Play a sound when the pending `REQUESTED_HZ` is confirmed.
static ANNOUNCE: AtomicBool = AtomicBool::new(false);
/// The main window, for timers set from the focus callback.
static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);

// Main-thread UI state.
thread_local! {
    static LAST_GOOD: RefCell<Option<BatteryStatus>> = const { RefCell::new(None) };
    static LAST_STALE: Cell<bool> = const { Cell::new(false) };
    static LAST_NO_DEVICE: Cell<bool> = const { Cell::new(true) };
    static LAST_ASLEEP_NAME: RefCell<Option<String>> = const { RefCell::new(None) };
    static CUR_ICON: RefCell<Option<Hicon>> = const { RefCell::new(None) };
    /// What the icon last showed, to redraw it when a display setting changes.
    static LAST_VIEW: RefCell<Option<TrayView>> = const { RefCell::new(None) };
    /// The user's battery-icon choice; loaded from the registry in `main`.
    static GLYPH: Cell<BatteryGlyph> = const { Cell::new(DEFAULT_GLYPH) };
    static LANG: Cell<Lang> = const { Cell::new(Lang::En) };
}

// Rules, hotkeys and what we last asked of the mouse. Main thread only.
thread_local! {
    static CFG: RefCell<Config> = RefCell::new(Config::default());
    /// true = the per-program rules drive the rate; false = a hotkey or menu
    /// pick took manual control.
    static AUTO: Cell<bool> = const { Cell::new(true) };
    /// The rate we want the mouse to have (0 = nothing asked yet). Re-applied
    /// by the periodic check when `enforce` is on.
    static WANTED: Cell<u16> = const { Cell::new(0) };
    /// Rate of the rule that is waiting for `TIMER_AUTO`.
    static PENDING_AUTO: Cell<u16> = const { Cell::new(0) };
    /// Listed programs seen running (file name, process id), the one that had
    /// the focus most recently last.
    static ACTIVE: RefCell<Vec<(String, u32)>> = const { RefCell::new(Vec::new()) };
    /// The rate the rules asked for the last time they changed their mind
    /// (0 = none). A manual pick doesn't touch it, so the rules only act again
    /// when a listed program starts or stops.
    static RULE_RATE: Cell<u16> = const { Cell::new(0) };
    /// Exit watches on the programs in `ACTIVE`: process id -> (process handle,
    /// wait handle).
    static WATCHES: RefCell<HashMap<u32, (usize, usize)>> = RefCell::new(HashMap::new());
    static RECHECK_LEFT: Cell<u8> = const { Cell::new(0) };
    /// Programs already checked for "started by a game launcher": process id
    /// -> answer. Keeps the process snapshot to once per program.
    static LAUNCH_CACHE: RefCell<HashMap<u32, bool>> = RefCell::new(HashMap::new());
    /// What the tray icon shows: 0 = battery %, 1 = polling rate, 2 = both
    /// (battery over rate, smaller).
    static ICON_SHOWS: Cell<u8> = const { Cell::new(0) };
    static RETRY_STEP: Cell<u8> = const { Cell::new(0) };
    /// Focus-hook handle (0 = not installed).
    static HOOK: Cell<usize> = const { Cell::new(0) };
    static HOTKEY_COUNT: Cell<usize> = const { Cell::new(0) };
    static WARNINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() {
    // DPI aware, so the icon is drawn at the tray's real pixel size rather than
    // at 96 DPI and blurred by Windows' upscaling on scaled displays.
    // SAFETY: no preconditions; called before any window exists.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    GLYPH.with(|g| g.set(load_glyph()));
    let class_name = wide("mousebatt_tray_wnd");
    // SAFETY: WNDCLASSW is plain data for which all-zero is valid; `class_name`
    // outlives the window (it lives until `main` returns), and the other
    // string temporaries live for the full statement that uses them.
    let hwnd = unsafe {
        let hinstance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hinstance;
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc);

        TASKBAR_CREATED_MSG.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );

        // Hidden top-level window (message-only windows miss WM_DEVICECHANGE).
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("mousebatt").as_ptr(),
            WS_OVERLAPPED,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        return;
    }

    // SAFETY: MSG is plain data for which all-zero is valid and `msg` outlives
    // every call that borrows it.
    unsafe {
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            // Tab / Enter / Esc inside the settings window, when it is open.
            if !ui::dialog_message(&msg) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// Window procedure. Runs only on the main thread, invoked by DispatchMessageW.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            MAIN_HWND.store(hwnd as usize, Ordering::Relaxed);
            watch::set_exit_notification(hwnd as usize, WMAPP_PROCESS_EXIT);
            ICON_SHOWS.with(|c| c.set(load_dword(ICON_VALUE).map_or(0, |v| v.min(2) as u8)));
            LANG.with(|l| l.set(load_dword(LANG_VALUE).map_or(Lang::En, Lang::from_setting)));
            update_tray(hwnd, &TrayView::placeholder(LANG.with(Cell::get)), true);
            // SAFETY: plain handle + id arguments; no callback pointer.
            unsafe { SetTimer(hwnd, TIMER_POLL, POLL_INTERVAL_MS, None) };
            reload_config(hwnd);
            start_poll(hwnd);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_POLL {
                // Periodic heartbeat. This is what re-discovers a mouse that
                // slept (and woke) while the system stayed up: no
                // WM_DEVICECHANGE or power broadcast is sent for that, so
                // without this the tray would sit stale until a manual
                // refresh. (Skipped while a game runs if `pause_in_game` is on.)
                if !paused_for_game() {
                    start_poll(hwnd);
                }
            } else if wparam == TIMER_DEBOUNCE {
                // SAFETY: plain handle + id arguments.
                unsafe { KillTimer(hwnd, TIMER_DEBOUNCE) };
                if !paused_for_game() {
                    start_poll(hwnd);
                }
            } else if wparam == TIMER_THEME {
                // SAFETY: plain handle + id arguments.
                unsafe { KillTimer(hwnd, TIMER_THEME) };
                redraw_worker(hwnd);
            } else if wparam == TIMER_AUTO {
                // SAFETY: plain handle + id arguments.
                unsafe { KillTimer(hwnd, TIMER_AUTO) };
                let hz = PENDING_AUTO.with(Cell::get);
                if AUTO.with(Cell::get) && hz != 0 {
                    let announce = CFG.with(|c| c.borrow().sound_auto);
                    request_rate(hwnd, hz, announce);
                }
            } else if wparam == TIMER_RECHECK {
                // SAFETY: plain handle + id arguments.
                unsafe { KillTimer(hwnd, TIMER_RECHECK) };
                recheck(hwnd);
            } else if wparam == TIMER_RETRY {
                // SAFETY: plain handle + id arguments.
                unsafe { KillTimer(hwnd, TIMER_RETRY) };
                queue_apply(hwnd);
            }
            0
        }
        WM_HOTKEY => {
            on_hotkey(hwnd, wparam);
            0
        }
        WMAPP_PROCESS_EXIT => {
            on_process_exit(hwnd, wparam as u32);
            0
        }
        WMAPP_WARN => {
            show_warnings();
            0
        }
        // The settings window suspends the hotkeys while it is open (so that
        // pressing one inside its boxes doesn't trigger it), then hands them
        // back, or asks for a full reload after saving.
        ui::MSG_SUSPEND_HOTKEYS => {
            unregister_hotkeys(hwnd);
            0
        }
        ui::MSG_RESUME_HOTKEYS => {
            sync_hotkeys(hwnd);
            0
        }
        ui::MSG_RELOAD_CONFIG => {
            reload_config(hwnd);
            refresh_flyout();
            0
        }
        ui::MSG_UI_SET_LANG => {
            let lang = Lang::from_setting(wparam as u32);
            LANG.with(|l| l.set(lang));
            save_dword(LANG_VALUE, lang.to_setting());
            redraw_tray_for_lang(hwnd);
            refresh_flyout();
            0
        }
        ui::MSG_UI_OPEN_INI | flyout::MSG_FLYOUT_EDIT_INI => {
            open_config();
            0
        }
        flyout::MSG_FLYOUT_REFRESH => {
            start_poll(hwnd);
            0
        }
        flyout::MSG_FLYOUT_SET_RATE => {
            request_manual(hwnd, wparam as u16, false);
            refresh_flyout();
            0
        }
        flyout::MSG_FLYOUT_TOGGLE_AUTO => {
            let cur = AUTO.with(Cell::get);
            AUTO.with(|a| a.set(!cur));
            if !cur {
                apply_rules_now(hwnd, false);
            }
            refresh_flyout();
            0
        }
        flyout::MSG_FLYOUT_ICON_SHOWS => {
            if wparam < 3 {
                ICON_SHOWS.with(|c| c.set(wparam as u8));
                save_dword(ICON_VALUE, wparam as u32);
                redraw_tray(hwnd);
                refresh_flyout();
            }
            0
        }
        flyout::MSG_FLYOUT_GLYPH => {
            if let Some(&g) = BatteryGlyph::ALL.get(wparam) {
                GLYPH.with(|c| c.set(g));
                save_glyph(g);
                redraw_tray(hwnd);
                refresh_flyout();
            }
            0
        }
        flyout::MSG_FLYOUT_AUTOSTART => {
            set_autostart(!autostart_enabled());
            refresh_flyout();
            0
        }
        flyout::MSG_FLYOUT_LANG => {
            let next = LANG.with(Cell::get).toggle();
            LANG.with(|l| l.set(next));
            save_dword(LANG_VALUE, next.to_setting());
            redraw_tray_for_lang(hwnd);
            ui::set_lang(next);
            refresh_flyout();
            0
        }
        flyout::MSG_FLYOUT_SETTINGS => {
            let lang = LANG.with(Cell::get);
            let has_rules = CFG.with(|c| c.borrow().has_rules());
            if !has_rules {
                ui::open_apps(hwnd, lang);
            } else {
                ui::open(hwnd, lang);
            }
            0
        }
        flyout::MSG_FLYOUT_RELOAD_INI => {
            reload_config(hwnd);
            refresh_flyout();
            0
        }
        flyout::MSG_FLYOUT_EXIT => {
            remove_tray(hwnd);
            // SAFETY: no preconditions.
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_DEVICECHANGE => {
            if wparam == DBT_DEVNODES_CHANGED {
                // SAFETY: plain handle + id arguments; no callback pointer.
                unsafe { SetTimer(hwnd, TIMER_DEBOUNCE, DEBOUNCE_MS, None) };
            }
            0
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMRESUMEAUTOMATIC {
                // SAFETY: plain handle + id arguments; no callback pointer.
                unsafe { SetTimer(hwnd, TIMER_DEBOUNCE, 5000, None) };
            }
            0
        }
        WM_SETTINGCHANGE => {
            // Light/dark switch: re-read so the icon is redrawn in the matching palette.
            if lparam != 0 {
                let p = lparam as *const u16;
                // SAFETY: a non-null lparam of WM_SETTINGCHANGE is a
                // null-terminated wide string; `all` stops at the first
                // mismatch, so it never reads past the terminator.
                let theme = wide("ImmersiveColorSet")
                    .iter()
                    .enumerate()
                    .all(|(i, &c)| unsafe { *p.add(i) } == c);
                if theme {
                    // A fresh taskbar colour and a redraw of the last view are
                    // all a theme switch needs, so it gets its own path instead
                    // of a mouse poll (which would be dropped while one is in
                    // flight). This also stops every accent-colour broadcast
                    // from HID-polling the mouse.
                    // SAFETY: plain handle + id arguments; no callback pointer.
                    unsafe { SetTimer(hwnd, TIMER_THEME, 300, None) };
                    flyout::on_theme_change();
                    ui::on_theme_change();
                }
            }
            0
        }
        WM_DPICHANGED => {
            // The tray's scale changed (a monitor's was, or the taskbar moved
            // to one with a different scale); render at the new size.
            redraw_worker(hwnd);
            0
        }
        WMAPP_POLLDONE => {
            // SAFETY: WMAPP_POLLDONE is only ever posted by `start_poll` with
            // `lparam` = a `Box<ReadResult>` leaked via `Box::into_raw`; this is
            // the single place that reclaims it, so it is freed exactly once.
            let result = unsafe { *Box::from_raw(lparam as *mut ReadResult) };
            on_poll_done(hwnd, result, wparam);
            0
        }
        WMAPP_REDRAW => {
            // Redrawn with the last reading, in the palette the worker just
            // read off the taskbar.
            redraw_tray(hwnd);
            0
        }
        WMAPP_TRAY => match (lparam & 0xffff) as u32 {
            WM_LBUTTONUP => {
                start_poll(hwnd);
                0
            }
            WM_RBUTTONUP => {
                flyout::toggle(hwnd, flyout_state());
                0
            }
            _ => 0,
        },
        WM_DESTROY => {
            flyout::close();
            remove_tray(hwnd);
            // SAFETY: no preconditions.
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => {
            if msg != 0 && msg == TASKBAR_CREATED_MSG.load(Ordering::Relaxed) {
                // Explorer restarted; re-add our icon.
                update_tray(hwnd, &TrayView::placeholder(LANG.with(Cell::get)), true);
                start_poll(hwnd);
                return 0;
            }
            // SAFETY: forwarding the exact arguments we were called with.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn start_poll(hwnd: HWND) {
    if POLLING.swap(true, Ordering::SeqCst) {
        return; // a poll is already in flight
    }
    let hwnd_addr = hwnd as usize;
    std::thread::spawn(move || {
        let hz = REQUESTED_HZ.swap(0, Ordering::SeqCst);
        let announce = hz != 0 && ANNOUNCE.swap(false, Ordering::SeqCst);
        // A requested rate is written, then read back from the mouse; the
        // outcome travels to the UI thread as flags next to the reading.
        let (read, flags) = if hz != 0 {
            let (read, verified) = apply_rate(hz);
            let flags = POLL_TRIED
                | if verified { POLL_VERIFIED } else { 0 }
                | if announce { POLL_ANNOUNCE } else { 0 };
            (read, flags)
        } else {
            (read_battery(), 0)
        };
        let result = Box::into_raw(Box::new(read));
        // Cleared *before* posting: the handler may start the next poll right
        // away (a rate requested meanwhile) and must not find the flag set.
        POLLING.store(false, Ordering::SeqCst);
        // SAFETY: on success, ownership of `result` passes to the message queue
        // and `wndproc` reclaims it. PostMessageW only reads its arguments.
        let posted = unsafe {
            PostMessageW(
                hwnd_addr as HWND,
                WMAPP_POLLDONE,
                flags,
                result as LPARAM,
            )
        };
        if posted == 0 {
            // SAFETY: the post failed (window gone), so nobody else has seen
            // the pointer; reclaiming it here frees it exactly once.
            drop(unsafe { Box::from_raw(result) });
        }
        // The taskbar colour is refreshed only after the result is posted: a
        // screen read can stall (fullscreen transitions, the lock screen) and
        // must never gate the battery read, and a failed read can cost the
        // colour but not the poll. The icon just posted was drawn with the
        // previous colour, so redraw it if the colour moved.
        if icon::refresh_taskbar_color() {
            // SAFETY: WMAPP_REDRAW carries no payload and `wndproc` ignores
            // both parameters.
            unsafe { PostMessageW(hwnd_addr as HWND, WMAPP_REDRAW, 0, 0) };
        }
    });
}

/// Does the reading show the mouse at `hz`?
fn reports(read: &ReadResult, hz: u16) -> bool {
    matches!(read, ReadResult::Ok(s) if s.polling.is_some_and(|p| p.hz == hz))
}

/// Put the mouse at `hz` and *prove* it: read the rate back after each write
/// and write again (up to three times) until the mouse reports it. A rate the
/// mouse already has is not written again. Returns the last reading and
/// whether it shows `hz`.
fn apply_rate(hz: u16) -> (ReadResult, bool) {
    let mut last = read_battery();
    for _ in 0..3 {
        if reports(&last, hz) {
            return (last, true);
        }
        let stop = match &last {
            // Asleep or unplugged: a write would only time out; the retry
            // timer comes back later.
            ReadResult::NoResponse(_) | ReadResult::NoDevice => true,
            // The current link can't do this rate: nothing to retry.
            ReadResult::Ok(s) => s.polling.is_some_and(|p| hz > p.max_hz),
        };
        if stop {
            return (last, false);
        }
        set_polling(hz);
        std::thread::sleep(Duration::from_millis(300));
        last = read_battery();
    }
    let verified = reports(&last, hz);
    (last, verified)
}

/// Re-read the taskbar colour off-screen and redraw what the icon last
/// showed. `refresh_taskbar_color` goes through the screen DC, so it runs on
/// a worker, and the redraw is posted back to the UI thread.
fn redraw_worker(hwnd: HWND) {
    let hwnd_addr = hwnd as usize;
    std::thread::spawn(move || {
        icon::refresh_taskbar_color();
        // SAFETY: WMAPP_REDRAW carries no payload and `wndproc` ignores both
        // parameters.
        unsafe { PostMessageW(hwnd_addr as HWND, WMAPP_REDRAW, 0, 0) };
    });
}

fn on_poll_done(hwnd: HWND, result: ReadResult, flags: usize) {
    let last_pct = LAST_GOOD.with(|g| g.borrow().as_ref().map(|s| s.percent));
    let lang = LANG.with(Cell::get);
    let mut view = tray_view_lang(&result, last_pct, lang);
    if view.rate_text.is_none() && matches!(result, ReadResult::NoResponse(_)) {
        // Asleep: keep showing the last rate we knew, like the stale %.
        view.rate_text = LAST_GOOD.with(|g| {
            g.borrow()
                .as_ref()
                .and_then(|s| s.polling)
                .map(|p| rate_label(p.hz))
        });
    }
    update_tray(hwnd, &view, false);
    let polling = match &result {
        ReadResult::Ok(s) => s.polling,
        _ => None,
    };
    match result {
        ReadResult::Ok(s) => {
            LAST_STALE.with(|c| c.set(false));
            LAST_NO_DEVICE.with(|c| c.set(false));
            LAST_ASLEEP_NAME.with(|n| *n.borrow_mut() = None);
            LAST_GOOD.with(|g| *g.borrow_mut() = Some(s));
        }
        // Forget the last reading so a different mouse plugged in later
        // can't be shown with this one's percentage.
        ReadResult::NoDevice => {
            LAST_STALE.with(|c| c.set(false));
            LAST_NO_DEVICE.with(|c| c.set(true));
            LAST_ASLEEP_NAME.with(|n| *n.borrow_mut() = None);
            LAST_GOOD.with(|g| *g.borrow_mut() = None);
        }
        ReadResult::NoResponse(product) => {
            LAST_STALE.with(|c| c.set(true));
            LAST_NO_DEVICE.with(|c| c.set(false));
            LAST_ASLEEP_NAME.with(|n| *n.borrow_mut() = Some(product));
        }
    }
    refresh_flyout();
    if flags & POLL_TRIED != 0 {
        if flags & POLL_VERIFIED != 0 {
            RETRY_STEP.with(|r| r.set(0));
            if flags & POLL_ANNOUNCE != 0 {
                // The rate the mouse reported back, not the one we asked for.
                if let Some(p) = polling {
                    sound::confirm(sound_mode(), p.hz);
                }
            }
        } else {
            schedule_retry(hwnd, flags & POLL_ANNOUNCE != 0);
        }
    } else {
        reconcile(hwnd, polling);
    }
    // A rate picked while this poll was in flight is still waiting.
    if REQUESTED_HZ.load(Ordering::SeqCst) != 0 {
        start_poll(hwnd);
    }
}

// ---------------------------------------------------------------------------
// Rates asked for by rules, hotkeys and the menu. Everything below runs on the
// main thread, and only in reaction to an event (focus change, hotkey, timer
// armed by one of those, poll result): there is no scanning loop.

fn sound_mode() -> SoundMode {
    CFG.with(|c| c.borrow().sound)
}

fn warn_user(msg: String) {
    WARNINGS.with(|w| w.borrow_mut().push(msg));
}

/// Highest rate the current link supports, if a reading has told us.
fn clamp_to_link(hz: u16) -> u16 {
    LAST_GOOD.with(|g| {
        g.borrow()
            .as_ref()
            .and_then(|s| s.polling)
            .map_or(hz, |p| hz.min(p.max_hz))
    })
}

/// The rate the mouse should have right now, as far as we know (0 = unknown).
fn current_rate() -> u16 {
    let wanted = WANTED.with(Cell::get);
    if wanted != 0 {
        return clamp_to_link(wanted);
    }
    LAST_GOOD.with(|g| {
        g.borrow()
            .as_ref()
            .and_then(|s| s.polling)
            .map_or(0, |p| p.hz)
    })
}

/// Rates the current link offers, ascending (all of them until a reading says
/// what the link supports).
fn rate_ladder() -> Vec<u16> {
    let info = LAST_GOOD.with(|g| g.borrow().as_ref().and_then(|s| s.polling));
    match info {
        Some(p) => p.rates.iter().copied().filter(|&hz| hz <= p.max_hz).collect(),
        None => PULSAR_RATES.to_vec(),
    }
}

/// Want `hz` on the mouse: remember it, write it and read it back.
fn request_rate(hwnd: HWND, hz: u16, announce: bool) {
    WANTED.with(|w| w.set(hz));
    RETRY_STEP.with(|r| r.set(0));
    // SAFETY: plain handle + id arguments. A newer request supersedes a retry.
    unsafe { KillTimer(hwnd, TIMER_RETRY) };
    ANNOUNCE.store(announce, Ordering::SeqCst);
    queue_apply(hwnd);
}

/// Hand the wanted rate (lowered to what the link supports) to the worker.
/// `ANNOUNCE` is stored before `REQUESTED_HZ` so the worker that sees the rate
/// also sees the sound request.
fn queue_apply(hwnd: HWND) {
    let hz = WANTED.with(Cell::get);
    if hz == 0 {
        return;
    }
    REQUESTED_HZ.store(clamp_to_link(hz), Ordering::SeqCst);
    start_poll(hwnd);
}

/// The mouse didn't confirm the rate (asleep, write lost): try again a few
/// times with growing pauses, then give up until the next periodic check.
fn schedule_retry(hwnd: HWND, announce: bool) {
    let step = RETRY_STEP.with(|r| {
        let s = r.get();
        r.set(s.saturating_add(1));
        s
    });
    match RETRY_DELAYS_MS.get(usize::from(step)) {
        Some(&ms) => {
            if announce {
                ANNOUNCE.store(true, Ordering::SeqCst);
            }
            // SAFETY: plain handle + id arguments; no callback pointer.
            unsafe { SetTimer(hwnd, TIMER_RETRY, ms, None) };
        }
        None => {
            if announce {
                sound::error(sound_mode());
            }
        }
    }
}

/// After a poll that wrote nothing: if the mouse reports another rate than
/// the one wanted (changed by another tool, reset by the Pulsar app, link
/// swapped between cable and dongle), put it back. Only with `enforce`.
/// A poll that did write never lands here, so this cannot loop.
fn reconcile(hwnd: HWND, polling: Option<PollingInfo>) {
    let Some(p) = polling else { return };
    let want = WANTED.with(Cell::get);
    if want == 0 || !CFG.with(|c| c.borrow().enforce) {
        return;
    }
    if p.hz != want.min(p.max_hz) {
        RETRY_STEP.with(|r| r.set(0));
        queue_apply(hwnd);
    }
}

/// Hotkey / menu pick. It holds until a listed program starts or stops (the
/// rules then speak again); it does not switch the automatic mode off.
fn request_manual(hwnd: HWND, hz: u16, announce: bool) {
    request_rate(hwnd, hz, announce);
}

fn step_rate(hwnd: HWND, up: bool) {
    let cur = current_rate();
    let ladder = rate_ladder();
    let next = if up {
        ladder.iter().copied().find(|&hz| hz > cur)
    } else {
        ladder.iter().rev().copied().find(|&hz| hz < cur)
    };
    match next {
        Some(hz) if cur != 0 => request_manual(hwnd, hz, true),
        // Already at the end of the ladder, or the current rate is unknown.
        _ => sound::error(sound_mode()),
    }
}

fn on_hotkey(hwnd: HWND, id: usize) {
    let action = CFG.with(|c| {
        c.borrow()
            .hotkeys
            .get(id.wrapping_sub(1))
            .map(|h| h.action.clone())
    });
    let Some(action) = action else { return };
    match action {
        Action::Set(hz) => request_manual(hwnd, hz, true),
        Action::Up => step_rate(hwnd, true),
        Action::Down => step_rate(hwnd, false),
        Action::Toggle(a, b) => {
            let next = if current_rate() == a { b } else { a };
            request_manual(hwnd, next, true);
        }
        Action::Auto => apply_rules_now(hwnd, true),
    }
}

/// Focus callback. Windows posts one call to our message loop per change of
/// the foreground window; nothing runs in the other program.
unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if let Some((pid, exe, path)) = watch::process_of_window(hwnd) {
        foreground_changed(pid, &exe, &path);
    }
}

/// The program `exe` (process `pid`, installed at `path`) just got the focus.
/// If it is a listed program, or a game recognised by its install folder, it
/// now counts as running whatever has the focus later; programs we were
/// tracking that have exited are dropped. Then the rules are looked at again.
/// Moving between other windows changes nothing here, so alt-tabbing away from
/// a game (or watching a video elsewhere) never writes to the mouse.
fn foreground_changed(pid: u32, exe: &str, path: &str) {
    let hwnd = MAIN_HWND.load(Ordering::Relaxed) as HWND;
    let counts = CFG.with(|c| {
        let c = c.borrow();
        c.apps.contains_key(exe) || c.is_game_path(path, exe)
    }) || started_by_launcher(pid, exe, path);
    let was_playing = paused_for_game();
    ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        // Re-adding moves it to the end: the last one is the most recent.
        a.retain(|(e, p)| !(e == exe && *p == pid));
        if counts {
            a.push((exe.to_string(), pid));
        }
        a.retain(|(e, p)| *p == pid || !watch::is_gone(*p, e));
    });
    if sync_watches() {
        arm_recheck(hwnd);
    }
    // The last game just ended: the reads that were skipped catch up now.
    if was_playing && !paused_for_game() {
        start_poll(hwnd);
    }
    rules_changed(hwnd);
    refresh_flyout();
}

/// "Programs started by a game launcher" (Playnite, Steam, Epic, ...): only
/// when the setting is on, for a program that is not a launcher itself, and
/// remembered per process so the snapshot is taken once per program.
fn started_by_launcher(pid: u32, exe: &str, path: &str) -> bool {
    let wanted = CFG.with(|c| {
        let c = c.borrow();
        c.launcher_games
            && c.game_rate.is_some()
            && !c.is_never_game(exe)
            && !c.is_launcher(exe)
            && !c.is_ignored(path, exe)
    });
    if !wanted {
        return false;
    }
    if let Some(known) = LAUNCH_CACHE.with(|m| m.borrow().get(&pid).copied()) {
        return known;
    }
    let found = CFG.with(|c| {
        let c = c.borrow();
        watch::has_launcher_ancestor(pid, &|name| c.is_launcher(name))
    });
    LAUNCH_CACHE.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 512 {
            m.clear();
        }
        m.insert(pid, found);
    });
    found
}

/// Windows told us that process `pid` ended (it was registered by
/// `sync_watches`): forget it at once and let the rules react. This is what
/// brings the desktop rate back right after you close a game, whatever
/// window you are in.
fn on_process_exit(hwnd: HWND, pid: u32) {
    let was_playing = paused_for_game();
    ACTIVE.with(|a| a.borrow_mut().retain(|(_, p)| *p != pid));
    sync_watches();
    if was_playing && !paused_for_game() {
        start_poll(hwnd);
    }
    rules_changed(hwnd);
    refresh_flyout();
}

/// Keep exactly one exit watch per program in `ACTIVE`: start the missing
/// ones, release the ones no longer needed. Returns true if Windows refused
/// to let us watch some program (the caller then falls back to a few
/// re-checks a little later).
fn sync_watches() -> bool {
    let pids: Vec<u32> = ACTIVE.with(|a| a.borrow().iter().map(|(_, p)| *p).collect());
    let stale: Vec<u32> = WATCHES.with(|w| {
        w.borrow()
            .keys()
            .copied()
            .filter(|p| !pids.contains(p))
            .collect()
    });
    for pid in stale {
        if let Some((process, wait)) = WATCHES.with(|w| w.borrow_mut().remove(&pid)) {
            watch::stop_watching(process, wait);
        }
    }
    let mut unwatched = false;
    for pid in pids {
        if WATCHES.with(|w| w.borrow().contains_key(&pid)) {
            continue;
        }
        match watch::watch_exit(pid) {
            Some(entry) => {
                WATCHES.with(|w| w.borrow_mut().insert(pid, entry));
            }
            None => unwatched = true,
        }
    }
    unwatched
}

/// Start the bounded series of re-checks for a program we could not watch.
fn arm_recheck(hwnd: HWND) {
    RECHECK_LEFT.with(|c| c.set(4));
    // SAFETY: plain handle + id arguments; no callback pointer.
    unsafe { SetTimer(hwnd, TIMER_RECHECK, 4_000, None) };
}

/// Fallback for programs we could not watch: has one exited? Looks again up
/// to four times, four seconds apart, then leaves it to the next focus change.
fn recheck(hwnd: HWND) {
    let was_playing = paused_for_game();
    ACTIVE.with(|a| a.borrow_mut().retain(|(e, p)| !watch::is_gone(*p, e)));
    let still_unwatched = sync_watches();
    if was_playing && !paused_for_game() {
        start_poll(hwnd);
    }
    rules_changed(hwnd);
    let left = RECHECK_LEFT.with(|c| {
        let n = c.get().saturating_sub(1);
        c.set(n);
        n
    });
    if left > 0 && still_unwatched {
        // SAFETY: plain handle + id arguments; no callback pointer.
        unsafe { SetTimer(hwnd, TIMER_RECHECK, 4_000, None) };
    }
}

/// True while a game runs and `pause_in_game` is on: the periodic and
/// device-change reads of the mouse are then skipped, so nothing at all
/// touches the mouse during play. Rate changes (game start / stop, hotkeys)
/// are never skipped.
fn paused_for_game() -> bool {
    CFG.with(|c| c.borrow().pause_in_game) && ACTIVE.with(|a| !a.borrow().is_empty())
}

/// The rate the rules want for the programs now running: the most recently
/// focused listed program's, else the default (`None` = leave the mouse be).
fn rule_rate() -> Option<u16> {
    let running = ACTIVE.with(|a| a.borrow().last().map(|(exe, _)| exe.clone()));
    CFG.with(|c| {
        let c = c.borrow();
        match running {
            Some(exe) => c.wanted_for(&exe),
            None => c.default_rate(),
        }
    })
}

/// Event-driven path: if what the rules want differs from what they wanted
/// last time (a listed program started or stopped), arm the one-shot timer
/// that applies it. Nothing happens otherwise, so a rate picked by hand stays
/// until the next start/stop.
fn rules_changed(hwnd: HWND) {
    if !AUTO.with(Cell::get) {
        return;
    }
    let Some(rate) = rule_rate() else {
        RULE_RATE.with(|r| r.set(0));
        return;
    };
    if rate == RULE_RATE.with(Cell::get) {
        return;
    }
    RULE_RATE.with(|r| r.set(rate));
    PENDING_AUTO.with(|p| p.set(rate));
    let delay = CFG.with(|c| c.borrow().delay_ms);
    // SAFETY: plain handle + id arguments; no callback pointer. Setting a
    // timer that exists restarts it.
    unsafe { SetTimer(hwnd, TIMER_AUTO, delay, None) };
}

/// Apply what the rules want right now, undoing any manual pick (menu switch
/// turned on, or the `auto` hotkey).
fn apply_rules_now(hwnd: HWND, announce: bool) {
    match rule_rate() {
        Some(rate) => {
            RULE_RATE.with(|r| r.set(rate));
            // SAFETY: plain handle + id arguments.
            unsafe { KillTimer(hwnd, TIMER_AUTO) };
            request_rate(hwnd, rate, announce);
        }
        // Nothing to apply (no listed program running and default = keep).
        None => {
            if announce {
                sound::error(sound_mode());
            }
        }
    }
}

/// Which listed programs are already running (started before mousebatt, or
/// before a reload). One process snapshot; never taken while a game runs.
fn rescan_running() {
    let names: Vec<String> = CFG.with(|c| c.borrow().apps.keys().cloned().collect());
    let found = watch::find_running(&names);
    ACTIVE.with(|a| *a.borrow_mut() = found);
    if sync_watches() {
        arm_recheck(MAIN_HWND.load(Ordering::Relaxed) as HWND);
    }
}

/// Look at the program that has the focus right now (startup, reload).
fn eval_foreground() {
    // SAFETY: no arguments.
    let hwnd = unsafe { GetForegroundWindow() };
    if let Some((pid, exe, path)) = watch::process_of_window(hwnd) {
        foreground_changed(pid, &exe, &path);
    }
}

/// (Re)read `mousebatt.ini` and bring the hook and hotkeys in line with it.
fn reload_config(hwnd: HWND) {
    let mut cfg = config::load();
    for w in std::mem::take(&mut cfg.warnings) {
        warn_user(w);
    }
    theme::set_legacy_present(cfg.legacy_present);
    CFG.with(|c| *c.borrow_mut() = cfg);
    LAUNCH_CACHE.with(|m| m.borrow_mut().clear());
    sync_hotkeys(hwnd);
    sync_hook();
    rescan_running();
    RULE_RATE.with(|r| r.set(0));
    eval_foreground();
    rules_changed(hwnd);
    if WARNINGS.with(|w| !w.borrow().is_empty()) {
        // SAFETY: WMAPP_WARN carries no payload.
        unsafe { PostMessageW(hwnd, WMAPP_WARN, 0, 0) };
    }
}

/// The focus hook exists only while the file has rules: without any, mousebatt
/// receives no focus events at all.
fn sync_hook() {
    let need = CFG.with(|c| c.borrow().has_rules());
    let have = HOOK.with(Cell::get) != 0;
    if need && !have {
        let hook = watch::install(on_foreground);
        if hook == 0 {
            warn_user("Could not start the focus watcher; program rules are inactive.".into());
        }
        HOOK.with(|h| h.set(hook));
    } else if !need && have {
        watch::uninstall(HOOK.with(|h| h.replace(0)));
    }
}

fn unregister_hotkeys(hwnd: HWND) {
    for id in 1..=HOTKEY_COUNT.with(Cell::get) {
        // SAFETY: plain handle + id arguments; an id that was never
        // registered just makes the call fail.
        unsafe { UnregisterHotKey(hwnd, id as i32) };
    }
    HOTKEY_COUNT.with(|c| c.set(0));
}

fn sync_hotkeys(hwnd: HWND) {
    unregister_hotkeys(hwnd);
    let keys: Vec<(String, u32, u32)> = CFG.with(|c| {
        c.borrow()
            .hotkeys
            .iter()
            .map(|h| (h.label.clone(), h.mods, h.vk))
            .collect()
    });
    for (i, (label, mods, vk)) in keys.iter().enumerate() {
        // SAFETY: plain handle + integer arguments. NOREPEAT: holding the keys
        // down triggers the action once.
        let ok = unsafe { RegisterHotKey(hwnd, (i + 1) as i32, *mods | MOD_NOREPEAT, *vk) };
        if ok == 0 {
            warn_user(format!(
                "Hotkey {label} could not be registered (already used by another program?)."
            ));
        }
    }
    HOTKEY_COUNT.with(|c| c.set(keys.len()));
}

fn show_warnings() {
    let lines = WARNINGS.with(|w| std::mem::take(&mut *w.borrow_mut()));
    if lines.is_empty() {
        return;
    }
    let mut text = lines.iter().take(12).cloned().collect::<Vec<_>>().join("\n");
    if lines.len() > 12 {
        text.push_str(&format!("\n… and {} more.", lines.len() - 12));
    }
    let wtext = wide(&text);
    let wtitle = wide("mousebatt - mousebatt.ini");
    // SAFETY: both strings are NUL-terminated and outlive the call; a null
    // owner window is allowed.
    unsafe {
        MessageBoxW(
            null_mut(),
            wtext.as_ptr(),
            wtitle.as_ptr(),
            MB_OK | MB_ICONWARNING,
        )
    };
}

/// Open `mousebatt.ini` in the default editor, creating the commented example
/// first if there is none.
fn open_config() {
    let path = config::path();
    if !path.exists() {
        let _ = std::fs::write(&path, config::TEMPLATE);
    }
    let wpath = wide(&path.to_string_lossy());
    // SAFETY: every string is NUL-terminated and lives for the call; null
    // owner window, parameters and directory are allowed.
    unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wpath.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
}

/// What the tray should show for a poll result (pure; unit-tested).
#[derive(Clone)]
struct TrayView {
    text: String,
    color: u32,
    tip: String,
    /// What the icon shows instead of the battery % in "polling rate" mode.
    rate_text: Option<String>,
}

impl TrayView {
    fn placeholder(lang: Lang) -> TrayView {
        TrayView {
            text: "…".into(),
            color: icon::COLOR_STALE,
            tip: i18n::strings(lang).reading.into(),
            rate_text: None,
        }
    }
}

/// Icon text for a polling rate: `1K`, `2K`, `4K`, `8K`, or the plain number
/// (`125`, `250`, `500`). Never more than three characters.
fn rate_label(hz: u16) -> String {
    if hz >= 1000 && hz % 1000 == 0 {
        format!("{}K", hz / 1000)
    } else {
        hz.to_string()
    }
}

#[cfg(test)]
fn tray_view(result: &ReadResult, last_pct: Option<u8>) -> TrayView {
    tray_view_lang(result, last_pct, Lang::En)
}

fn tray_view_lang(result: &ReadResult, last_pct: Option<u8>, lang: Lang) -> TrayView {
    let tr = i18n::strings(lang);
    match result {
        ReadResult::Ok(s) => {
            let color = if s.charging {
                icon::COLOR_CHARGING
            } else if s.percent <= 20 {
                icon::COLOR_LOW
            } else {
                icon::COLOR_NORMAL
            };
            let mut tip = format!("{} — {}%", s.product, s.percent);
            if s.charging {
                let ch_word = match lang {
                    Lang::En => "charging",
                    Lang::Fr => "en charge",
                };
                tip.push_str(&format!(" ({ch_word})"));
            }
            if let Some(mv) = s.voltage_mv {
                tip.push_str(&format!(" · {:.2} V", mv as f32 / 1000.0));
            }
            if let Some(p) = s.polling {
                tip.push_str(&format!(" · {} Hz", p.hz));
            }
            TrayView {
                text: s.percent.to_string(),
                color,
                tip,
                rate_text: s.polling.map(|p| rate_label(p.hz)),
            }
        }
        ReadResult::NoResponse(product) => match last_pct {
            Some(pct) => TrayView {
                text: pct.to_string(),
                color: icon::COLOR_STALE,
                tip: format!("{} — {}% ({})", product, pct, tr.stale_asleep),
                rate_text: None,
            },
            None => TrayView {
                text: "?".into(),
                color: icon::COLOR_STALE,
                tip: format!("{} — {}", product, tr.not_responding),
                rate_text: None,
            },
        },
        ReadResult::NoDevice => TrayView {
            text: "?".into(),
            color: icon::COLOR_STALE,
            tip: tr.no_device.into(),
            rate_text: None,
        },
    }
}

fn base_nid(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW is plain data for which all-zero is valid.
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid
}

fn update_tray(hwnd: HWND, view: &TrayView, add: bool) {
    let tip = view.tip.as_str();
    // "Polling rate" draws 1K / 2K ... with no battery outline (it would
    // describe the wrong number); "Both" stacks battery % over the rate;
    // everything else is the usual battery icon.
    let new_icon = match (&view.rate_text, ICON_SHOWS.with(Cell::get)) {
        (Some(rate), 1) => icon::battery_icon(rate, view.color, BatteryGlyph::Hidden),
        (Some(rate), 2) => icon::stacked_icon(&view.text, rate, view.color),
        _ => icon::battery_icon(&view.text, view.color, GLYPH.with(Cell::get)),
    };
    LAST_VIEW.with(|v| *v.borrow_mut() = Some(view.clone()));
    let mut nid = base_nid(hwnd);
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WMAPP_TRAY;
    nid.hIcon = new_icon.raw();
    let wtip = wide(tip);
    let n = wtip.len().min(nid.szTip.len() - 1); // keep the trailing NUL
    nid.szTip[..n].copy_from_slice(&wtip[..n]);
    // If the icon was never successfully added (e.g. NIM_ADD failed while the
    // shell was busy at logon), NIM_MODIFY fails; fall back to NIM_ADD.
    // SAFETY: `nid` is fully initialised with cbSize set; the shell copies the
    // icon, so `new_icon` need only live for the call.
    unsafe {
        if add || Shell_NotifyIconW(NIM_MODIFY, &nid) == 0 {
            Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }
    // Replacing drops (DestroyIcon) the previous icon.
    CUR_ICON.with(|c| *c.borrow_mut() = Some(new_icon));
}

/// Redraw the icon with what it last showed, e.g. after a display setting
/// changed, without waiting for the mouse.
fn redraw_tray(hwnd: HWND) {
    if let Some(v) = LAST_VIEW.with(|v| v.borrow().clone()) {
        update_tray(hwnd, &v, false);
    }
}

fn remove_tray(hwnd: HWND) {
    let nid = base_nid(hwnd);
    // SAFETY: `nid` is fully initialised with cbSize set.
    unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

fn redraw_tray_for_lang(hwnd: HWND) {
    let lang = LANG.with(Cell::get);
    let last_good = LAST_GOOD.with(|g| g.borrow().as_ref().map(|s| BatteryStatus {
        percent: s.percent,
        charging: s.charging,
        voltage_mv: s.voltage_mv,
        product: s.product.clone(),
        polling: s.polling,
    }));
    let stale = LAST_STALE.with(Cell::get);
    let no_dev = LAST_NO_DEVICE.with(Cell::get);
    let asleep_name = LAST_ASLEEP_NAME.with(|n| n.borrow().clone());
    let view = if no_dev {
        tray_view_lang(&ReadResult::NoDevice, None, lang)
    } else if stale {
        let last_pct = last_good.as_ref().map(|s| s.percent);
        let prod = asleep_name.unwrap_or_else(|| {
            last_good
                .as_ref()
                .map_or_else(|| "Mouse".into(), |s| s.product.clone())
        });
        let mut v = tray_view_lang(&ReadResult::NoResponse(prod), last_pct, lang);
        v.rate_text = last_good
            .as_ref()
            .and_then(|s| s.polling)
            .map(|p| rate_label(p.hz));
        v
    } else if let Some(s) = last_good {
        tray_view_lang(&ReadResult::Ok(s), None, lang)
    } else {
        TrayView::placeholder(lang)
    };
    update_tray(hwnd, &view, false);
}

fn flyout_state() -> flyout::FlyoutState {
    let lang = LANG.with(Cell::get);
    let tr = i18n::strings(lang);
    let stale = LAST_STALE.with(Cell::get);
    let no_device = LAST_NO_DEVICE.with(Cell::get);
    let asleep_name = LAST_ASLEEP_NAME.with(|n| n.borrow().clone());

    let (product, percent, charging, voltage_mv, polling) = LAST_GOOD.with(|g| {
        let b = g.borrow();
        match b.as_ref() {
            Some(s) => (
                asleep_name.clone().unwrap_or_else(|| s.product.clone()),
                Some(s.percent),
                s.charging,
                if stale { None } else { s.voltage_mv },
                s.polling,
            ),
            None => (
                asleep_name.unwrap_or_default(),
                None,
                false,
                None,
                None,
            ),
        }
    });

    let has_rules = CFG.with(|c| c.borrow().has_rules());
    let auto_enabled = AUTO.with(Cell::get);
    let active_rule = if !has_rules {
        String::new()
    } else if !auto_enabled {
        tr.auto_paused.to_string()
    } else {
        let running = ACTIVE.with(|a| a.borrow().last().map(|(e, _)| e.clone()));
        match running {
            Some(exe) => match rule_rate() {
                Some(hz) => format!("{} {exe} → {hz} Hz", tr.auto_active_prefix),
                None => format!("{} {exe}", tr.auto_active_prefix),
            },
            None => CFG.with(|c| match c.borrow().default {
                Fallback::Rate(hz) => format!("{} → {hz} Hz", tr.auto_desktop),
                Fallback::Keep => format!("{} → {}", tr.auto_desktop, tr.keep_as_is),
            }),
        }
    };

    flyout::FlyoutState {
        product,
        percent,
        charging,
        stale,
        no_device,
        voltage_mv,
        polling,
        has_rules,
        auto_enabled,
        active_rule,
        icon_shows: ICON_SHOWS.with(Cell::get),
        glyph: GLYPH.with(Cell::get),
        autostart: autostart_enabled(),
        lang,
    }
}

fn refresh_flyout() {
    if flyout::is_open() {
        flyout::update(flyout_state());
    }
}

const SETTINGS_KEY: &str = "Software\\mousebatt";
const GLYPH_VALUE: &str = "BatteryGlyph";
/// Used until the user picks another from the menu: the plain number, as
/// before the glyph existed.
const DEFAULT_GLYPH: BatteryGlyph = BatteryGlyph::Hidden;

/// The REG_DWORD stored for a battery-icon choice.
fn glyph_setting(g: BatteryGlyph) -> u32 {
    match g {
        BatteryGlyph::Hidden => 0,
        BatteryGlyph::Above => 1,
        BatteryGlyph::Below => 2,
    }
}

fn glyph_from_setting(value: u32) -> Option<BatteryGlyph> {
    BatteryGlyph::ALL
        .into_iter()
        .find(|&g| glyph_setting(g) == value)
}

/// A REG_DWORD from the settings key, if present.
fn load_dword(value: &str) -> Option<u32> {
    let mut data: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: the name temporaries live for the full statement, and
    // `data`/`size` describe a writable 4-byte buffer for a REG_DWORD.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(SETTINGS_KEY).as_ptr(),
            wide(value).as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut data as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    (rc == 0).then_some(data)
}

/// Store a REG_DWORD in the settings key (created if missing).
fn save_dword(value: &str, data: u32) {
    // SAFETY: the name temporaries live for the full statement, and `data` is
    // a 4-byte REG_DWORD that is copied.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(SETTINGS_KEY).as_ptr(),
            wide(value).as_ptr(),
            REG_DWORD,
            &data as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
    }
}

/// The saved battery-icon choice, or the default if none (or an unknown one)
/// is stored.
fn load_glyph() -> BatteryGlyph {
    load_dword(GLYPH_VALUE)
        .and_then(glyph_from_setting)
        .unwrap_or(DEFAULT_GLYPH)
}

fn save_glyph(g: BatteryGlyph) {
    save_dword(GLYPH_VALUE, glyph_setting(g));
}

/// 0 = the icon shows the battery %, 1 = the polling rate.
const ICON_VALUE: &str = "IconShows";
const LANG_VALUE: &str = "Language";

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "MouseBatt";

/// Open registry key, closed on drop.
struct RegKey(HKEY);

impl RegKey {
    fn open_run(access: u32) -> Option<RegKey> {
        let mut key = null_mut();
        // SAFETY: the path temporary lives for the full statement; `key` is a
        // valid out-pointer, and is only wrapped if the open succeeded.
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide(RUN_KEY).as_ptr(),
                0,
                access,
                &mut key,
            )
        };
        (rc == 0).then_some(RegKey(key))
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from a successful RegOpenKeyExW and is closed
        // exactly once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn autostart_enabled() -> bool {
    let Some(key) = RegKey::open_run(KEY_QUERY_VALUE) else {
        return false;
    };
    // SAFETY: all-null out-pointers are permitted (existence check only).
    unsafe {
        RegQueryValueExW(
            key.0,
            wide(RUN_VALUE).as_ptr(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        ) == 0
    }
}

fn set_autostart(enable: bool) {
    let Some(key) = RegKey::open_run(KEY_SET_VALUE) else {
        return;
    };
    if enable {
        if let Ok(exe) = std::env::current_exe() {
            let value = wide(&format!("\"{}\"", exe.display()));
            // SAFETY: `value` is a NUL-terminated wide string and the byte
            // length passed (u16 count * 2) covers it including the terminator,
            // as REG_SZ requires.
            unsafe {
                RegSetValueExW(
                    key.0,
                    wide(RUN_VALUE).as_ptr(),
                    0,
                    REG_SZ,
                    value.as_ptr() as *const u8,
                    (value.len() * 2) as u32,
                );
            }
        }
    } else {
        // SAFETY: the name temporary lives for the full statement.
        unsafe { RegDeleteValueW(key.0, wide(RUN_VALUE).as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(percent: u8, charging: bool, mv: Option<u16>) -> ReadResult {
        ReadResult::Ok(BatteryStatus {
            percent,
            charging,
            voltage_mv: mv,
            product: "X3".into(),
            polling: None,
        })
    }

    #[test]
    fn ok_tip_includes_polling_rate() {
        let mut r = status(85, false, Some(3912));
        if let ReadResult::Ok(s) = &mut r {
            s.polling = Some(protocol::PollingInfo {
                hz: 4000,
                max_hz: 8000,
                rates: &protocol::PULSAR_RATES,
            });
        }
        assert_eq!(tray_view(&r, None).tip, "X3 — 85% · 3.91 V · 4000 Hz");
    }

    #[test]
    fn ok_normal_with_voltage() {
        let v = tray_view(&status(85, false, Some(3912)), None);
        assert_eq!(v.text, "85");
        assert_eq!(v.color, icon::COLOR_NORMAL);
        assert_eq!(v.tip, "X3 — 85% · 3.91 V");
    }

    #[test]
    fn ok_low_threshold_is_inclusive() {
        assert_eq!(
            tray_view(&status(20, false, None), None).color,
            icon::COLOR_LOW
        );
        assert_eq!(
            tray_view(&status(21, false, None), None).color,
            icon::COLOR_NORMAL
        );
    }

    #[test]
    fn ok_charging_overrides_low() {
        let v = tray_view(&status(5, true, None), None);
        assert_eq!(v.color, icon::COLOR_CHARGING);
        assert_eq!(v.tip, "X3 — 5% (charging)");
    }

    #[test]
    fn no_response_shows_stale_last_value() {
        let v = tray_view(&ReadResult::NoResponse("X3".into()), Some(60));
        assert_eq!(v.text, "60");
        assert_eq!(v.color, icon::COLOR_STALE);
        assert_eq!(v.tip, "X3 — 60% (stale, mouse not responding)");
    }

    #[test]
    fn no_response_without_history() {
        let v = tray_view(&ReadResult::NoResponse("X3".into()), None);
        assert_eq!(v.text, "?");
        assert_eq!(v.tip, "X3 — not responding (asleep?)");
    }

    #[test]
    fn rate_labels_fit_the_icon() {
        assert_eq!(rate_label(125), "125");
        assert_eq!(rate_label(500), "500");
        assert_eq!(rate_label(1000), "1K");
        assert_eq!(rate_label(2000), "2K");
        assert_eq!(rate_label(8000), "8K");
    }

    #[test]
    fn ok_view_carries_the_rate_text() {
        let mut r = status(85, false, None);
        assert_eq!(tray_view(&r, None).rate_text, None);
        if let ReadResult::Ok(s) = &mut r {
            s.polling = Some(protocol::PollingInfo {
                hz: 2000,
                max_hz: 8000,
                rates: &protocol::PULSAR_RATES,
            });
        }
        assert_eq!(tray_view(&r, None).rate_text.as_deref(), Some("2K"));
    }

    #[test]
    fn glyph_setting_round_trips_and_ignores_unknown_values() {
        for g in BatteryGlyph::ALL {
            assert_eq!(glyph_from_setting(glyph_setting(g)), Some(g));
        }
        let stored: Vec<u32> = BatteryGlyph::ALL.into_iter().map(glyph_setting).collect();
        assert_eq!(stored, [0, 1, 2], "stored values must stay stable");
        assert_eq!(glyph_from_setting(3), None);
    }

    #[test]
    fn no_device() {
        let v = tray_view(&ReadResult::NoDevice, Some(60));
        assert_eq!(v.text, "?");
        assert_eq!(v.color, icon::COLOR_STALE);
        assert_eq!(v.tip, "No supported mouse found");
    }

    #[test]
    fn french_tooltip_localizes_states() {
        let v = tray_view_lang(&status(42, true, None), None, Lang::Fr);
        assert_eq!(v.tip, "X3 — 42% (en charge)");
        let nd = tray_view_lang(&ReadResult::NoDevice, None, Lang::Fr);
        assert_eq!(nd.tip, i18n::strings(Lang::Fr).no_device);
    }
}
