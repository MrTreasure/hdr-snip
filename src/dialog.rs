use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, SetFocus, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_SHIFT,
    MOD_WIN, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT,
    VK_TAB,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::hotkey::Hotkey;

const RECORD_ID: i32 = 100;
const STATUS_ID: i32 = 101;
const ALT_CONTEXT: isize = 1 << 29;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub fn show_error(owner: HWND, message: &str) {
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(wide(message).as_ptr()),
            w!("HDR 截图"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

struct Recorder<'a> {
    pending: Option<Hotkey>,
    apply: &'a mut dyn FnMut(Hotkey) -> Result<(), String>,
}

unsafe fn recorder(hwnd: HWND) -> Option<*mut Recorder<'static>> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Recorder<'static>;
    (!ptr.is_null()).then_some(ptr)
}

unsafe fn update_recording(dialog: HWND, next: Option<Hotkey>) {
    let Some(state) = recorder(dialog) else {
        return;
    };
    (*state).pending = next;
    let (label, status) = if let Some(hotkey) = next {
        (
            hotkey.to_string(),
            "按 Enter 或点击确定保存。也可以继续按新的组合键。",
        )
    } else {
        (
            "等待按键…".into(),
            "请按住 Ctrl、Alt、Shift 或 Win，再按一个字母、数字或功能键。",
        )
    };
    let _ = SetDlgItemTextW(dialog, RECORD_ID, PCWSTR(wide(&label).as_ptr()));
    let _ = SetDlgItemTextW(dialog, STATUS_ID, PCWSTR(wide(status).as_ptr()));
    if let Ok(ok) = GetDlgItem(dialog, IDOK.0) {
        let _ = EnableWindow(ok, next.is_some());
    }
}

unsafe fn down(key: VIRTUAL_KEY) -> bool {
    GetKeyState(key.0 as i32) < 0
}

unsafe fn modifiers(key_message: u32, flags: LPARAM) -> HOT_KEY_MODIFIERS {
    let mut mods = HOT_KEY_MODIFIERS(0);
    if down(VK_CONTROL) {
        mods |= MOD_CONTROL;
    }
    if down(VK_SHIFT) {
        mods |= MOD_SHIFT;
    }
    if down(VK_MENU) || (key_message == WM_SYSKEYDOWN && flags.0 & ALT_CONTEXT != 0) {
        mods |= MOD_ALT;
    }
    if down(VK_LWIN) || down(VK_RWIN) {
        mods |= MOD_WIN;
    }
    mods
}

unsafe extern "system" fn record_keys(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_GETDLGCODE if wparam.0 != VK_TAB.0 as usize => {
            // The modal dialog keeps its normal Tab traversal. All other key messages
            // go to the focused recording button, including Alt-based chords.
            return LRESULT(DLGC_WANTALLKEYS as isize);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let Some(dialog) = GetParent(hwnd).ok() else {
                return LRESULT(0);
            };
            match wparam.0 as u16 {
                k if k == VK_ESCAPE.0 || k == VK_RETURN.0 => {
                    let command = if k == VK_ESCAPE.0 { IDCANCEL } else { IDOK };
                    let _ = PostMessageW(dialog, WM_COMMAND, WPARAM(command.0 as usize), LPARAM(0));
                }
                // Modifier-only presses are the first half of a chord.
                0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5 => {}
                k if k != VK_TAB.0 => {
                    let next = Hotkey::from_keys(modifiers(message, lparam), u32::from(k));
                    update_recording(dialog, next);
                }
                _ => return DefSubclassProc(hwnd, message, wparam, lparam),
            }
            return LRESULT(0);
        }
        WM_CHAR | WM_SYSCHAR => return LRESULT(0),
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(record_keys), id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

unsafe extern "system" fn recorder_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    match message {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lparam.0);
            let Ok(input) = GetDlgItem(hwnd, RECORD_ID) else {
                let _ = EndDialog(hwnd, -1);
                return 1;
            };
            if !SetWindowSubclass(input, Some(record_keys), 1, 0).as_bool() {
                let _ = EndDialog(hwnd, -1);
                return 1;
            }
            let _ = SetFocus(input);
            0
        }
        WM_COMMAND if wparam.0 & 0xffff == IDOK.0 as usize => {
            let Some(state) = recorder(hwnd) else {
                return 1;
            };
            let Some(key) = (*state).pending else {
                return 1;
            };
            match ((*state).apply)(key) {
                Ok(()) => {
                    let _ = EndDialog(hwnd, 1);
                }
                Err(message) => {
                    let _ = SetDlgItemTextW(hwnd, STATUS_ID, PCWSTR(wide(&message).as_ptr()));
                    if let Ok(input) = GetDlgItem(hwnd, RECORD_ID) {
                        let _ = SetFocus(input);
                    }
                }
            }
            1
        }
        WM_COMMAND if wparam.0 & 0xffff == IDCANCEL.0 as usize => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        WM_CLOSE => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}

