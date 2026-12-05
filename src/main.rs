#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod annotation;
mod app_icon;
mod capture;
mod clipboard;
mod dialog;
mod dib;
mod edit_bar;
mod hotkey;
mod overlay;
mod recording;
mod recording_ui;
mod text_input;
mod ui_draw;
mod window_targets;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, HICON,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, WM_APP, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP,
    WNDCLASSW,
};

use crate::dialog::{record_hotkey, show_error, wide};
use crate::hotkey::HotkeyState;

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_CAPTURE_AFTER_MENU: u32 = WM_APP + 2;
const CMD_CAPTURE_NOW: usize = 1001;
const CMD_TOGGLE_PAUSE: usize = 1002;
const CMD_EXIT: usize = 1003;
const CMD_SET_HOTKEY: usize = 1004;
const CMD_RECORD: usize = 1005;
const CMD_RECORD_SETTINGS: usize = 1006;
const WM_RECORD_AFTER_MENU: u32 = WM_APP + 5;

static SETTINGS_OPEN: AtomicBool = AtomicBool::new(false);
thread_local! {
    static WORKER: RefCell<Option<Child>> = const { RefCell::new(None) };
    static HOTKEY: RefCell<HotkeyState> = RefCell::new(HotkeyState::load());
}

fn tray_caption() -> String {
    HOTKEY.with(|state| {
        let state = state.borrow();
        if state.paused {
            "HDR 截图 · 快捷键已暂停".into()
        } else if state.active_id.is_none() {
            "HDR 截图 · 快捷键未注册".into()
        } else {
            format!("HDR 截图 · {}", state.key)
        }
    })
}

