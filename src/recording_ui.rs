use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::dialog::{control, dword, show_error, wide};
use crate::recording::{self, Control, Format, Options, Output, FRAME_RATES, LENGTHS, LIMITS};

const FORMAT: i32 = 101;
const DURATION: i32 = 102;
const FPS: i32 = 103;
const LIMIT: i32 = 104;
const STATUS: i32 = 110;
const RECORD_TIMER: usize = 1;

fn template(
    title: &str,
    size: [u16; 2],
    count: u16,
    build: impl FnOnce(&mut Vec<u16>),
) -> Vec<u32> {
    let mut words = Vec::new();
    dword(
        &mut words,
        (WS_POPUP | WS_CAPTION | WS_SYSMENU).0 | (DS_SETFONT | DS_MODALFRAME | DS_CENTER) as u32,
    );
    dword(&mut words, 0);
    words.extend([count, 0, 0, size[0], size[1], 0, 0]);
    words.extend(wide(title));
    words.push(9);
    words.extend(wide("Microsoft YaHei UI"));
    build(&mut words);
    words
        .chunks(2)
        .map(|pair| pair[0] as u32 | ((pair.get(1).copied().unwrap_or(0) as u32) << 16))
        .collect()
}

fn label(words: &mut Vec<u16>, bounds: [u16; 4], id: u16, text: &str) {
    control(words, 0, bounds, id, 0x82, text);
}

fn buttons(words: &mut Vec<u16>, y: u16, accept: &str) {
    control(
        words,
        WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
        [99, y, 62, 18],
        IDOK.0 as u16,
        0x80,
        accept,
    );
    control(
        words,
        WS_TABSTOP.0,
        [168, y, 54, 18],
        IDCANCEL.0 as u16,
        0x80,
        "取消",
    );
}

unsafe fn run_dialog<T>(owner: HWND, template: &[u32], callback: DLGPROC, state: &mut T) -> bool {
    let Ok(instance) = GetModuleHandleW(None) else {
        return false;
    };
    let instance: HINSTANCE = instance.into();
    DialogBoxIndirectParamW(
        instance,
        template.as_ptr().cast(),
        owner,
        callback,
        LPARAM((state as *mut T) as isize),
    ) != -1
}

unsafe fn set_label(hwnd: HWND, id: i32, value: &str) {
    let _ = SetDlgItemTextW(hwnd, id, PCWSTR(wide(value).as_ptr()));
}

struct Settings {
    current: Options,
}

unsafe fn fill(hwnd: HWND, id: i32, values: &[&str], selection: usize) {
    if let Ok(combo) = GetDlgItem(hwnd, id) {
        for value in values {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(value).as_ptr() as isize),
            );
        }
        SendMessageW(combo, CB_SETCURSEL, WPARAM(selection), LPARAM(0));
    }
}

unsafe fn choice(hwnd: HWND, id: i32) -> usize {
    GetDlgItem(hwnd, id)
        .map(|combo| {
            SendMessageW(combo, CB_GETCURSEL, WPARAM(0), LPARAM(0))
                .0
                .max(0) as usize
        })
        .unwrap_or_default()
}

unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp.0);
            let current = (*(lp.0 as *const Settings)).current;
            fill(
                hwnd,
                FORMAT,
                &["WebP", "AVIF"],
                usize::from(current.format == Format::Avif),
            );
            fill(
                hwnd,
                DURATION,
                &["8 秒", "15 秒", "30 秒", "60 秒"],
                LENGTHS
                    .iter()
                    .position(|v| *v == current.seconds)
                    .unwrap_or(0),
            );
            fill(
                hwnd,
                FPS,
                &["8 FPS", "10 FPS", "15 FPS"],
                FRAME_RATES
                    .iter()
                    .position(|v| *v == current.fps)
                    .unwrap_or(1),
            );
            fill(
                hwnd,
                LIMIT,
                &["画质优先", "最多 5 MB", "最多 8 MB", "最多 15 MB"],
                LIMITS.iter().position(|v| *v == current.mb).unwrap_or(0),
            );
            1
        }
        WM_COMMAND if wp.0 & 0xffff == IDOK.0 as usize => {
            let current = Options {
                format: if choice(hwnd, FORMAT) == 1 {
                    Format::Avif
                } else {
                    Format::Webp
                },
                seconds: LENGTHS[choice(hwnd, DURATION)],
                fps: FRAME_RATES[choice(hwnd, FPS)],
                mb: LIMITS[choice(hwnd, LIMIT)],
            };
            match current.save() {
                Ok(()) => {
                    let _ = EndDialog(hwnd, 1);
                }
                Err(error) => set_label(hwnd, STATUS, &format!("无法保存设置：{error}")),
            }
            1
        }
        WM_CLOSE => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        WM_COMMAND if wp.0 & 0xffff == IDCANCEL.0 as usize => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}

