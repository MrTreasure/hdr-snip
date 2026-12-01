use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePatternBrush, DeleteDC, DeleteObject,
    DrawTextW, GetStockObject, GetTextExtentPoint32W, GetTextMetricsW, SelectObject, SetBkMode,
    SetBrushOrgEx, SetTextColor, UpdateWindow, DT_CALCRECT, DT_EDITCONTROL, DT_NOPREFIX,
    DT_WORDBREAK, HBITMAP, HBRUSH, HDC, HFONT, NULL_BRUSH, SRCCOPY, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    EM_GETLINE, EM_GETLINECOUNT, EM_LIMITTEXT, EM_SETMARGINS, EM_SETRECTNP,
};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmNotifyIME, ImmReleaseContext, CPS_COMPLETE,
    GCS_COMPSTR, NI_COMPOSITIONSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_ESCAPE, VK_RETURN, VK_SHIFT};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetParent, GetWindowTextW, PostMessageW, SendMessageW,
    SetWindowPos, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, SWP_NOACTIVATE, SWP_NOZORDER,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CHAR, WM_IME_COMPOSITION, WM_KEYDOWN, WM_NCDESTROY,
    WM_SETFONT, WS_CHILD,
};
use windows::Win32::UI::WindowsAndMessaging::{EC_LEFTMARGIN, EC_RIGHTMARGIN};

use crate::annotation::{color_ref, text_font, Style};

pub const WM_TEXT_FINISH: u32 = WM_APP + 3;
pub const WM_TEXT_LAYOUT: u32 = WM_APP + 4;
const LIMIT: usize = 1000;

pub struct TextInput {
    pub hwnd: HWND,
    pub origin: POINT,
    pub style: Style,
    pub bounds: RECT,
    selection: RECT,
    click_y: i32,
    line_height: i32,
    font: HFONT,
    brush: HBRUSH,
}

