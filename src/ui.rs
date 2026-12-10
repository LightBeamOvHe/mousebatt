//! Modern tabbed Settings window (right-click Flyout > Settings…):
//! Windows 11 Acrylic frosted glass across the whole window, 4 clean tabs,
//! smooth 60fps animations (sliding tab pill, toggle glide, sound/lang pills),
//! bilingual EN/FR, and zero RAM/CPU when closed.
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{SHBrowseForFolderW, SHGetPathFromIDListW, BROWSEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    EnumWindows, GetClientRect, GetCursorPos, GetSystemMetrics, GetWindowTextLengthW,
    IsWindowVisible, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowPos, SetWindowTextW, ShowWindow, TrackPopupMenu,
    MF_STRING, MSG, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW,
};
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::config::{self, Action, Config, Fallback, Hotkey, SoundMode};
use crate::i18n::{self, Lang};
use crate::protocol::PULSAR_RATES;
use crate::theme::{self, sc, Backdrop, Canvas, FontKind, HitBox, Palette, Rect, Tween};
use crate::watch;

/// Sent to the main window.
pub const MSG_SUSPEND_HOTKEYS: u32 = WM_APP + 5;
pub const MSG_RESUME_HOTKEYS: u32 = WM_APP + 6;
pub const MSG_RELOAD_CONFIG: u32 = WM_APP + 7;
pub const MSG_UI_SET_LANG: u32 = WM_APP + 21;
pub const MSG_UI_OPEN_INI: u32 = WM_APP + 22;

const CLASS: &str = "mousebatt_settings_v4_wnd";
const LOGICAL_W: i32 = 760;
const LOGICAL_H: i32 = 540;
const SIDEBAR_W: i32 = 188;
const FOOTER_H: i32 = 58;

const TIMER_ANIM: usize = 2;
const TIMER_CARET: usize = 3;
const ANIM_INTERVAL_MS: u32 = 16;
const CARET_INTERVAL_MS: u32 = 530;

const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_WINDOW: u32 = 0x00C8_0000; // WS_CAPTION | WS_SYSMENU
const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;
const MB_ICONWARNING: u32 = 0x30;
const MB_ICONERROR: u32 = 0x10;

const MOD_ALT: u32 = 0x1;
const MOD_CONTROL: u32 = 0x2;
const MOD_SHIFT: u32 = 0x4;
const MOD_WIN: u32 = 0x8;

const VK_ESCAPE: usize = 0x1B;
const VK_RETURN: usize = 0x0D;
const VK_BACK: usize = 0x08;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_LWIN: i32 = 0x5B;
const VK_RWIN: i32 = 0x5C;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    General,
    Apps,
    Detect,
    Hotkeys,
}

