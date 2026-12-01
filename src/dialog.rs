use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const INPUT_ID: i32 = 100;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub fn show_error(owner: HWND, message: &str) {
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(wide(message).as_ptr()),
            windows::core::w!("HDR 截图"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

struct Prompt {
    output: Option<String>,
    anchor: Option<POINT>,
}

unsafe extern "system" fn prompt_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    match message {
        WM_INITDIALOG => {
            let prompt = &*(lparam.0 as *const Prompt);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lparam.0);
            if let Some(point) = prompt.anchor {
                let mut window = RECT::default();
                let mut monitor = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetWindowRect(hwnd, &mut window).is_ok()
                    && GetMonitorInfoW(
                        MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST),
                        &mut monitor,
                    )
                    .as_bool()
                {
                    let work = monitor.rcWork;
                    let width = window.right - window.left;
                    let height = window.bottom - window.top;
                    let x = point
                        .x
                        .clamp(work.left, (work.right - width).max(work.left));
                    let y = (point.y + 12).clamp(work.top, (work.bottom - height).max(work.top));
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            if let Ok(input) = GetDlgItem(hwnd, INPUT_ID) {
                const EM_SETSEL: u32 = 0x00B1;
                const EM_LIMITTEXT: u32 = 0x00C5;
                SendMessageW(input, EM_LIMITTEXT, WPARAM(250), LPARAM(0));
                SendMessageW(input, EM_SETSEL, WPARAM(0), LPARAM(-1));
            }
            1
        }
        WM_COMMAND if wparam.0 & 0xffff == IDOK.0 as usize => {
            let mut buffer = [0u16; 251];
            let len = GetDlgItemTextW(hwnd, INPUT_ID, &mut buffer) as usize;
            let prompt = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Prompt);
            prompt.output = Some(String::from_utf16_lossy(&buffer[..len]));
            let _ = EndDialog(hwnd, 1);
            1
        }
        WM_CLOSE => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        WM_COMMAND if wparam.0 & 0xffff == IDCANCEL.0 as usize => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}

fn dword(out: &mut Vec<u16>, value: u32) {
    out.extend([value as u16, (value >> 16) as u16]);
}

fn control(out: &mut Vec<u16>, style: u32, bounds: [u16; 4], id: u16, class: u16, text: &str) {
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

pub fn edit_prompt(
    owner: HWND,
    title: &str,
    label: &str,
    initial: &str,
    anchor: Option<POINT>,
) -> Option<String> {
    let mut words = Vec::new();
    dword(
        &mut words,
        (WS_POPUP | WS_CAPTION | WS_SYSMENU).0 | (DS_SETFONT | DS_MODALFRAME | DS_CENTER) as u32,
    );
    dword(&mut words, 0);
    words.extend([4, 0, 0, 234, 77, 0, 0]);
    words.extend(wide(title));
    words.push(9);
    words.extend(wide("Microsoft YaHei UI"));
    control(&mut words, 0, [10, 9, 214, 20], 0xffff, 0x82, label);
    control(
        &mut words,
        (WS_BORDER | WS_TABSTOP).0 | ES_AUTOHSCROLL as u32,
        [10, 31, 214, 14],
        INPUT_ID as u16,
        0x81,
        initial,
    );
    control(
        &mut words,
        WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
        [119, 53, 49, 14],
        IDOK.0 as u16,
        0x80,
        "确定",
    );
    control(
        &mut words,
        WS_TABSTOP.0,
        [175, 53, 49, 14],
        IDCANCEL.0 as u16,
        0x80,
        "取消",
    );
    let template: Vec<u32> = words
        .chunks(2)
        .map(|pair| pair[0] as u32 | ((pair.get(1).copied().unwrap_or(0) as u32) << 16))
        .collect();
    let mut prompt = Prompt {
        output: None,
        anchor,
    };
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        DialogBoxIndirectParamW(
            instance,
            template.as_ptr().cast(),
            owner,
            Some(prompt_proc),
            LPARAM((&mut prompt as *mut Prompt) as isize),
        );
    }
    prompt.output
}
