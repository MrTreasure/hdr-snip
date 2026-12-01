use windows::core::PCWSTR;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, LoadImageW, HICON, IMAGE_ICON, LR_SHARED, SM_CXICON, SM_CXSMICON, SM_CYICON,
    SM_CYSMICON,
};

pub fn load(small: bool) -> HICON {
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return HICON::default();
        };
        let (x, y) = if small {
            (SM_CXSMICON, SM_CYSMICON)
        } else {
            (SM_CXICON, SM_CYICON)
        };
        LoadImageW(
            instance,
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(x),
            GetSystemMetrics(y),
            LR_SHARED,
        )
        .map(|image| HICON(image.0))
        .unwrap_or_default()
    }
}

#[cfg(test)]
#[test]
fn executable_contains_both_icon_sizes() {
    assert!(!load(false).is_invalid());
    assert!(!load(true).is_invalid());
}