impl Tab {
    fn index(self) -> f32 {
        match self {
            Tab::General => 0.0,
            Tab::Apps => 1.0,
            Tab::Detect => 2.0,
            Tab::Hotkeys => 3.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitId {
    Tab(Tab),
    SetLang(Lang),
    OpenIni,
    DesktopRate(Option<u16>),
    GameRate(Option<u16>),
    ToggleEnforce,
    TogglePause,
    Sound(u8),
    ToggleSoundAuto,
    AppInput,
    PickRunning,
    AppRate(Option<u16>),
    AddApp,
    SelectApp(usize),
    RemoveApp(usize),
    ToggleBuiltin,
    ToggleEpic,
    ToggleLauncher,
    AddGameFolder,
    RemoveGameFolder(usize),
    AddIgnoreFolder,
    RemoveIgnoreFolder(usize),
    PickHotkeyAction,
    CaptureHotkey,
    AddHotkey,
    SelectHotkey(usize),
    RemoveHotkey(usize),
    Save,
    Cancel,
}

struct Ui {
    main: usize,
    win: usize,
    dpi: i32,
    lang: Lang,
    glass: bool,
    palette: Palette,
    canvas: Canvas,
    tab: Tab,
    hits: Vec<HitBox<HitId>>,
    hover: Option<HitId>,
    tracking_mouse: bool,
    dirty: bool,

    // Smooth tweens
    anim_running: bool,
    anim_tab: Tween,
    anim_lang: Tween,
    anim_sound: Tween,
    anim_enforce: Tween,
    anim_pause: Tween,
    anim_builtin: Tween,
    anim_epic: Tween,
    anim_launcher: Tween,

    // Editable config state
    base: Config,
    apps: Vec<(String, Option<u16>)>,
    app_input: String,
    app_focused: bool,
    caret_on: bool,
    caret_timer_on: bool,
    app_rate_sel: Option<u16>,
    apps_scroll: usize,

    folders_scroll: usize,
    ignore_scroll: usize,

    actions: Vec<Option<Action>>,
    hk_action_idx: usize,
    hk_captured: Option<(u32, u32, String)>,
    hk_capturing: bool,
    hotkeys: Vec<Hotkey>,
    hk_scroll: usize,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static FOUND: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn post_main(main: usize, msg: u32, w: usize) {
    // SAFETY: `main` is our main window handle; payloads are integers.
    unsafe { PostMessageW(main as HWND, msg, w, 0) };
}

fn message(owner: usize, title: &str, text: &str, style: u32) {
    // SAFETY: both strings are NUL-terminated for the call.
    unsafe {
        MessageBoxW(
            owner as HWND,
            crate::wide(text).as_ptr(),
            crate::wide(title).as_ptr(),
            style,
        )
    };
}

fn rate_chip(hz: u16) -> String {
    if hz >= 1000 && hz % 1000 == 0 {
        format!("{}K", hz / 1000)
    } else {
        hz.to_string()
    }
}

fn sound_index(s: SoundMode) -> f32 {
    match s {
        SoundMode::Off => 0.0,
        SoundMode::Beep => 1.0,
        SoundMode::Voice => 2.0,
    }
}

fn action_label(a: &Option<Action>, lang: Lang) -> String {
    let tr = i18n::strings(lang);
    match a {
        None => tr.act_not_used.into(),
        Some(Action::Set(hz)) => format!("{} {hz} Hz", tr.act_set_prefix),
        Some(Action::Up) => tr.act_up.into(),
        Some(Action::Down) => tr.act_down.into(),
        Some(Action::Toggle(a, b)) => format!("{} {a} / {b} Hz", tr.act_toggle_prefix),
        Some(Action::Auto) => tr.act_auto.into(),
    }
}

fn action_list(base: &Config) -> Vec<Option<Action>> {
    let mut v: Vec<Option<Action>> = vec![None];
    v.extend(PULSAR_RATES.iter().map(|&hz| Some(Action::Set(hz))));
    v.push(Some(Action::Up));
    v.push(Some(Action::Down));
    for (a, b) in [(500, 1000), (1000, 2000), (500, 2000)] {
        v.push(Some(Action::Toggle(a, b)));
    }
    v.push(Some(Action::Auto));
    for h in &base.hotkeys {
        let a = Some(h.action.clone());
        if !v.contains(&a) {
            v.push(a);
        }
    }
    v
}

fn ensure_anim_timer(hwnd: HWND) {
    let start = UI.with(|u| {
        let mut b = u.borrow_mut();
        let Some(ui) = b.as_mut() else { return false };
        if ui.anim_running {
            return false;
        }
        ui.anim_running = true;
        true
    });
    if start {
        // SAFETY: `hwnd` is our live window; `TIMER_ANIM` runs only during active tweens.
        unsafe { SetTimer(hwnd, TIMER_ANIM, ANIM_INTERVAL_MS, None) };
    }
}

fn sync_caret_timer(hwnd: HWND) {
    let want = UI.with(|u| {
        let mut b = u.borrow_mut();
        let Some(ui) = b.as_mut() else {
            return (false, false);
        };
        let want = ui.tab == Tab::Apps && ui.app_focused;
        let had = ui.caret_timer_on;
        ui.caret_timer_on = want;
        if want && !had {
            ui.caret_on = true;
        }
        (want, had)
    });
    match want {
        (true, false) => {
            // SAFETY: `hwnd` is our live window.
            unsafe { SetTimer(hwnd, TIMER_CARET, CARET_INTERVAL_MS, None) };
        }
        (false, true) => {
            // SAFETY: `hwnd` is our live window.
            unsafe { KillTimer(hwnd, TIMER_CARET) };
        }
        _ => {}
    }
}

pub fn open(main: HWND, lang: Lang) {
    open_tab(main, lang, Tab::General);
}

pub fn open_apps(main: HWND, lang: Lang) {
    open_tab(main, lang, Tab::Apps);
}

fn open_tab(main: HWND, lang: Lang, tab: Tab) {
    if let Some(win) = UI.with(|u| {
        let mut b = u.borrow_mut();
        let ui = b.as_mut()?;
        ui.tab = tab;
        ui.anim_tab.set_target(tab.index(), 160);
        ui.lang = lang;
        ui.anim_lang.set_target(lang.to_setting() as f32, 150);
        Some(ui.win)
    }) {
        sync_caret_timer(win as HWND);
        ensure_anim_timer(win as HWND);
        // SAFETY: `win` is our live window.
        unsafe {
            SetWindowTextW(
                win as HWND,
                crate::wide(i18n::strings(lang).settings_title).as_ptr(),
            );
            SetForegroundWindow(win as HWND);
            InvalidateRect(win as HWND, null(), 0);
        }
        return;
    }

    post_main(main as usize, MSG_SUSPEND_HOTKEYS, 0);

    let class = crate::wide(CLASS);
    let tr = i18n::strings(lang);
    // SAFETY: `wc` is zero-initialized and populated; `class` outlives both calls.
    let win = unsafe {
        let hinstance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(settings_proc);
        wc.hInstance = hinstance;
        wc.hCursor = LoadCursorW(null_mut(), 32512 as *const u16); // IDC_ARROW
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);

        let sw = GetSystemMetrics(0);
        let sh = GetSystemMetrics(1);
        CreateWindowExW(
            0,
            class.as_ptr(),
            crate::wide(tr.settings_title).as_ptr(),
            WS_WINDOW | WS_CLIPCHILDREN,
            sw / 2,
            sh / 2,
            100,
            100,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        )
    };
    if win.is_null() {
        post_main(main as usize, MSG_RESUME_HOTKEYS, 0);
        return;
    }

    // SAFETY: `win` is the newly created window.
    let dpi = unsafe { GetDpiForWindow(win) } as i32;
    let dpi = if dpi > 0 { dpi } else { 96 };
    let pal = theme::palette();
    let glass = theme::apply_dwm_backdrop(
        win,
        &pal,
        Backdrop::Acrylic,
        MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        },
    );

    let base = config::load();
    let mut apps: Vec<(String, Option<u16>)> = base
        .apps
        .iter()
        .map(|(k, &v)| (k.clone(), Some(v)))
        .chain(base.ignored.iter().map(|n| (n.clone(), None)))
        .collect();
    apps.sort();
    let actions = action_list(&base);
    let hotkeys = base.hotkeys.clone();

    let anim_tab = Tween::new(tab.index());
    let anim_lang = Tween::new(lang.to_setting() as f32);
    let anim_sound = Tween::new(sound_index(base.sound));
    let anim_enforce = Tween::new(if base.enforce { 1.0 } else { 0.0 });
    let anim_pause = Tween::new(if base.pause_in_game { 1.0 } else { 0.0 });
    let anim_builtin = Tween::new(if base.builtin_game_folders { 1.0 } else { 0.0 });
    let anim_epic = Tween::new(if base.epic_library { 1.0 } else { 0.0 });
    let anim_launcher = Tween::new(if base.launcher_games { 1.0 } else { 0.0 });

    UI.with(|u| {
        *u.borrow_mut() = Some(Ui {
            main: main as usize,
            win: win as usize,
            dpi,
            lang,
            glass,
            palette: pal,
            canvas: Canvas::new(),
            tab,
            hits: Vec::with_capacity(48),
            hover: None,
            tracking_mouse: false,
            dirty: false,
            anim_running: false,
            anim_tab,
            anim_lang,
            anim_sound,
            anim_enforce,
            anim_pause,
            anim_builtin,
            anim_epic,
            anim_launcher,
            base,
            apps,
            app_input: String::new(),
            app_focused: tab == Tab::Apps,
            caret_on: true,
            caret_timer_on: false,
            app_rate_sel: Some(2000),
            apps_scroll: 0,
            folders_scroll: 0,
            ignore_scroll: 0,
            actions,
            hk_action_idx: 0,
            hk_captured: None,
            hk_capturing: false,
            hotkeys,
            hk_scroll: 0,
        });
    });
    sync_caret_timer(win);

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: sc(LOGICAL_W, dpi),
        bottom: sc(LOGICAL_H, dpi),
    };
    // SAFETY: `rect` is a valid in/out pointer and `win` is our window.
    unsafe {
        AdjustWindowRectExForDpi(&mut rect, WS_WINDOW | WS_CLIPCHILDREN, 0, 0, dpi as u32);
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let (x, y) = ((GetSystemMetrics(0) - w) / 2, (GetSystemMetrics(1) - h) / 2);
        SetWindowPos(
            win,
            null_mut(),
            x.max(0),
            y.max(0),
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        ShowWindow(win, SW_SHOW);
        SetForegroundWindow(win);
        InvalidateRect(win, null(), 0);
    }
}

pub fn set_lang(lang: Lang) {
    let win = UI.with(|u| {
        let mut b = u.borrow_mut();
        let ui = b.as_mut()?;
        ui.lang = lang;
        ui.anim_lang.set_target(lang.to_setting() as f32, 150);
        Some(ui.win)
    });
    if let Some(w) = win {
        let tr = i18n::strings(lang);
        ensure_anim_timer(w as HWND);
        // SAFETY: `w` is our live window.
        unsafe {
            SetWindowTextW(w as HWND, crate::wide(tr.settings_title).as_ptr());
            InvalidateRect(w as HWND, null(), 0);
        }
    }
}

pub fn on_theme_change() {
    let win = UI.with(|u| {
        let mut b = u.borrow_mut();
        let ui = b.as_mut()?;
        ui.palette = theme::palette();
        ui.glass = theme::apply_dwm_backdrop(
            ui.win as HWND,
            &ui.palette,
            Backdrop::Acrylic,
            MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            },
        );
        Some(ui.win)
    });
    if let Some(w) = win {
        // SAFETY: `w` is our live window.
        unsafe { InvalidateRect(w as HWND, null(), 0) };
    }
}

fn close(reload: bool) {
    let info = UI.with(|u| u.borrow().as_ref().map(|ui| (ui.win, ui.main)));
    let Some((win, main)) = info else { return };
    post_main(
        main,
        if reload {
            MSG_RELOAD_CONFIG
        } else {
            MSG_RESUME_HOTKEYS
        },
        0,
    );
    // SAFETY: `win` is our live window.
    unsafe { DestroyWindow(win as HWND) };
}

pub fn dialog_message(msg: &MSG) -> bool {
    let state = UI.with(|u| {
        u.borrow()
            .as_ref()
            .map(|ui| (ui.tab == Tab::Apps && ui.app_focused, ui.hk_capturing))
    });
    let Some((editing_app, capturing)) = state else {
        return false;
    };
    if msg.message == WM_KEYDOWN || msg.message == WM_SYSKEYDOWN {
        if capturing {
            return false;
        }
        if msg.wParam == VK_ESCAPE {
            close(false);
            return true;
        }
        if msg.wParam == VK_RETURN && editing_app {
            on_add_app();
            return true;
        }
    }
    false
}

unsafe extern "system" fn settings_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            on_paint(hwnd);
            0
        }
        0x0014 => 1, // WM_ERASEBKGND: full frame painted in WM_PAINT without flicker
        WM_TIMER => {
            if wparam == TIMER_ANIM {
                on_anim_tick(hwnd);
            } else if wparam == TIMER_CARET {
                UI.with(|u| {
                    if let Some(ui) = u.borrow_mut().as_mut() {
                        ui.caret_on = !ui.caret_on;
                    }
                });
                // SAFETY: `hwnd` is our live window.
                unsafe { InvalidateRect(hwnd, null(), 0) };
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            on_mouse_move(hwnd, x, y);
            0
        }
        WM_MOUSELEAVE => {
            let changed = UI.with(|u| {
                let mut b = u.borrow_mut();
                let Some(ui) = b.as_mut() else { return false };
                ui.tracking_mouse = false;
                ui.hover.take().is_some()
            });
            if changed {
                // SAFETY: `hwnd` is our live window.
                unsafe { InvalidateRect(hwnd, null(), 0) };
            }
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            on_click(hwnd, x, y);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            on_wheel(hwnd, delta);
            0
        }
        WM_CHAR => {
            on_char(hwnd, wparam as u32);
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if on_key_down(hwnd, wparam as u32) {
                return 0;
            }
            // SAFETY: forwarding unmodified arguments for unhandled key events.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            close(false);
            0
        }
        WM_DESTROY => {
            // SAFETY: stop active timers before dropping UI state.
            unsafe {
                KillTimer(hwnd, TIMER_ANIM);
                KillTimer(hwnd, TIMER_CARET);
            }
            UI.with(|u| *u.borrow_mut() = None);
            0
        }
        // SAFETY: forwarding unmodified arguments for unhandled messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn on_anim_tick(hwnd: HWND) {
    let still = UI.with(|u| {
        let mut b = u.borrow_mut();
        let Some(ui) = b.as_mut() else { return false };
        let mut any = false;
        any |= ui.anim_tab.tick();
        any |= ui.anim_lang.tick();
        any |= ui.anim_sound.tick();
        any |= ui.anim_enforce.tick();
        any |= ui.anim_pause.tick();
        any |= ui.anim_builtin.tick();
        any |= ui.anim_epic.tick();
        any |= ui.anim_launcher.tick();
        if !any {
            ui.anim_running = false;
        }
        any
    });
    if !still {
        // SAFETY: `hwnd` is our live window.
        unsafe { KillTimer(hwnd, TIMER_ANIM) };
    }
    // SAFETY: `hwnd` is our live window.
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

fn on_mouse_move(hwnd: HWND, x: i32, y: i32) {
    let (need_track, changed) = UI.with(|u| {
        let mut b = u.borrow_mut();
        let Some(ui) = b.as_mut() else {
            return (false, false);
        };
        let need_track = !ui.tracking_mouse;
        if need_track {
            ui.tracking_mouse = true;
        }
        let next = theme::hit_test(&ui.hits, x, y);
        let changed = next != ui.hover;
        ui.hover = next;
        (need_track, changed)
    });
    if need_track {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: `tme` is fully initialized with `cbSize` and `hwndTrack`.
        unsafe { TrackMouseEvent(&mut tme) };
    }
    if changed {
        // SAFETY: `hwnd` is our live window.
        unsafe { InvalidateRect(hwnd, null(), 0) };
    }
}

fn on_wheel(hwnd: HWND, delta: i32) {
    let step: isize = if delta > 0 { -1 } else { 1 };
    let changed = UI.with(|u| {
        let mut b = u.borrow_mut();
        let Some(ui) = b.as_mut() else { return false };
        match ui.tab {
            Tab::Apps => {
                let max = ui.apps.len().saturating_sub(6);
                let next = (ui.apps_scroll as isize + step).clamp(0, max as isize) as usize;
                let diff = next != ui.apps_scroll;
                ui.apps_scroll = next;
                diff
            }
            Tab::Hotkeys => {
                let max = ui.hotkeys.len().saturating_sub(6);
                let next = (ui.hk_scroll as isize + step).clamp(0, max as isize) as usize;
                let diff = next != ui.hk_scroll;
                ui.hk_scroll = next;
                diff
            }
            Tab::Detect => {
                let max_g = ui.base.game_folders.len().saturating_sub(5);
                let max_i = ui.base.ignore_folders.len().saturating_sub(5);
                let ng = (ui.folders_scroll as isize + step).clamp(0, max_g as isize) as usize;
                let ni = (ui.ignore_scroll as isize + step).clamp(0, max_i as isize) as usize;
                let diff = ng != ui.folders_scroll || ni != ui.ignore_scroll;
                ui.folders_scroll = ng;
                ui.ignore_scroll = ni;
                diff
            }
            Tab::General => false,
        }
    });
    if changed {
        // SAFETY: `hwnd` is our live window.
        unsafe { InvalidateRect(hwnd, null(), 0) };
    }
}

fn on_char(hwnd: HWND, ch: u32) {
    let changed = UI.with(|u| {
        let mut b = u.borrow_mut();
        let Some(ui) = b.as_mut() else { return false };
        if ui.tab != Tab::Apps || !ui.app_focused || ui.hk_capturing {
            return false;
        }
        if ch == 8 {
            // Backspace
            ui.app_input.pop();
            ui.caret_on = true;
            return true;
        }
        let Some(c) = char::from_u32(ch) else {
            return false;
        };
        if !c.is_control() && ui.app_input.len() < 120 {
            ui.app_input.push(c);
            ui.caret_on = true;
            return true;
        }
        false
    });
    if changed {
        // SAFETY: `hwnd` is our live window.
        unsafe { InvalidateRect(hwnd, null(), 0) };
    }
}

fn on_key_down(hwnd: HWND, vk: u32) -> bool {
    let capturing = UI.with(|u| u.borrow().as_ref().is_some_and(|ui| ui.hk_capturing));
    if !capturing {
        return false;
    }
    if matches!(
        vk as i32,
        VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN
    ) {
        return true;
    }
    // SAFETY: GetKeyState reads current modifier state cleanly on UI thread.
    let mut mods = 0u32;
    unsafe {
        if GetKeyState(VK_CONTROL) < 0 {
            mods |= MOD_CONTROL;
        }
        if GetKeyState(VK_SHIFT) < 0 {
            mods |= MOD_SHIFT;
        }
        if GetKeyState(VK_MENU) < 0 {
            mods |= MOD_ALT;
        }
        if GetKeyState(VK_LWIN) < 0 || GetKeyState(VK_RWIN) < 0 {
            mods |= MOD_WIN;
        }
    }
    if vk == VK_ESCAPE as u32 && mods == 0 {
        UI.with(|u| {
            if let Some(ui) = u.borrow_mut().as_mut() {
                ui.hk_capturing = false;
            }
        });
        // SAFETY: `hwnd` is our live window.
        unsafe { InvalidateRect(hwnd, null(), 0) };
        return true;
    }
    if vk == VK_BACK as u32 && mods == 0 {
        UI.with(|u| {
            if let Some(ui) = u.borrow_mut().as_mut() {
                ui.hk_captured = None;
                ui.hk_capturing = false;
            }
        });
        // SAFETY: `hwnd` is our live window.
        unsafe { InvalidateRect(hwnd, null(), 0) };
        return true;
    }
    let Some(label) = config::fmt_hotkey(mods, vk) else {
        let (win, lang) = UI.with(|u| {
            u.borrow()
                .as_ref()
                .map_or((0, Lang::En), |ui| (ui.win, ui.lang))
        });
        let tr = i18n::strings(lang);
        message(win, tr.settings_title, tr.err_unsupported_key, MB_ICONWARNING);
        return true;
    };
    UI.with(|u| {
        if let Some(ui) = u.borrow_mut().as_mut() {
            ui.hk_captured = Some((mods, vk, label));
            ui.hk_capturing = false;
        }
    });
    // SAFETY: `hwnd` is our live window.
    unsafe { InvalidateRect(hwnd, null(), 0) };
    true
}

fn on_click(hwnd: HWND, x: i32, y: i32) {
    let hit = UI.with(|u| {
        let mut b = u.borrow_mut();
        let ui = b.as_mut()?;
        let h = theme::hit_test(&ui.hits, x, y);
        if h != Some(HitId::CaptureHotkey) {
            ui.hk_capturing = false;
        }
        ui.app_focused = h == Some(HitId::AppInput);
        if ui.app_focused {
            ui.caret_on = true;
        }
        h
    });
    sync_caret_timer(hwnd);

    let Some(id) = hit else {
        // SAFETY: `hwnd` is our live window.
        unsafe { InvalidateRect(hwnd, null(), 0) };
        return;
    };

    let mut need_anim = false;
    match id {
        HitId::Tab(t) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.tab = t;
                    ui.anim_tab.set_target(t.index(), 160);
                }
            });
            sync_caret_timer(hwnd);
            need_anim = true;
        }
        HitId::SetLang(lang) => {
            let main = UI.with(|u| {
                let mut b = u.borrow_mut();
                let ui = b.as_mut()?;
                ui.lang = lang;
                ui.anim_lang.set_target(lang.to_setting() as f32, 150);
                Some(ui.main)
            });
            if let Some(m) = main {
                post_main(m, MSG_UI_SET_LANG, lang.to_setting() as usize);
                set_lang(lang);
            }
            need_anim = true;
        }
        HitId::OpenIni => {
            let main = UI.with(|u| u.borrow().as_ref().map(|ui| ui.main));
            if let Some(m) = main {
                post_main(m, MSG_UI_OPEN_INI, 0);
            }
        }
        HitId::DesktopRate(r) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.default = match r {
                        Some(hz) => Fallback::Rate(hz),
                        None => Fallback::Keep,
                    };
                    ui.dirty = true;
                }
            });
        }
        HitId::GameRate(r) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.game_rate = r;
                    ui.dirty = true;
                }
            });
        }
        HitId::ToggleEnforce => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.enforce = !ui.base.enforce;
                    ui.anim_enforce
                        .set_target(if ui.base.enforce { 1.0 } else { 0.0 }, 150);
                    ui.dirty = true;
                }
            });
            need_anim = true;
        }
        HitId::TogglePause => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.pause_in_game = !ui.base.pause_in_game;
                    ui.anim_pause
                        .set_target(if ui.base.pause_in_game { 1.0 } else { 0.0 }, 150);
                    ui.dirty = true;
                }
            });
            need_anim = true;
        }
        HitId::Sound(mode) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.sound = match mode {
                        1 => SoundMode::Beep,
                        2 => SoundMode::Voice,
                        _ => SoundMode::Off,
                    };
                    ui.anim_sound.set_target(mode as f32, 150);
                    ui.dirty = true;
                }
            });
            need_anim = true;
        }
        HitId::ToggleSoundAuto => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.sound_auto = !ui.base.sound_auto;
                    ui.dirty = true;
                }
            });
        }
        HitId::AppInput => {}
        HitId::PickRunning => pick_running_menu(hwnd),
        HitId::AppRate(r) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.app_rate_sel = r;
                }
            });
        }
        HitId::AddApp => on_add_app(),
        HitId::SelectApp(idx) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    if let Some((name, rate)) = ui.apps.get(idx).cloned() {
                        ui.app_input = name;
                        ui.app_rate_sel = rate;
                        ui.app_focused = true;
                        ui.caret_on = true;
                    }
                }
            });
            sync_caret_timer(hwnd);
        }
        HitId::RemoveApp(idx) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    if idx < ui.apps.len() {
                        ui.apps.remove(idx);
                        ui.apps_scroll = ui.apps_scroll.min(ui.apps.len().saturating_sub(6));
                        ui.dirty = true;
                    }
                }
            });
        }
        HitId::ToggleBuiltin => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.builtin_game_folders = !ui.base.builtin_game_folders;
                    ui.anim_builtin.set_target(
                        if ui.base.builtin_game_folders { 1.0 } else { 0.0 },
                        150,
                    );
                    ui.dirty = true;
                }
            });
            need_anim = true;
        }
        HitId::ToggleEpic => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.epic_library = !ui.base.epic_library;
                    ui.anim_epic
                        .set_target(if ui.base.epic_library { 1.0 } else { 0.0 }, 150);
                    ui.dirty = true;
                }
            });
            need_anim = true;
        }
        HitId::ToggleLauncher => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.base.launcher_games = !ui.base.launcher_games;
                    ui.anim_launcher.set_target(
                        if ui.base.launcher_games { 1.0 } else { 0.0 },
                        150,
                    );
                    ui.dirty = true;
                }
            });
            need_anim = true;
        }
        HitId::AddGameFolder => add_folder(hwnd, false),
        HitId::RemoveGameFolder(idx) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    if idx < ui.base.game_folders.len() {
                        ui.base.game_folders.remove(idx);
                        ui.dirty = true;
                    }
                }
            });
        }
        HitId::AddIgnoreFolder => add_folder(hwnd, true),
        HitId::RemoveIgnoreFolder(idx) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    if idx < ui.base.ignore_folders.len() {
                        ui.base.ignore_folders.remove(idx);
                        ui.dirty = true;
                    }
                }
            });
        }
        HitId::PickHotkeyAction => pick_action_menu(hwnd),
        HitId::CaptureHotkey => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.hk_capturing = !ui.hk_capturing;
                }
            });
            // SAFETY: `hwnd` is our live window.
            unsafe { SetFocus(hwnd) };
        }
        HitId::AddHotkey => on_add_hotkey(),
        HitId::SelectHotkey(idx) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    if let Some(hk) = ui.hotkeys.get(idx).cloned() {
                        if let Some(pos) =
                            ui.actions.iter().position(|a| a.as_ref() == Some(&hk.action))
                        {
                            ui.hk_action_idx = pos;
                        }
                        let combo = config::fmt_hotkey(hk.mods, hk.vk).unwrap_or(hk.label);
                        ui.hk_captured = Some((hk.mods, hk.vk, combo));
                        ui.hk_capturing = false;
                    }
                }
            });
        }
        HitId::RemoveHotkey(idx) => {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    if idx < ui.hotkeys.len() {
                        ui.hotkeys.remove(idx);
                        ui.hk_scroll = ui.hk_scroll.min(ui.hotkeys.len().saturating_sub(6));
                        ui.dirty = true;
                    }
                }
            });
        }
        HitId::Save => save(),
        HitId::Cancel => {
            close(false);
            return;
        }
    }

    if need_anim {
        ensure_anim_timer(hwnd);
    }
    // SAFETY: `hwnd` is our live window.
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