impl TextInput {
    pub fn new(
        parent: HWND,
        click: POINT,
        selection: RECT,
        style: Style,
        background: HBITMAP,
    ) -> windows::core::Result<Self> {
        let font = text_font(style.pixels);
        let line_height = measure(font, |dc| {
            let mut metrics = TEXTMETRICW::default();
            unsafe {
                let _ = GetTextMetricsW(dc, &mut metrics);
            }
            metrics.tmHeight
        })
        .max(style.pixels);
        let minimum_width = (style.pixels + 7).min(selection.right - selection.left);
        let left = click.x.min(selection.right - minimum_width);
        let width = (style.pixels * 2).max(24).min(selection.right - left);
        let height = (line_height + 3).min(selection.bottom - selection.top);
        let origin = POINT {
            x: left,
            y: click.y.min(selection.bottom - height),
        };
        let bounds = RECT {
            left: origin.x,
            top: origin.y,
            right: origin.x + width,
            bottom: origin.y + height,
        };
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32),
                origin.x,
                origin.y,
                width,
                height,
                parent,
                None,
                None,
                None,
            )
        };
        let hwnd = match hwnd {
            Ok(hwnd) => hwnd,
            Err(reason) => {
                unsafe {
                    let _ = DeleteObject(font);
                }
                return Err(reason);
            }
        };
        let entry = Self {
            hwnd,
            origin,
            style,
            bounds,
            selection,
            click_y: click.y,
            line_height,
            font,
            brush: background_brush(background, bounds),
        };
        unsafe {
            if !SetWindowSubclass(hwnd, Some(text_proc), 1, 0).as_bool() {
                return Err(windows::core::Error::from_win32());
            }
            SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
            SendMessageW(hwnd, EM_LIMITTEXT, WPARAM(LIMIT), LPARAM(0));
            SendMessageW(
                hwnd,
                EM_SETMARGINS,
                WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
                LPARAM(0),
            );
        }
        Self::apply_bounds(hwnd, bounds);
        Ok(entry)
    }

    pub fn colors(&self, dc: HDC) -> LRESULT {
        unsafe {
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, color_ref(self.style.color));
            let _ = SetBrushOrgEx(dc, 0, 0, None);
            if self.brush.is_invalid() {
                LRESULT(GetStockObject(NULL_BRUSH).0 as isize)
            } else {
                LRESULT(self.brush.0 as isize)
            }
        }
    }

    pub fn measure_bounds(&self) -> RECT {
        let mut text = [0u16; LIMIT + 1];
        let count = unsafe { GetWindowTextW(self.hwnd, &mut text) }.max(0) as usize;
        let text = &text[..count];
        let max_width = self.selection.right - self.origin.x;
        let max_height = self.selection.bottom - self.selection.top;
        let (width, height) = measure(self.font, |dc| {
            let width = text
                .split(|&c| c == 10)
                .map(|line| {
                    let line = line.strip_suffix(&[13]).unwrap_or(line);
                    let mut size = SIZE::default();
                    if !line.is_empty() {
                        unsafe {
                            let _ = GetTextExtentPoint32W(dc, line, &mut size);
                        }
                    }
                    size.cx
                })
                .max()
                .unwrap_or(0);

            // Leave room for the caret and for IME preedit text, without moving the anchor.
            let preedit = unsafe { composition_width(self.hwnd, dc) };
            let width = (width + preedit + 7)
                .max(self.style.pixels * 2)
                .max(24)
                .min(max_width);
            let mut wrapping = RECT {
                left: 0,
                top: 0,
                right: (width - 4).max(1),
                bottom: 0,
            };
            let mut sample = text.to_vec();
            if sample.last() == Some(&10) {
                sample.push(b' ' as u16);
            }
            let wrapped_height = if sample.is_empty() {
                0
            } else {
                unsafe {
                    DrawTextW(
                        dc,
                        &mut sample,
                        &mut wrapping,
                        DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL,
                    )
                }
            };
            (
                width,
                (wrapped_height.max(self.line_height) + 3).min(max_height),
            )
        });
        let top = self.click_y.min(self.selection.bottom - height);
        RECT {
            left: self.origin.x,
            top,
            right: self.origin.x + width.max(1),
            bottom: top + height.max(1),
        }
    }

    pub fn prepare_bounds(&mut self, bounds: RECT, background: HBITMAP) {
        let brush = background_brush(background, bounds);
        unsafe {
            let _ = DeleteObject(self.brush);
        }
        self.brush = brush;
        self.bounds = bounds;
        self.origin.y = bounds.top;
    }

    pub fn apply_bounds(hwnd: HWND, bounds: RECT) {
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                bounds.left,
                bounds.top,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let rect = RECT {
                left: 0,
                top: 0,
                right: (width - 4).max(1),
                bottom: height,
            };
            SendMessageW(
                hwnd,
                EM_SETRECTNP,
                WPARAM(0),
                LPARAM((&rect as *const RECT) as isize),
            );
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, true);
            let _ = UpdateWindow(hwnd);
        }
    }

    pub fn complete_composition(hwnd: HWND) {
        unsafe {
            let context = ImmGetContext(hwnd);
            if !context.0.is_null() {
                let _ = ImmNotifyIME(context, NI_COMPOSITIONSTR, CPS_COMPLETE, 0);
                let _ = ImmReleaseContext(hwnd, context);
            }
        }
    }

    pub fn contents(&self) -> String {
        // Read visual lines so the screenshot keeps the editor's wrapping.
        unsafe {
            let count = SendMessageW(self.hwnd, EM_GETLINECOUNT, WPARAM(0), LPARAM(0))
                .0
                .max(0) as usize;
            let mut buffer = [0u16; LIMIT + 1];
            let mut output = String::new();
            for line in 0..count {
                if line != 0 {
                    output.push_str("\r\n");
                }
                buffer[0] = LIMIT as u16;
                let count = SendMessageW(
                    self.hwnd,
                    EM_GETLINE,
                    WPARAM(line),
                    LPARAM(buffer.as_mut_ptr() as isize),
                )
                .0
                .max(0) as usize;
                output.push_str(&String::from_utf16_lossy(&buffer[..count.min(LIMIT)]));
            }
            output
        }
    }
}

fn measure<T>(font: HFONT, read: impl FnOnce(HDC) -> T) -> T {
    unsafe {
        let dc = CreateCompatibleDC(HDC::default());
        let previous = SelectObject(dc, font);
        let value = read(dc);
        SelectObject(dc, previous);
        let _ = DeleteDC(dc);
        value
    }
}

fn background_brush(background: HBITMAP, bounds: RECT) -> HBRUSH {
    if background.is_invalid() {
        return HBRUSH::default();
    }
    unsafe {
        let src = CreateCompatibleDC(HDC::default());
        let dst = CreateCompatibleDC(HDC::default());
        let old_src = SelectObject(src, background);
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        let tile = CreateCompatibleBitmap(src, width, height);
        let old_dst = SelectObject(dst, tile);
        let result = BitBlt(
            dst,
            0,
            0,
            width,
            height,
            src,
            bounds.left,
            bounds.top,
            SRCCOPY,
        );
        SelectObject(dst, old_dst);
        SelectObject(src, old_src);
        let brush = if result.is_ok() {
            CreatePatternBrush(tile)
        } else {
            HBRUSH::default()
        };
        let _ = DeleteObject(tile);
        let _ = DeleteDC(dst);
        let _ = DeleteDC(src);
        brush
    }
}

