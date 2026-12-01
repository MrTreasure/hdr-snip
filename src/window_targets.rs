use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetDesktopWindow, GetShellWindow, GetWindowLongPtrW, GetWindowRect, IsIconic,
    IsWindowVisible, GWL_EXSTYLE, WS_EX_TRANSPARENT,
};

pub fn snapshot(monitor: RECT) -> Vec<RECT> {
    let mut targets = Targets {
        monitor,
        rects: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(visit_window),
            LPARAM((&mut targets as *mut Targets) as isize),
        );
    }
    targets.rects
}

struct Targets {
    monitor: RECT,
    rects: Vec<RECT>,
}

unsafe extern "system" fn visit_window(hwnd: HWND, data: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool()
        || IsIconic(hwnd).as_bool()
        || hwnd == GetDesktopWindow()
        || hwnd == GetShellWindow()
        || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0
    {
        return true.into();
    }
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        (&mut cloaked as *mut u32).cast(),
        std::mem::size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        return true.into();
    }
    let mut bounds = RECT::default();
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut bounds as *mut RECT).cast(),
        std::mem::size_of::<RECT>() as u32,
    )
    .is_err()
        && GetWindowRect(hwnd, &mut bounds).is_err()
    {
        return true.into();
    }
    let targets = &mut *(data.0 as *mut Targets);
    let m = targets.monitor;
    let r = RECT {
        left: bounds.left.max(m.left) - m.left,
        top: bounds.top.max(m.top) - m.top,
        right: bounds.right.min(m.right) - m.left,
        bottom: bounds.bottom.min(m.bottom) - m.top,
    };
    if r.right - r.left >= 24 && r.bottom - r.top >= 24 {
        targets.rects.push(r);
    }
    true.into()
}