fn on_add_app() {
    let win = UI.with(|u| {
        let mut b = u.borrow_mut();
        let ui = b.as_mut()?;
        let file = ui
            .app_input
            .trim()
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .trim();
        if file.is_empty() {
            return Some(ui.win);
        }
        let name = config::normalize_exe(file);
        let choice = ui.app_rate_sel;
        match ui.apps.iter_mut().find(|(n, _)| *n == name) {
            Some(entry) => entry.1 = choice,
            None => {
                ui.apps.push((name, choice));
                ui.apps.sort();
            }
        }
        ui.app_input.clear();
        ui.dirty = true;
        Some(ui.win)
    });
    if let Some(w) = win {
        // SAFETY: `w` is our live window.
        unsafe { InvalidateRect(w as HWND, null(), 0) };
    }
}

fn on_add_hotkey() {
    let data = UI.with(|u| {
        u.borrow().as_ref().map(|ui| {
            (
                ui.win,
                ui.lang,
                ui.actions.get(ui.hk_action_idx).cloned().flatten(),
                ui.hk_captured.clone(),
            )
        })
    });
    let Some((win, lang, action_opt, cap_opt)) = data else {
        return;
    };
    let tr = i18n::strings(lang);
    let Some(action) = action_opt else {
        message(win, tr.settings_title, tr.err_choose_action, MB_ICONWARNING);
        return;
    };
    let Some((mods, vk, label)) = cap_opt else {
        message(win, tr.settings_title, tr.err_press_keys, MB_ICONWARNING);
        return;
    };
    UI.with(|u| {
        if let Some(ui) = u.borrow_mut().as_mut() {
            let hk = Hotkey {
                mods,
                vk,
                action,
                label,
            };
            match ui.hotkeys.iter_mut().find(|e| e.mods == mods && e.vk == vk) {
                Some(existing) => *existing = hk,
                None => ui.hotkeys.push(hk),
            }
            ui.dirty = true;
        }
    });
}