unsafe fn composition_width(hwnd: HWND, dc: HDC) -> i32 {
    let context = ImmGetContext(hwnd);
    if context.0.is_null() {
        return 0;
    }
    let mut text = [0u16; 128];
    let bytes = ImmGetCompositionStringW(
        context,
        GCS_COMPSTR,
        Some(text.as_mut_ptr().cast()),
        (text.len() * 2) as u32,
    );
    let _ = ImmReleaseContext(hwnd, context);
    let mut size = SIZE::default();
    if bytes > 0 {
        let count = (bytes as usize / 2).min(text.len());
        let _ = GetTextExtentPoint32W(dc, &text[..count], &mut size);
    }
    size.cx
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowTextW, WS_OVERLAPPED};

    #[test]
    fn editor_grows_at_anchor_wraps_inside_selection_and_can_shrink() {
        let selection = RECT {
            left: 10,
            top: 10,
            right: 600,
            bottom: 280,
        };
        unsafe {
            let owner = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_OVERLAPPED,
                0,
                0,
                600,
                280,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let style = crate::annotation::Editor::default().text_style(1.0);
            let mut input = TextInput::new(
                owner,
                POINT { x: 30, y: 40 },
                selection,
                style,
                HBITMAP::default(),
            )
            .unwrap();
            let empty = input.bounds;
            assert_eq!((empty.left, empty.top), (30, 40));
            assert!(empty.right - empty.left < 60 && empty.bottom - empty.top < 40);
            SetWindowTextW(input.hwnd, w!("战雷 & HDR\r\n第二行")).unwrap();
            let grown = input.measure_bounds();
            assert_eq!((grown.left, grown.top), (empty.left, empty.top));
            assert!(grown.right > empty.right && grown.bottom > empty.bottom);
            input.prepare_bounds(grown, HBITMAP::default());
            TextInput::apply_bounds(input.hwnd, grown);
            assert_eq!(input.contents(), "战雷 & HDR\r\n第二行");
            SetWindowTextW(input.hwnd, w!("")).unwrap();
            assert_eq!(input.measure_bounds(), empty);
            drop(input);

            let corner = TextInput::new(
                owner,
                POINT { x: 597, y: 277 },
                selection,
                style,
                HBITMAP::default(),
            )
            .unwrap();
            SetWindowTextW(corner.hwnd, w!("会在边界内换行的文字")).unwrap();
            let fit = corner.measure_bounds();
            assert_eq!((fit.right, fit.bottom), (selection.right, selection.bottom));
            drop(corner);
            DestroyWindow(owner).unwrap();
        }
    }
}

impl Drop for TextInput {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = DeleteObject(self.font);
            let _ = DeleteObject(self.brush);
        }
    }
}

unsafe fn composing(hwnd: HWND) -> bool {
    let context = ImmGetContext(hwnd);
    if context.0.is_null() {
        return false;
    }
    let active = ImmGetCompositionStringW(context, GCS_COMPSTR, None, 0) > 0;
    let _ = ImmReleaseContext(hwnd, context);
    active
}

unsafe extern "system" fn text_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
    let enter = wparam.0 == VK_RETURN.0 as usize && !shift;
    let escape = wparam.0 == VK_ESCAPE.0 as usize;
    match msg {
        WM_KEYDOWN if (enter || escape) && !composing(hwnd) => {
            if let Ok(parent) = GetParent(hwnd) {
                let _ = PostMessageW(
                    parent,
                    WM_TEXT_FINISH,
                    WPARAM(usize::from(enter)),
                    LPARAM(hwnd.0 as isize),
                );
            }
            return LRESULT(0);
        }
        WM_CHAR if (enter || escape) && !composing(hwnd) => return LRESULT(0),
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(text_proc), id);
        }
        _ => {}
    }
    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
    if msg == WM_IME_COMPOSITION {
        if let Ok(parent) = GetParent(hwnd) {
            let _ = PostMessageW(parent, WM_TEXT_LAYOUT, WPARAM(0), LPARAM(hwnd.0 as isize));
        }
    }
    result
}