pub(crate) fn dword(out: &mut Vec<u16>, value: u32) {
    out.extend([value as u16, (value >> 16) as u16]);
}

pub(crate) fn control(
    out: &mut Vec<u16>,
    style: u32,
    bounds: [u16; 4],
    id: u16,
    class: u16,
    text: &str,
) {
    if out.len() % 2 != 0 {
        out.push(0);
    }
    dword(out, (WS_CHILD | WS_VISIBLE).0 | style);
    dword(out, 0);
    out.extend(bounds);
    out.extend([id, 0xffff, class]);
    out.extend(wide(text));
    out.push(0);
}

fn recorder_template(current: Hotkey) -> Vec<u32> {
    let mut words = Vec::new();
    dword(
        &mut words,
        (WS_POPUP | WS_CAPTION | WS_SYSMENU).0 | (DS_SETFONT | DS_MODALFRAME | DS_CENTER) as u32,
    );
    dword(&mut words, 0);
    words.extend([5, 0, 0, 252, 104, 0, 0]);
    words.extend(wide("设置截图快捷键"));
    words.push(9);
    words.extend(wide("Microsoft YaHei UI"));
    control(
        &mut words,
        0,
        [10, 9, 232, 12],
        0xffff,
        0x82,
        &format!("当前快捷键：{current}"),
    );
    control(
        &mut words,
        WS_TABSTOP.0,
        [10, 25, 232, 25],
        RECORD_ID as u16,
        0x80,
        "等待按键…",
    );
    control(
        &mut words,
        0,
        [10, 55, 232, 19],
        STATUS_ID as u16,
        0x82,
        "直接按下新组合键，例如 Alt+S 或 Ctrl+Shift+F9。",
    );
    control(
        &mut words,
        (WS_TABSTOP | WS_DISABLED).0 | BS_DEFPUSHBUTTON as u32,
        [138, 81, 49, 15],
        IDOK.0 as u16,
        0x80,
        "确定",
    );
    control(
        &mut words,
        WS_TABSTOP.0,
        [193, 81, 49, 15],
        IDCANCEL.0 as u16,
        0x80,
        "取消",
    );
    words
        .chunks(2)
        .map(|pair| pair[0] as u32 | ((pair.get(1).copied().unwrap_or(0) as u32) << 16))
        .collect()
}

pub fn record_hotkey(
    owner: HWND,
    current: Hotkey,
    mut apply: impl FnMut(Hotkey) -> Result<(), String>,
) -> Result<(), String> {
    let template = recorder_template(current);
    let mut state = Recorder {
        pending: None,
        apply: &mut apply,
    };
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)
            .map_err(|error| error.to_string())?
            .into();
        let result = DialogBoxIndirectParamW(
            instance,
            template.as_ptr().cast(),
            owner,
            Some(recorder_proc),
            LPARAM((&mut state as *mut Recorder<'_>) as isize),
        );
        if result == -1 {
            return Err("无法打开快捷键录制窗口。".into());
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn focused_control_records_an_alt_chord_without_text_entry() {
    let template = recorder_template(Hotkey::default());
    let attempted = std::cell::Cell::new(None);
    let mut apply = |key| {
        attempted.set(Some(key));
        Err("测试快捷键被占用。".into())
    };
    let mut state = Recorder {
        pending: None,
        apply: &mut apply,
    };
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let dialog = CreateDialogIndirectParamW(
            instance,
            template.as_ptr().cast(),
            HWND::default(),
            Some(recorder_proc),
            LPARAM((&mut state as *mut Recorder<'_>) as isize),
        )
        .unwrap();
        let button = GetDlgItem(dialog, RECORD_ID).unwrap();
        let ok = GetDlgItem(dialog, IDOK.0).unwrap();
        assert!(!windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(ok).as_bool());

        let chord = MSG {
            hwnd: button,
            message: WM_SYSKEYDOWN,
            wParam: WPARAM(b'S' as usize),
            lParam: LPARAM(ALT_CONTEXT),
            ..Default::default()
        };
        assert!(IsDialogMessageW(dialog, &chord).as_bool());
        assert_eq!(state.pending, Some(Hotkey::default()));
        assert!(windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(ok).as_bool());
        let mut text = [0u16; 32];
        let len = GetDlgItemTextW(dialog, RECORD_ID, &mut text) as usize;
        assert_eq!(String::from_utf16_lossy(&text[..len]), "Alt+S");

        SendMessageW(dialog, WM_COMMAND, WPARAM(IDOK.0 as usize), LPARAM(0));
        assert_eq!(attempted.get(), Some(Hotkey::default()));
        let len = GetDlgItemTextW(dialog, STATUS_ID, &mut text) as usize;
        assert_eq!(String::from_utf16_lossy(&text[..len]), "测试快捷键被占用。");

        SendMessageW(button, WM_SYSKEYDOWN, WPARAM(0x7b), LPARAM(ALT_CONTEXT));
        assert!(state.pending.is_none());
        assert!(!windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(ok).as_bool());
        DestroyWindow(dialog).unwrap();
    }
}