fn save() {
    let result = UI.with(|u| {
        let b = u.borrow();
        let ui = b.as_ref()?;
        let mut cfg = ui.base.clone();
        cfg.apps = ui
            .apps
            .iter()
            .filter_map(|(n, r)| r.map(|hz| (n.clone(), hz)))
            .collect::<HashMap<_, _>>();
        cfg.ignored = ui
            .apps
            .iter()
            .filter(|(_, r)| r.is_none())
            .map(|(n, _)| n.clone())
            .collect();
        cfg.hotkeys = ui.hotkeys.clone();
        Some((ui.win, ui.lang, cfg))
    });
    let Some((win, lang, cfg)) = result else {
        return;
    };
    let tr = i18n::strings(lang);
    match config::save(&cfg) {
        Ok(()) => close(true),
        Err(e) => message(
            win,
            tr.settings_title,
            &format!("{} {e}", tr.err_write_ini),
            MB_ICONERROR,
        ),
    }
}

unsafe extern "system" fn enum_windows(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    // SAFETY: plain window-handle queries.
    let titled = unsafe { IsWindowVisible(hwnd) != 0 && GetWindowTextLengthW(hwnd) > 0 };
    if titled {
        if let Some((_, name, _)) = watch::process_of_window(hwnd) {
            FOUND.with(|f| f.borrow_mut().push(name));
        }
    }
    1
}

fn running_programs() -> Vec<String> {
    FOUND.with(|f| f.borrow_mut().clear());
    // SAFETY: `enum_windows` is a plain callback.
    unsafe { EnumWindows(Some(enum_windows), 0) };
    let mut names = FOUND.with(|f| std::mem::take(&mut *f.borrow_mut()));
    names.sort();
    names.dedup();
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    names.retain(|n| Some(n) != me.as_ref());
    names
}

fn pick_running_menu(hwnd: HWND) {
    let names = running_programs();
    let lang = UI.with(|u| u.borrow().as_ref().map_or(Lang::En, |ui| ui.lang));
    let tr = i18n::strings(lang);
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: creates, displays, and destroys a short-lived Win32 menu.
    let cmd = unsafe {
        GetCursorPos(&mut pt);
        let menu = CreatePopupMenu();
        if names.is_empty() {
            AppendMenuW(menu, MF_STRING, 0, crate::wide(tr.no_running_apps).as_ptr());
        } else {
            for (i, n) in names.iter().enumerate() {
                AppendMenuW(menu, MF_STRING, i + 1, crate::wide(n).as_ptr());
            }
        }
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        cmd
    };
    if cmd > 0 {
        if let Some(name) = names.get((cmd - 1) as usize) {
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().as_mut() {
                    ui.app_input = name.clone();
                    ui.app_focused = true;
                    ui.caret_on = true;
                }
            });
            sync_caret_timer(hwnd);
        }
    }
}

fn pick_action_menu(hwnd: HWND) {
    let (actions, lang) = UI.with(|u| {
        u.borrow()
            .as_ref()
            .map_or((Vec::new(), Lang::En), |ui| (ui.actions.clone(), ui.lang))
    });
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: creates, displays, and destroys a short-lived Win32 menu.
    let cmd = unsafe {
        GetCursorPos(&mut pt);
        let menu = CreatePopupMenu();
        for (i, a) in actions.iter().enumerate() {
            AppendMenuW(
                menu,
                MF_STRING,
                i + 1,
                crate::wide(&action_label(a, lang)).as_ptr(),
            );
        }
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        cmd
    };
    if cmd > 0 {
        UI.with(|u| {
            if let Some(ui) = u.borrow_mut().as_mut() {
                ui.hk_action_idx = (cmd - 1) as usize;
            }
        });
    }
}

fn add_folder(hwnd: HWND, exceptions: bool) {
    let lang = UI.with(|u| u.borrow().as_ref().map_or(Lang::En, |ui| ui.lang));
    let tr = i18n::strings(lang);
    let mut display = [0u16; 260];
    let title = crate::wide(tr.pick_folder_title);
    // SAFETY: COM apartment initialization + SHBrowseForFolderW folder picker.
    let path = unsafe {
        CoInitializeEx(null(), 2);
        let mut info: BROWSEINFOW = zeroed();
        info.hwndOwner = hwnd;
        info.pszDisplayName = display.as_mut_ptr();
        info.lpszTitle = title.as_ptr();
        info.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
        let pidl = SHBrowseForFolderW(&info);
        if pidl.is_null() {
            None
        } else {
            let mut buf = [0u16; 520];
            let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
            CoTaskMemFree(pidl as *const c_void);
            if ok == 0 {
                None
            } else {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                Some(String::from_utf16_lossy(&buf[..n]))
            }
        }
    };
    let Some(raw) = path else { return };
    let folder = config::normalize_folder(&raw);
    if folder.is_empty() {
        return;
    }
    UI.with(|u| {
        if let Some(ui) = u.borrow_mut().as_mut() {
            let target = if exceptions {
                &mut ui.base.ignore_folders
            } else {
                &mut ui.base.game_folders
            };
            if !target.contains(&folder) {
                target.push(folder);
                target.sort();
                ui.dirty = true;
            }
        }
    });
}

fn on_paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = unsafe { zeroed() };
    // SAFETY: paired BeginPaint / EndPaint for WM_PAINT.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut rc: RECT = unsafe { zeroed() };
    // SAFETY: `rc` is a valid out-pointer.
    unsafe { GetClientRect(hwnd, &mut rc) };
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    UI.with(|u| {
        let mut b = u.borrow_mut();
        let Some(ui) = b.as_mut() else { return };
        if ui.canvas.ensure(w, h, ui.dpi) {
            ui.hits.clear();
            draw_settings(ui);
            ui.canvas.blit_to(hdc, ui.glass);
        }
    });

    // SAFETY: matches BeginPaint above.
    unsafe { EndPaint(hwnd, &ps) };
}