fn refresh_tray_tooltip(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    for (dst, ch) in nid.szTip.iter_mut().zip(tray_caption().encode_utf16()) {
        *dst = ch;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn configure_hotkey(hwnd: HWND) {
    let (current, was_registered) = HOTKEY.with(|state| {
        let mut state = state.borrow_mut();
        let was_registered = state.active_id.is_some();
        // Let the recording dialog receive the existing chord as well.
        state.unregister(hwnd);
        (state.key, was_registered)
    });

    let result = record_hotkey(hwnd, current, |key| {
        HOTKEY.with(|state| state.borrow_mut().change(hwnd, key))
    });

    let restore = HOTKEY.with(|state| {
        let mut state = state.borrow_mut();
        if was_registered && state.active_id.is_none() {
            state.resume(hwnd)
        } else {
            Ok(())
        }
    });
    refresh_tray_tooltip(hwnd);
    if let Err(reason) = result {
        show_error(hwnd, &reason);
    }
    if let Err(reason) = restore {
        show_error(hwnd, &format!("无法恢复原快捷键：{reason}"));
    }
}

fn add_tray_icon(hwnd: HWND, icon: HICON) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: icon,
        ..Default::default()
    };
    let tip = tray_caption();
    for (dst, ch) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = ch;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn show_tray_menu(hwnd: HWND) {
    unsafe {
        if let Ok(menu) = CreatePopupMenu() {
            let (_, _, dev) = capture::target_monitor_under_cursor();
            let info = capture::query_display_hdr_info(&dev);
            let status_w = if info.hdr_enabled {
                wide(&format!(
                    "HDR 已开启 · SDR 白点 {:.0} 尼特",
                    info.sdr_white_nits
                ))
            } else {
                wide("当前显示器处于 SDR 模式")
            };
            let (cap_w, settings_w, paused) = HOTKEY.with(|state| {
                let state = state.borrow();
                let caption = if state.active_id.is_some() {
                    format!("立即截图（{}）", state.key)
                } else {
                    "立即截图".into()
                };
                (
                    wide(&caption),
                    wide(&format!("设置快捷键…（{}）", state.key)),
                    state.paused,
                )
            });

            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(status_w.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_CAPTURE_NOW, PCWSTR(cap_w.as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, CMD_RECORD, windows::core::w!("录制动图…"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_RECORD_SETTINGS,
                windows::core::w!("动图录制设置…"),
            );
            let _ = AppendMenuW(menu, MF_STRING, CMD_SET_HOTKEY, PCWSTR(settings_w.as_ptr()));
            let checked = if paused { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(
                menu,
                MF_STRING | checked,
                CMD_TOGGLE_PAUSE,
                windows::core::w!("暂停快捷键"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, windows::core::w!("退出"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

fn worker_busy() -> bool {
    WORKER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(child) = slot.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => *slot = None,
                Ok(None) | Err(_) => return true,
            }
        }
        false
    })
}

fn launch_worker(hwnd: HWND, recording: bool) {
    if SETTINGS_OPEN.load(Ordering::SeqCst) || worker_busy() {
        return;
    }
    let arg = if recording {
        "--record-worker"
    } else {
        "--capture-worker"
    };
    match std::env::current_exe().and_then(|exe| Command::new(exe).arg(arg).spawn()) {
        Ok(child) => {
            unsafe {
                let _ = AllowSetForegroundWindow(child.id());
            }
            WORKER.with(|slot| *slot.borrow_mut() = Some(child));
        }
        Err(error) => show_error(hwnd, &format!("无法启动截图进程：{error}")),
    }
}

fn message_loop() {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn run_worker(recording: bool) {
    // Detect the optional encoder before showing the selection window.
    let encoder = if recording {
        match recording::find_ffmpeg() {
            Ok(path) => Some(path),
            Err(reason) => {
                show_error(HWND::default(), &reason);
                return;
            }
        }
    } else {
        None
    };
    if let Err(error) = capture::keep_runtime_for_worker() {
        show_error(
            HWND::default(),
            &format!("无法初始化 Windows 采集：{error}"),
        );
        return;
    }
    let screen = match capture::capture_active_monitor() {
        Ok(screen) => screen,
        Err(error) => {
            show_error(HWND::default(), &format!("无法取得屏幕画面：{error}"));
            return;
        }
    };
    if let Some(encoder) = encoder {
        let result = Rc::new(Cell::new(None));
        let callback = Rc::clone(&result);
        overlay::select_recording_area(
            screen,
            move |rect| callback.set(Some(rect)),
            || unsafe { PostQuitMessage(0) },
        );
        message_loop();
        if let Some(area) = result.get() {
            recording_ui::record(area, encoder, recording::Options::load());
        }
    } else {
        overlay::show_overlay(screen, || unsafe { PostQuitMessage(0) });
        message_loop();
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if HOTKEY.with(|state| state.borrow().active_id == Some(wparam.0 as i32)) {
                launch_worker(hwnd, false);
            }
            LRESULT(0)
        }
        WM_CAPTURE_AFTER_MENU => {
            launch_worker(hwnd, false);
            LRESULT(0)
        }
        WM_RECORD_AFTER_MENU => {
            launch_worker(hwnd, true);
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            } else if ev == WM_LBUTTONUP {
                launch_worker(hwnd, false);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                CMD_CAPTURE_NOW => {
                    let _ = PostMessageW(hwnd, WM_CAPTURE_AFTER_MENU, WPARAM(0), LPARAM(0));
                }
                CMD_RECORD => {
                    let _ = PostMessageW(hwnd, WM_RECORD_AFTER_MENU, WPARAM(0), LPARAM(0));
                }
                CMD_RECORD_SETTINGS => {
                    if !worker_busy() && !SETTINGS_OPEN.swap(true, Ordering::SeqCst) {
                        recording_ui::configure(hwnd);
                        SETTINGS_OPEN.store(false, Ordering::SeqCst);
                    }
                }
                CMD_SET_HOTKEY => {
                    if !worker_busy() && !SETTINGS_OPEN.swap(true, Ordering::SeqCst) {
                        configure_hotkey(hwnd);
                        SETTINGS_OPEN.store(false, Ordering::SeqCst);
                    }
                }
                CMD_TOGGLE_PAUSE => {
                    let result = HOTKEY.with(|state| {
                        let mut state = state.borrow_mut();
                        if state.paused || state.active_id.is_none() {
                            state.resume(hwnd)
                        } else {
                            state.unregister(hwnd);
                            state.paused = true;
                            Ok(())
                        }
                    });
                    refresh_tray_tooltip(hwnd);
                    if let Err(reason) = result {
                        show_error(hwnd, &reason);
                    }
                }
                CMD_EXIT => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            HOTKEY.with(|state| state.borrow_mut().unregister(hwnd));
            remove_tray_icon(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let args: Vec<String> = std::env::args().collect();
    if let Some(mode @ ("--capture-worker" | "--record-worker")) = args.get(1).map(String::as_str) {
        run_worker(mode == "--record-worker");
        return;
    }
    if args.len() >= 3 && args[1] == "--test-ui" {
        let out_path = PathBuf::from(&args[2]);
        match capture::capture_active_monitor() {
            Ok(screen) => {
                if let Err(e) = overlay::render_ui_preview_png(screen, &out_path) {
                    eprintln!("PREVIEW_ERR: {e}");
                    std::process::exit(2);
                }
                println!("OK_PREVIEW {}", out_path.display());
                return;
            }
            Err(e) => {
                eprintln!("CAPTURE_ERR: {e:?}");
                std::process::exit(1);
            }
        }
    }
    if args.len() >= 3 && args[1] == "--test-capture" {
        let out_path = PathBuf::from(&args[2]);
        match capture::capture_active_monitor() {
            Ok(screen) => {
                let full = RECT {
                    left: 0,
                    top: 0,
                    right: screen.width as i32,
                    bottom: screen.height as i32,
                };
                if let Err(e) = clipboard::save_crop_png(&screen, full, &out_path) {
                    eprintln!("SAVE_ERR: {e}");
                    std::process::exit(2);
                }
                println!(
                    "OK {}x{} hdr={} sdr_nits={:.0} mult={:.2}x ms={:.1}",
                    screen.width,
                    screen.height,
                    screen.hdr_info.hdr_enabled,
                    screen.hdr_info.sdr_white_nits,
                    screen.hdr_info.sdr_white_mult,
                    screen.capture_ms
                );
                return;
            }
            Err(e) => {
                eprintln!("CAPTURE_ERR: {e:?}");
                std::process::exit(1);
            }
        }
    }

    let mutex_name: Vec<u16> = "Local\\HdrSnipSingleInstanceMutex\0"
        .encode_utf16()
        .collect();
    let _mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return;
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let class_name: Vec<u16> = "HdrSnipMainHiddenWnd\0".encode_utf16().collect();
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst,
            hIcon: app_icon::load(false),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .expect("Failed to create hidden message window")
    };
    let startup = HOTKEY.with(|state| state.borrow_mut().resume(hwnd));
    let icon = app_icon::load(true);
    add_tray_icon(hwnd, icon);
    if let Err(reason) = startup {
        show_error(hwnd, &format!("{reason}\n可以从托盘菜单重新设置快捷键。"));
    }

    message_loop();
}