pub fn configure(owner: HWND) {
    let form = template("动图录制设置", [232, 155], 11, |words| {
        for (index, (name, id)) in [
            ("输出格式", FORMAT),
            ("最长时长", DURATION),
            ("帧率", FPS),
            ("压缩策略", LIMIT),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 10 + index as u16 * 22;
            label(words, [10, y + 3, 65, 13], 0xffff, name);
            control(
                words,
                (WS_TABSTOP | WS_VSCROLL).0 | CBS_DROPDOWNLIST as u32,
                [80, y, 142, 68],
                id as u16,
                0x85,
                "",
            );
        }
        label(
            words,
            [10, 100, 212, 21],
            STATUS as u16,
            "输出上限为 1920 × 1080。小区域保留原尺寸。",
        );
        buttons(words, 127, "保存设置");
    });
    let mut state = Settings {
        current: Options::load(),
    };
    if !unsafe { run_dialog(owner, &form, Some(settings_proc), &mut state) } {
        show_error(owner, "无法打开动图录制设置。");
    }
}

struct Progress {
    area: RECT,
    encoder: PathBuf,
    options: Options,
    control: Arc<Control>,
    started: Instant,
    result: Option<mpsc::Receiver<Result<Option<Output>, String>>>,
    output: Option<Result<Option<Output>, String>>,
}

unsafe extern "system" fn progress_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp.0);
        let state = &mut *(lp.0 as *mut Progress);
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_err() {
            state.output = Some(Err("Windows 无法排除录制控制栏，未开始录制。".into()));
            let _ = EndDialog(hwnd, 0);
            return 1;
        }
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut bounds = RECT::default();
        let location = MonitorFromRect(&state.area, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(location, &mut monitor).as_bool()
            && GetWindowRect(hwnd, &mut bounds).is_ok()
        {
            let width = bounds.right - bounds.left;
            let work = monitor.rcWork;
            let x = (work.right - width - 16).max(work.left);
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, work.top + 16, 0, 0, SWP_NOSIZE);
        } else {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
        let (sender, receiver) = mpsc::channel();
        let area = state.area;
        let encoder = state.encoder.clone();
        let opts = state.options;
        let control = Arc::clone(&state.control);
        match std::thread::Builder::new().spawn(move || {
            let _ = sender.send(recording::record(area, &encoder, opts, &control));
        }) {
            Ok(_) => state.result = Some(receiver),
            Err(error) => {
                state.output = Some(Err(format!("无法启动动图录制：{error}")));
                let _ = EndDialog(hwnd, 0);
                return 1;
            }
        }
        SetTimer(hwnd, RECORD_TIMER, 150, None);
        return 1;
    }
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Progress;
    if state.is_null() {
        return 0;
    }
    match msg {
        WM_TIMER if wp.0 == RECORD_TIMER => {
            let state = &mut *state;
            if let Some(receiver) = &state.result {
                match receiver.try_recv() {
                    Ok(output) => state.output = Some(output),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        state.output = Some(Err("录制工作线程提前结束。".into()))
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            if state.output.is_some() {
                let _ = KillTimer(hwnd, RECORD_TIMER);
                let _ = EndDialog(hwnd, 1);
            } else {
                let status = if state.control.cancelled() {
                    "正在取消…".to_owned()
                } else if state.control.encoding() {
                    if let Ok(ok) = GetDlgItem(hwnd, IDOK.0) {
                        let _ = EnableWindow(ok, false);
                    }
                    "正在编码动图…".into()
                } else {
                    format!(
                        "录制中 · {:.1} / {} 秒 · {}",
                        state
                            .started
                            .elapsed()
                            .as_secs_f32()
                            .min(state.options.seconds as f32),
                        state.options.seconds,
                        state.options.format.extension().to_ascii_uppercase()
                    )
                };
                set_label(hwnd, STATUS, &status);
            }
            1
        }
        WM_COMMAND if wp.0 & 0xffff == IDOK.0 as usize => {
            (*state).control.stop();
            if let Ok(ok) = GetDlgItem(hwnd, IDOK.0) {
                let _ = EnableWindow(ok, false);
            }
            1
        }
        WM_CLOSE => {
            (*state).control.cancel();
            1
        }
        WM_COMMAND if wp.0 & 0xffff == IDCANCEL.0 as usize => {
            (*state).control.cancel();
            1
        }
        _ => 0,
    }
}

pub fn record(area: RECT, encoder: PathBuf, options: Options) {
    let form = template("录制动图", [232, 66], 3, |words| {
        label(words, [10, 10, 212, 15], STATUS as u16, "正在准备录制…");
        buttons(words, 36, "结束录制");
    });
    let mut state = Progress {
        area,
        encoder,
        options,
        control: Arc::new(Control::default()),
        started: Instant::now(),
        result: None,
        output: None,
    };
    let owner = HWND::default();
    let shown = unsafe { run_dialog(owner, &form, Some(progress_proc), &mut state) };
    if !shown {
        state.control.cancel();
        show_error(owner, "无法打开录制控制窗口。");
        return;
    }
    match state.output {
        Some(Ok(Some(output))) => {
            let extension = options.format.extension();
            while let Some(path) = crate::clipboard::prompt_save_image(owner, extension) {
                if !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
                {
                    show_error(owner, &format!("文件名必须以 .{extension} 结尾。"));
                } else if let Err(error) = output.save(&path) {
                    show_error(owner, &format!("保存动图失败：{error}"));
                } else {
                    break;
                }
            }
        }
        Some(Err(reason)) => show_error(owner, &reason),
        _ => {}
    }
}