fn draw_settings(ui: &mut Ui) {
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    let glass = ui.glass;
    let tr = i18n::strings(ui.lang);
    let cw = ui.canvas.w;
    let ch = ui.canvas.h;
    let side_w = s(SIDEBAR_W);
    let foot_h = s(FOOTER_H);
    let body_h = ch - foot_h;

    ui.canvas.draw_aero_background(&p, glass);
    if glass {
        // The lit edge of a glass pane: a light rim just inside the border.
        ui.canvas.stroke_rounded_rect_alpha(
            Rect::new(1, 1, cw - 2, ch - 2),
            s(7),
            1,
            p.rim,
            p.rim_alpha,
        );
    }

    // ------------------------------------------------------------------
    // Sidebar (translucent glass tint + animated tab slider)
    ui.canvas.fill_rect_alpha(
        Rect::new(0, 0, side_w, body_h),
        p.well,
        if glass { p.glass_well_alpha / 2 } else { 255 },
    );
    ui.canvas.fill_rect_alpha(
        Rect::new(side_w - 1, 0, 1, body_h),
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );

    ui.canvas.draw_text_left(
        "mousebatt",
        Rect::new(s(18), s(16), s(110), s(22)),
        FontKind::Bold,
        p.text,
    );
    let ver_r = Rect::new(s(122), s(18), s(58), s(18));
    ui.canvas.fill_rounded_rect(
        ver_r,
        s(5),
        p.card,
        if glass { p.glass_card_alpha } else { 255 },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        ver_r,
        s(5),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    ui.canvas
        .draw_text_center(concat!("v", env!("CARGO_PKG_VERSION")), ver_r, FontKind::Small, p.accent);

    // Animated sliding tab indicator pill + accent bar
    let tab_y0 = s(54);
    let tab_step = s(40);
    let tab_h = s(34);
    let slide_y = tab_y0 + (ui.anim_tab.cur * tab_step as f32).round() as i32;
    let active_r = Rect::new(s(10), slide_y, side_w - s(20), tab_h);
    ui.canvas.fill_rounded_rect(
        active_r,
        s(7),
        if glass { p.card } else { p.active_row },
        if glass { p.glass_card_alpha } else { 255 },
    );
    if glass {
        ui.canvas.stroke_rounded_rect_alpha(
            active_r,
            s(7),
            1,
            p.glass_border,
            p.glass_border_alpha,
        );
    }
    ui.canvas.fill_rounded_rect(
        Rect::new(active_r.x + s(3), active_r.y + s(8), s(3), tab_h - s(16)),
        s(2),
        p.accent,
        255,
    );

    let apps_badge = ui.apps.len().to_string();
    let hk_badge = ui.hotkeys.len().to_string();
    let tabs = [
        (Tab::General, tr.tab_general, None),
        (Tab::Apps, tr.tab_apps, Some(apps_badge.as_str())),
        (Tab::Detect, tr.tab_detect, None),
        (Tab::Hotkeys, tr.tab_hotkeys, Some(hk_badge.as_str())),
    ];
    for (i, (tab, label, badge)) in tabs.into_iter().enumerate() {
        let r = Rect::new(s(10), tab_y0 + (i as i32) * tab_step, side_w - s(20), tab_h);
        let id = HitId::Tab(tab);
        let active = ui.tab == tab;
        if !active && ui.hover == Some(id) {
            ui.canvas.fill_rounded_rect(
                r,
                s(7),
                if glass { p.glass_hover } else { p.hover },
                if glass { p.glass_hover_alpha } else { 255 },
            );
        }
        let fg = if active { p.text } else { p.muted };
        ui.canvas.draw_text_left(
            label,
            Rect::new(r.x + s(13), r.y, r.w - s(44), r.h),
            if active {
                FontKind::Medium
            } else {
                FontKind::Regular
            },
            fg,
        );
        if let Some(btxt) = badge {
            let br = Rect::new(r.x + r.w - s(30), r.y + s(8), s(24), s(18));
            ui.canvas.fill_rounded_rect(
                br,
                s(5),
                p.well,
                if glass { p.glass_well_alpha } else { 255 },
            );
            ui.canvas.stroke_rounded_rect_alpha(
                br,
                s(5),
                1,
                if glass { p.glass_border } else { p.border },
                if glass { p.glass_border_alpha } else { 255 },
            );
            ui.canvas
                .draw_text_center(btxt, br, FontKind::Small, p.muted);
        }
        ui.hits.push(HitBox { rect: r, id });
    }

    // Sidebar bottom: Animated Language selector + Edit .ini link
    ui.canvas.draw_text_left(
        tr.language_label,
        Rect::new(s(16), body_h - s(92), side_w - s(32), s(16)),
        FontKind::Small,
        p.muted,
    );
    let lang_box = Rect::new(s(14), body_h - s(72), side_w - s(28), s(28));
    ui.canvas.fill_rounded_rect(
        lang_box,
        s(7),
        p.well,
        if glass { p.glass_well_alpha } else { 255 },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        lang_box,
        s(7),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    let half = (lang_box.w - s(4)) / 2;
    let lang_slide_x = lang_box.x + s(2) + (ui.anim_lang.cur * half as f32).round() as i32;
    ui.canvas.fill_accent_gel(Rect::new(lang_slide_x, lang_box.y + s(2), half, lang_box.h - s(4)), s(5), &p);
    for (i, (lang, code)) in [(Lang::En, "English"), (Lang::Fr, "Français")]
        .into_iter()
        .enumerate()
    {
        let r = Rect::new(
            lang_box.x + s(2) + (i as i32) * half,
            lang_box.y + s(2),
            half,
            lang_box.h - s(4),
        );
        let id = HitId::SetLang(lang);
        let active = ui.lang == lang;
        if !active && ui.hover == Some(id) {
            ui.canvas.fill_rounded_rect(
                r,
                s(5),
                if glass { p.glass_hover } else { p.hover },
                if glass { p.glass_hover_alpha } else { 255 },
            );
        }
        ui.canvas.draw_text_center(
            code,
            r,
            FontKind::Small,
            if active { p.accent_text } else { p.text },
        );
        ui.hits.push(HitBox { rect: r, id });
    }

    let ini_r = Rect::new(s(14), body_h - s(36), side_w - s(28), s(24));
    if ui.hover == Some(HitId::OpenIni) {
        ui.canvas.fill_rounded_rect(
            ini_r,
            s(6),
            if glass { p.glass_hover } else { p.hover },
            if glass { p.glass_hover_alpha } else { 255 },
        );
    }
    ui.canvas
        .draw_text_center(tr.edit_ini, ini_r, FontKind::Small, p.muted);
    ui.hits.push(HitBox {
        rect: ini_r,
        id: HitId::OpenIni,
    });

    // ------------------------------------------------------------------
    // Content area
    let cx = side_w + s(18);
    let content_w = cw - side_w - s(36);
    match ui.tab {
        Tab::General => draw_tab_general(ui, cx, s(18), content_w),
        Tab::Apps => draw_tab_apps(ui, cx, s(18), content_w, body_h - s(30)),
        Tab::Detect => draw_tab_detect(ui, cx, s(18), content_w, body_h - s(30)),
        Tab::Hotkeys => draw_tab_hotkeys(ui, cx, s(18), content_w, body_h - s(30)),
    }

    // ------------------------------------------------------------------
    // Sticky Footer
    let fy = ch - foot_h;
    ui.canvas.fill_rect_alpha(
        Rect::new(0, fy, cw, foot_h),
        p.well,
        if glass { p.glass_well_alpha } else { 255 },
    );
    ui.canvas.fill_rect_alpha(
        Rect::new(0, fy, cw, 1),
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );

    let status_txt = if ui.dirty {
        tr.unsaved_changes
    } else {
        tr.all_saved
    };
    let status_col = if ui.dirty { p.accent } else { p.muted };
    ui.canvas.draw_text_left(
        status_txt,
        Rect::new(s(18), fy + s(15), s(280), s(28)),
        FontKind::Small,
        status_col,
    );

    let save_w = s(124);
    let cancel_w = s(92);
    let save_r = Rect::new(cw - s(18) - save_w, fy + s(13), save_w, s(32));
    let cancel_r = Rect::new(save_r.x - s(10) - cancel_w, fy + s(13), cancel_w, s(32));

    let cancel_hov = ui.hover == Some(HitId::Cancel);
    ui.canvas.fill_rounded_rect(
        cancel_r,
        s(7),
        if cancel_hov {
            if glass { p.glass_hover } else { p.hover }
        } else {
            p.card
        },
        if glass {
            if cancel_hov {
                p.glass_hover_alpha + 14
            } else {
                p.glass_card_alpha
            }
        } else {
            255
        },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        cancel_r,
        s(7),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    ui.canvas
        .draw_text_center(tr.cancel, cancel_r, FontKind::Medium, p.text);
    ui.hits.push(HitBox {
        rect: cancel_r,
        id: HitId::Cancel,
    });

    ui.canvas.fill_accent_gel(save_r, s(7), &p);
    ui.canvas
        .draw_text_center(tr.save_apply, save_r, FontKind::Medium, p.accent_text);
    ui.hits.push(HitBox {
        rect: save_r,
        id: HitId::Save,
    });
}

fn draw_tab_general(ui: &mut Ui, x: i32, y: i32, w: i32) {
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    let glass = ui.glass;
    let tr = i18n::strings(ui.lang);

    let c1 = Rect::new(x, y, w, s(196));
    ui.canvas.draw_glass_card(c1, s(10), glass, &p);
    ui.canvas.draw_text_left(
        tr.sec_auto_rates,
        Rect::new(c1.x + s(16), c1.y + s(12), w - s(32), s(20)),
        FontKind::Bold,
        p.text,
    );

    ui.canvas.draw_text_left(
        tr.desktop_rate,
        Rect::new(c1.x + s(16), c1.y + s(40), s(260), s(18)),
        FontKind::Medium,
        p.text,
    );
    ui.canvas.draw_text_right(
        tr.desktop_rate_desc,
        Rect::new(c1.x + s(240), c1.y + s(40), w - s(256), s(18)),
        FontKind::Small,
        p.muted,
    );
    let desk_cur = match ui.base.default {
        Fallback::Keep => None,
        Fallback::Rate(hz) => Some(hz),
    };
    draw_rate_strip(
        ui,
        c1.x + s(16),
        c1.y + s(64),
        w - s(32),
        tr.keep_as_is,
        desk_cur,
        HitId::DesktopRate,
    );

    ui.canvas.fill_rect_alpha(
        Rect::new(c1.x + s(16), c1.y + s(106), w - s(32), 1),
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    ui.canvas.draw_text_left(
        tr.other_games_rate,
        Rect::new(c1.x + s(16), c1.y + s(116), s(220), s(18)),
        FontKind::Medium,
        p.text,
    );
    ui.canvas.draw_text_right(
        tr.other_games_desc,
        Rect::new(c1.x + s(220), c1.y + s(116), w - s(236), s(18)),
        FontKind::Small,
        p.muted,
    );
    draw_rate_strip(
        ui,
        c1.x + s(16),
        c1.y + s(140),
        w - s(32),
        tr.off_label,
        ui.base.game_rate,
        HitId::GameRate,
    );

    // Card 2: Behavior & Audio
    let c2 = Rect::new(x, y + s(212), w, s(212));
    ui.canvas.draw_glass_card(c2, s(10), glass, &p);
    ui.canvas.draw_text_left(
        tr.sec_behavior,
        Rect::new(c2.x + s(16), c2.y + s(12), w - s(32), s(20)),
        FontKind::Bold,
        p.text,
    );

    draw_toggle_row(
        ui,
        Rect::new(c2.x + s(16), c2.y + s(44), w - s(32), s(40)),
        tr.enforce_label,
        tr.enforce_desc,
        ui.anim_enforce.cur,
        HitId::ToggleEnforce,
    );
    ui.canvas.fill_rect_alpha(
        Rect::new(c2.x + s(16), c2.y + s(90), w - s(32), 1),
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    draw_toggle_row(
        ui,
        Rect::new(c2.x + s(16), c2.y + s(98), w - s(32), s(40)),
        tr.pause_label,
        tr.pause_desc,
        ui.anim_pause.cur,
        HitId::TogglePause,
    );
    ui.canvas.fill_rect_alpha(
        Rect::new(c2.x + s(16), c2.y + s(144), w - s(32), 1),
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );

    // Sound selector (animated sliding pill) + sound_auto toggle
    let sy = c2.y + s(156);
    ui.canvas.draw_text_left(
        tr.sound_label,
        Rect::new(c2.x + s(16), sy, s(140), s(28)),
        FontKind::Medium,
        p.text,
    );
    let sound_box = Rect::new(c2.x + s(158), sy, s(198), s(28));
    ui.canvas.fill_rounded_rect(
        sound_box,
        s(7),
        p.well,
        if glass { p.glass_well_alpha } else { 255 },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        sound_box,
        s(7),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    let seg_w = (sound_box.w - s(4)) / 3;
    let slide_x = sound_box.x + s(2) + (ui.anim_sound.cur * seg_w as f32).round() as i32;
    ui.canvas.fill_accent_gel(Rect::new(slide_x, sound_box.y + s(2), seg_w, sound_box.h - s(4)), s(5), &p);
    let cur_sound = sound_index(ui.base.sound) as usize;
    for (i, lbl) in [tr.sound_off, tr.sound_beep, tr.sound_voice]
        .into_iter()
        .enumerate()
    {
        let r = Rect::new(
            sound_box.x + s(2) + (i as i32) * seg_w,
            sound_box.y + s(2),
            seg_w,
            sound_box.h - s(4),
        );
        let id = HitId::Sound(i as u8);
        let active = cur_sound == i;
        if !active && ui.hover == Some(id) {
            ui.canvas.fill_rounded_rect(
                r,
                s(5),
                if glass { p.glass_hover } else { p.hover },
                if glass { p.glass_hover_alpha } else { 255 },
            );
        }
        ui.canvas.draw_text_center(
            lbl,
            r,
            FontKind::Small,
            if active { p.accent_text } else { p.text },
        );
        ui.hits.push(HitBox { rect: r, id });
    }

    let auto_r = Rect::new(c2.x + w - s(166), sy, s(150), s(28));
    if ui.hover == Some(HitId::ToggleSoundAuto) {
        ui.canvas.fill_rounded_rect(
            auto_r,
            s(6),
            if glass { p.glass_hover } else { p.hover },
            if glass { p.glass_hover_alpha } else { 255 },
        );
    }
    let chk = Rect::new(auto_r.x + s(4), sy + s(6), s(16), s(16));
    if ui.base.sound_auto {
        ui.canvas.fill_accent_gel(chk, s(4), &p);
        ui.canvas.draw_check_icon(
            (chk.x + chk.w / 2) as f32,
            (chk.y + chk.h / 2) as f32,
            s(5) as f32,
            p.accent_text,
        );
    } else {
        ui.canvas.fill_rounded_rect(
            chk,
            s(4),
            p.well,
            if glass { p.glass_well_alpha } else { 255 },
        );
        ui.canvas.stroke_rounded_rect_alpha(
            chk,
            s(4),
            1,
            if glass { p.glass_border } else { p.border },
            if glass { p.glass_border_alpha } else { 255 },
        );
    }
    ui.canvas.draw_text_left(
        tr.sound_auto,
        Rect::new(chk.x + chk.w + s(6), sy, s(122), s(28)),
        FontKind::Small,
        p.text,
    );
    ui.hits.push(HitBox {
        rect: auto_r,
        id: HitId::ToggleSoundAuto,
    });
}

fn draw_rate_strip<F>(
    ui: &mut Ui,
    x: i32,
    y: i32,
    w: i32,
    none_label: &str,
    selected: Option<u16>,
    make_id: F,
) where
    F: Fn(Option<u16>) -> HitId,
{
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    let glass = ui.glass;
    let n = 1 + PULSAR_RATES.len() as i32;
    let gap = s(4);
    let btn_w = (w - gap * (n - 1)) / n;
    let h = s(28);

    let mut choices: Vec<(Option<u16>, String)> = vec![(None, none_label.to_string())];
    for &hz in &PULSAR_RATES {
        choices.push((Some(hz), rate_chip(hz)));
    }
    for (i, (val, lbl)) in choices.into_iter().enumerate() {
        let bx = x + (i as i32) * (btn_w + gap);
        let bw = if i as i32 == n - 1 { x + w - bx } else { btn_w };
        let r = Rect::new(bx, y, bw, h);
        let id = make_id(val);
        let active = selected == val;
        let hov = ui.hover == Some(id);
        if active {
            ui.canvas.fill_accent_gel(r, s(6), &p);
        } else {
            ui.canvas.fill_rounded_rect(
                r,
                s(6),
                if hov {
                    if glass { p.glass_hover } else { p.hover }
                } else {
                    p.well
                },
                if glass {
                    if hov {
                        p.glass_hover_alpha + 14
                    } else {
                        p.glass_well_alpha
                    }
                } else {
                    255
                },
            );
            ui.canvas.stroke_rounded_rect_alpha(
                r,
                s(6),
                1,
                if glass { p.glass_border } else { p.border },
                if glass { p.glass_border_alpha } else { 255 },
            );
        }
        ui.canvas.draw_text_center(
            &lbl,
            r,
            FontKind::Small,
            if active { p.accent_text } else { p.text },
        );
        ui.hits.push(HitBox { rect: r, id });
    }
}

fn draw_toggle_row(
    ui: &mut Ui,
    r: Rect,
    title: &str,
    desc: &str,
    pos: f32,
    id: HitId,
) {
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    ui.canvas.draw_text_left(
        title,
        Rect::new(r.x, r.y, r.w - s(56), s(20)),
        FontKind::Medium,
        p.text,
    );
    ui.canvas.draw_text_left(
        desc,
        Rect::new(r.x, r.y + s(20), r.w - s(56), s(18)),
        FontKind::Small,
        p.muted,
    );
    let tog = Rect::new(r.x + r.w - s(40), r.y + s(10), s(38), s(20));
    ui.canvas
        .draw_toggle_anim(tog, pos, ui.hover == Some(id), &p);
    ui.hits.push(HitBox { rect: tog, id });
}

fn draw_tab_apps(ui: &mut Ui, x: i32, y: i32, w: i32, max_h: i32) {
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    let glass = ui.glass;
    let tr = i18n::strings(ui.lang);

    // Top Editor Card
    let ed_card = Rect::new(x, y, w, s(96));
    ui.canvas.draw_glass_card(ed_card, s(10), glass, &p);

    // Custom glass-native input box (zero child-HWND alpha issues)
    let box_r = Rect::new(ed_card.x + s(12), ed_card.y + s(12), s(224), s(30));
    ui.canvas.fill_rounded_rect(
        box_r,
        s(6),
        p.well,
        if glass { p.glass_well_alpha } else { 255 },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        box_r,
        s(6),
        if ui.app_focused { 2 } else { 1 },
        if ui.app_focused {
            p.accent
        } else if glass {
            p.glass_border
        } else {
            p.border
        },
        if ui.app_focused || !glass {
            255
        } else {
            p.glass_border_alpha
        },
    );
    let txt_r = Rect::new(box_r.x + s(10), box_r.y, box_r.w - s(20), box_r.h);
    if ui.app_input.is_empty() {
        ui.canvas
            .draw_text_left(tr.app_placeholder, txt_r, FontKind::Regular, p.muted);
    } else {
        ui.canvas
            .draw_text_left(&ui.app_input, txt_r, FontKind::Regular, p.text);
    }
    if ui.app_focused && ui.caret_on {
        let tw = ui.canvas.measure_text_w(&ui.app_input, FontKind::Regular);
        let cx = (txt_r.x + tw + 1).min(txt_r.x + txt_r.w - 2);
        ui.canvas.fill_rect(
            Rect::new(cx, box_r.y + s(7), s(1).max(1), box_r.h - s(14)),
            p.accent,
        );
    }
    ui.hits.push(HitBox {
        rect: box_r,
        id: HitId::AppInput,
    });

    let pick_r = Rect::new(box_r.x + box_r.w + s(8), box_r.y, s(92), s(30));
    let pick_hov = ui.hover == Some(HitId::PickRunning);
    ui.canvas.fill_rounded_rect(
        pick_r,
        s(6),
        if pick_hov {
            if glass { p.glass_hover } else { p.hover }
        } else {
            p.well
        },
        if glass {
            if pick_hov {
                p.glass_hover_alpha + 14
            } else {
                p.glass_well_alpha
            }
        } else {
            255
        },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        pick_r,
        s(6),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    ui.canvas.draw_text_center(
        &format!("{} ▾", tr.pick_running),
        pick_r,
        FontKind::Small,
        p.text,
    );
    ui.hits.push(HitBox {
        rect: pick_r,
        id: HitId::PickRunning,
    });

    let add_r = Rect::new(
        pick_r.x + pick_r.w + s(8),
        box_r.y,
        ed_card.x + ed_card.w - (pick_r.x + pick_r.w + s(20)),
        s(30),
    );
    ui.canvas.fill_accent_gel(add_r, s(6), &p);
    ui.canvas
        .draw_text_center(tr.add_update, add_r, FontKind::Small, p.accent_text);
    ui.hits.push(HitBox {
        rect: add_r,
        id: HitId::AddApp,
    });

    // Rate strip for the app (+ Never a game)
    let rate_y = ed_card.y + s(52);
    let mut choices: Vec<(Option<u16>, String)> = PULSAR_RATES
        .iter()
        .map(|&hz| (Some(hz), rate_chip(hz)))
        .collect();
    choices.push((None, tr.never_a_game.to_string()));
    let gap = s(4);
    let avail = w - s(24);
    let ignore_w = s(106);
    let rate_w = (avail - ignore_w - gap * (choices.len() as i32 - 1)) / (choices.len() as i32 - 1);
    let mut cx = ed_card.x + s(12);
    for (val, lbl) in choices {
        let bw = if val.is_none() {
            ed_card.x + ed_card.w - s(12) - cx
        } else {
            rate_w
        };
        let r = Rect::new(cx, rate_y, bw, s(28));
        let id = HitId::AppRate(val);
        let active = ui.app_rate_sel == val;
        let hov = ui.hover == Some(id);
        if active {
            ui.canvas.fill_accent_gel(r, s(6), &p);
        } else {
            ui.canvas.fill_rounded_rect(
                r,
                s(6),
                if hov {
                    if glass { p.glass_hover } else { p.hover }
                } else {
                    p.well
                },
                if glass {
                    if hov {
                        p.glass_hover_alpha + 14
                    } else {
                        p.glass_well_alpha
                    }
                } else {
                    255
                },
            );
            ui.canvas.stroke_rounded_rect_alpha(
                r,
                s(6),
                1,
                if glass { p.glass_border } else { p.border },
                if glass { p.glass_border_alpha } else { 255 },
            );
        }
        ui.canvas.draw_text_center(
            &lbl,
            r,
            FontKind::Small,
            if active { p.accent_text } else { p.text },
        );
        ui.hits.push(HitBox { rect: r, id });
        cx += bw + gap;
    }

    // Scrollable List Card
    let list_y = y + s(108);
    let list_h = max_h - s(140);
    let list_card = Rect::new(x, list_y, w, list_h);
    ui.canvas.draw_glass_card(list_card, s(10), glass, &p);

    if ui.apps.is_empty() {
        ui.canvas
            .draw_text_center(tr.apps_empty, list_card, FontKind::Small, p.muted);
    } else {
        let row_h = s(36);
        let visible = ((list_h - s(12)) / row_h).max(1) as usize;
        let start = ui.apps_scroll.min(ui.apps.len().saturating_sub(visible));
        let end = (start + visible).min(ui.apps.len());
        for (slot, idx) in (start..end).enumerate() {
            let (ref name, rate) = ui.apps[idx];
            let ry = list_card.y + s(6) + (slot as i32) * row_h;
            let row_r = Rect::new(list_card.x + s(6), ry, list_card.w - s(12), row_h - s(2));
            let sel_id = HitId::SelectApp(idx);
            let rem_id = HitId::RemoveApp(idx);
            if ui.hover == Some(sel_id) || ui.hover == Some(rem_id) {
                ui.canvas.fill_rounded_rect(
                    row_r,
                    s(6),
                    if glass { p.glass_hover } else { p.hover },
                    if glass { p.glass_hover_alpha } else { 255 },
                );
            }
            ui.canvas.draw_text_left(
                name,
                Rect::new(row_r.x + s(10), row_r.y, row_r.w - s(170), row_r.h),
                FontKind::Mono,
                p.text,
            );
            let (badge_txt, badge_fg) = match rate {
                Some(hz) => (format!("{hz} Hz"), p.accent),
                None => (tr.never_a_game.to_string(), p.muted),
            };
            let badge_r = Rect::new(row_r.x + row_r.w - s(144), row_r.y + s(6), s(104), s(22));
            ui.canvas.fill_rounded_rect(
                badge_r,
                s(5),
                p.well,
                if glass { p.glass_well_alpha } else { 255 },
            );
            ui.canvas.stroke_rounded_rect_alpha(
                badge_r,
                s(5),
                1,
                if glass { p.glass_border } else { p.border },
                if glass { p.glass_border_alpha } else { 255 },
            );
            ui.canvas
                .draw_text_center(&badge_txt, badge_r, FontKind::Small, badge_fg);

            let rem_r = Rect::new(row_r.x + row_r.w - s(30), row_r.y + s(5), s(24), s(24));
            if ui.hover == Some(rem_id) {
                ui.canvas.fill_rounded_rect(rem_r, s(5), p.danger, 255);
            }
            ui.canvas.draw_x_icon(
                (rem_r.x + rem_r.w / 2) as f32,
                (rem_r.y + rem_r.h / 2) as f32,
                s(5) as f32,
                if ui.hover == Some(rem_id) {
                    0xFFFFFF
                } else {
                    p.muted
                },
            );
            ui.hits.push(HitBox {
                rect: row_r,
                id: sel_id,
            });
            ui.hits.push(HitBox {
                rect: rem_r,
                id: rem_id,
            });
        }
    }

    ui.canvas.draw_text_left(
        tr.apps_hint,
        Rect::new(x, list_y + list_h + s(8), w, s(20)),
        FontKind::Small,
        p.muted,
    );
}

fn draw_tab_detect(ui: &mut Ui, x: i32, y: i32, w: i32, max_h: i32) {
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    let glass = ui.glass;
    let tr = i18n::strings(ui.lang);

    let c1 = Rect::new(x, y, w, s(152));
    ui.canvas.draw_glass_card(c1, s(10), glass, &p);
    ui.canvas.draw_text_left(
        tr.sec_sources,
        Rect::new(c1.x + s(16), c1.y + s(10), w - s(32), s(20)),
        FontKind::Bold,
        p.text,
    );

    let items = [
        (tr.src_builtin, ui.anim_builtin.cur, HitId::ToggleBuiltin),
        (tr.src_epic, ui.anim_epic.cur, HitId::ToggleEpic),
        (tr.src_launcher, ui.anim_launcher.cur, HitId::ToggleLauncher),
    ];
    for (i, (lbl, pos, id)) in items.into_iter().enumerate() {
        let ry = c1.y + s(38) + (i as i32) * s(36);
        let r = Rect::new(c1.x + s(16), ry, w - s(32), s(30));
        ui.canvas.draw_text_left(
            lbl,
            Rect::new(r.x, r.y, r.w - s(52), r.h),
            FontKind::Small,
            p.text,
        );
        let tog = Rect::new(r.x + r.w - s(38), r.y + s(5), s(38), s(20));
        ui.canvas
            .draw_toggle_anim(tog, pos, ui.hover == Some(id), &p);
        ui.hits.push(HitBox { rect: tog, id });
    }

    let col_gap = s(12);
    let col_w = (w - col_gap) / 2;
    let fy = y + s(164);
    let fh = max_h - s(170);

    draw_folder_card(
        ui,
        Rect::new(x, fy, col_w, fh),
        tr.custom_folders,
        &ui.base.game_folders.clone(),
        ui.folders_scroll,
        HitId::AddGameFolder,
        HitId::RemoveGameFolder,
    );
    draw_folder_card(
        ui,
        Rect::new(x + col_w + col_gap, fy, w - col_w - col_gap, fh),
        tr.ignored_folders,
        &ui.base.ignore_folders.clone(),
        ui.ignore_scroll,
        HitId::AddIgnoreFolder,
        HitId::RemoveIgnoreFolder,
    );
}

fn draw_folder_card<F>(
    ui: &mut Ui,
    r: Rect,
    title: &str,
    folders: &[String],
    scroll: usize,
    add_id: HitId,
    remove_id: F,
) where
    F: Fn(usize) -> HitId,
{
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    let glass = ui.glass;
    let tr = i18n::strings(ui.lang);

    ui.canvas.draw_glass_card(r, s(10), glass, &p);
    ui.canvas.draw_text_left(
        title,
        Rect::new(r.x + s(12), r.y + s(10), r.w - s(112), s(24)),
        FontKind::Medium,
        p.text,
    );

    let add_r = Rect::new(r.x + r.w - s(102), r.y + s(10), s(90), s(24));
    let add_hov = ui.hover == Some(add_id);
    ui.canvas.fill_rounded_rect(
        add_r,
        s(6),
        if add_hov {
            if glass { p.glass_hover } else { p.hover }
        } else {
            p.well
        },
        if glass {
            if add_hov {
                p.glass_hover_alpha + 14
            } else {
                p.glass_well_alpha
            }
        } else {
            255
        },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        add_r,
        s(6),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    ui.canvas
        .draw_text_center(tr.add_folder, add_r, FontKind::Small, p.accent);
    ui.hits.push(HitBox {
        rect: add_r,
        id: add_id,
    });

    ui.canvas.fill_rect_alpha(
        Rect::new(r.x + s(12), r.y + s(40), r.w - s(24), 1),
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );

    if folders.is_empty() {
        ui.canvas.draw_text_center(
            tr.folders_empty,
            Rect::new(r.x, r.y + s(44), r.w, r.h - s(48)),
            FontKind::Small,
            p.muted,
        );
        return;
    }

    let row_h = s(30);
    let visible = ((r.h - s(52)) / row_h).max(1) as usize;
    let start = scroll.min(folders.len().saturating_sub(visible));
    let end = (start + visible).min(folders.len());
    for (slot, idx) in (start..end).enumerate() {
        let ry = r.y + s(46) + (slot as i32) * row_h;
        let row_r = Rect::new(r.x + s(8), ry, r.w - s(16), row_h - s(2));
        let rem_id = remove_id(idx);
        if ui.hover == Some(rem_id) {
            ui.canvas.fill_rounded_rect(
                row_r,
                s(5),
                if glass { p.glass_hover } else { p.hover },
                if glass { p.glass_hover_alpha } else { 255 },
            );
        }
        ui.canvas.draw_text_left(
            &folders[idx],
            Rect::new(row_r.x + s(6), row_r.y, row_r.w - s(32), row_r.h),
            FontKind::Mono,
            p.muted,
        );
        let rem_r = Rect::new(row_r.x + row_r.w - s(24), row_r.y + s(3), s(22), s(22));
        if ui.hover == Some(rem_id) {
            ui.canvas.fill_rounded_rect(rem_r, s(4), p.danger, 255);
        }
        ui.canvas.draw_x_icon(
            (rem_r.x + rem_r.w / 2) as f32,
            (rem_r.y + rem_r.h / 2) as f32,
            s(4) as f32 + 0.5,
            if ui.hover == Some(rem_id) {
                0xFFFFFF
            } else {
                p.muted
            },
        );
        ui.hits.push(HitBox {
            rect: rem_r,
            id: rem_id,
        });
    }
}

fn draw_tab_hotkeys(ui: &mut Ui, x: i32, y: i32, w: i32, max_h: i32) {
    let d = ui.dpi;
    let s = |v: i32| sc(v, d);
    let p = ui.palette;
    let glass = ui.glass;
    let tr = i18n::strings(ui.lang);

    let card = Rect::new(x, y, w, s(58));
    ui.canvas.draw_glass_card(card, s(10), glass, &p);

    let act_r = Rect::new(card.x + s(12), card.y + s(13), s(212), s(32));
    let act_hov = ui.hover == Some(HitId::PickHotkeyAction);
    ui.canvas.fill_rounded_rect(
        act_r,
        s(6),
        if act_hov {
            if glass { p.glass_hover } else { p.hover }
        } else {
            p.well
        },
        if glass {
            if act_hov {
                p.glass_hover_alpha + 14
            } else {
                p.glass_well_alpha
            }
        } else {
            255
        },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        act_r,
        s(6),
        1,
        if glass { p.glass_border } else { p.border },
        if glass { p.glass_border_alpha } else { 255 },
    );
    let act_txt = action_label(ui.actions.get(ui.hk_action_idx).unwrap_or(&None), ui.lang);
    ui.canvas.draw_text_left(
        &format!("{act_txt} ▾"),
        Rect::new(act_r.x + s(10), act_r.y, act_r.w - s(16), act_r.h),
        FontKind::Small,
        p.text,
    );
    ui.hits.push(HitBox {
        rect: act_r,
        id: HitId::PickHotkeyAction,
    });

    let key_r = Rect::new(act_r.x + act_r.w + s(8), act_r.y, s(176), s(32));
    ui.canvas.fill_rounded_rect(
        key_r,
        s(6),
        p.well,
        if glass { p.glass_well_alpha } else { 255 },
    );
    ui.canvas.stroke_rounded_rect_alpha(
        key_r,
        s(6),
        if ui.hk_capturing { 2 } else { 1 },
        if ui.hk_capturing {
            p.accent
        } else if glass {
            p.glass_border
        } else {
            p.border
        },
        if ui.hk_capturing || !glass {
            255
        } else {
            p.glass_border_alpha
        },
    );
    let (key_txt, key_col) = if ui.hk_capturing {
        (tr.press_keys, p.accent)
    } else if let Some((_, _, ref lbl)) = ui.hk_captured {
        (lbl.as_str(), p.text)
    } else {
        (tr.click_to_bind, p.muted)
    };
    ui.canvas
        .draw_text_center(key_txt, key_r, FontKind::Small, key_col);
    ui.hits.push(HitBox {
        rect: key_r,
        id: HitId::CaptureHotkey,
    });

    let add_r = Rect::new(
        key_r.x + key_r.w + s(8),
        act_r.y,
        card.x + card.w - (key_r.x + key_r.w + s(20)),
        s(32),
    );
    ui.canvas.fill_accent_gel(add_r, s(6), &p);
    ui.canvas
        .draw_text_center(tr.add_update, add_r, FontKind::Small, p.accent_text);
    ui.hits.push(HitBox {
        rect: add_r,
        id: HitId::AddHotkey,
    });

    let list_y = y + s(70);
    let list_h = max_h - s(102);
    let list_card = Rect::new(x, list_y, w, list_h);
    ui.canvas.draw_glass_card(list_card, s(10), glass, &p);

    if ui.hotkeys.is_empty() {
        ui.canvas
            .draw_text_center(tr.hotkeys_empty, list_card, FontKind::Small, p.muted);
    } else {
        let row_h = s(38);
        let visible = ((list_h - s(12)) / row_h).max(1) as usize;
        let start = ui.hk_scroll.min(ui.hotkeys.len().saturating_sub(visible));
        let end = (start + visible).min(ui.hotkeys.len());
        for (slot, idx) in (start..end).enumerate() {
            let hk = &ui.hotkeys[idx];
            let ry = list_card.y + s(6) + (slot as i32) * row_h;
            let row_r = Rect::new(list_card.x + s(6), ry, list_card.w - s(12), row_h - s(2));
            let sel_id = HitId::SelectHotkey(idx);
            let rem_id = HitId::RemoveHotkey(idx);
            if ui.hover == Some(sel_id) || ui.hover == Some(rem_id) {
                ui.canvas.fill_rounded_rect(
                    row_r,
                    s(6),
                    if glass { p.glass_hover } else { p.hover },
                    if glass { p.glass_hover_alpha } else { 255 },
                );
            }
            let combo = config::fmt_hotkey(hk.mods, hk.vk).unwrap_or_else(|| hk.label.clone());
            let cap_r = Rect::new(row_r.x + s(8), row_r.y + s(6), s(142), s(24));
            ui.canvas.fill_rounded_rect(
                cap_r,
                s(5),
                p.well,
                if glass { p.glass_well_alpha } else { 255 },
            );
            ui.canvas.stroke_rounded_rect_alpha(
                cap_r,
                s(5),
                1,
                if glass { p.glass_border } else { p.border },
                if glass { p.glass_border_alpha } else { 255 },
            );
            ui.canvas
                .draw_text_center(&combo, cap_r, FontKind::Mono, p.text);

            let act = action_label(&Some(hk.action.clone()), ui.lang);
            ui.canvas.draw_text_left(
                &act,
                Rect::new(
                    cap_r.x + cap_r.w + s(12),
                    row_r.y,
                    row_r.w - s(196),
                    row_r.h,
                ),
                FontKind::Regular,
                p.text,
            );

            let rem_r = Rect::new(row_r.x + row_r.w - s(30), row_r.y + s(6), s(24), s(24));
            if ui.hover == Some(rem_id) {
                ui.canvas.fill_rounded_rect(rem_r, s(5), p.danger, 255);
            }
            ui.canvas.draw_x_icon(
                (rem_r.x + rem_r.w / 2) as f32,
                (rem_r.y + rem_r.h / 2) as f32,
                s(5) as f32,
                if ui.hover == Some(rem_id) {
                    0xFFFFFF
                } else {
                    p.muted
                },
            );
            ui.hits.push(HitBox {
                rect: row_r,
                id: sel_id,
            });
            ui.hits.push(HitBox {
                rect: rem_r,
                id: rem_id,
            });
        }
    }

    ui.canvas.draw_text_left(
        tr.hotkeys_hint,
        Rect::new(x, list_y + list_h + s(8), w, s(20)),
        FontKind::Small,
        p.muted,
    );
}
