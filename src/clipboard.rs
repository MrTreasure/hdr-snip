use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::ptr::copy_nonoverlapping;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, RECT, SYSTEMTIME};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_EXPLORER, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};

use crate::capture::CapturedScreen;

const CF_DIB: u32 = 8;

fn write_png(
    output: impl std::io::Write,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let mut encoder = png::Encoder::new(output, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())
}

pub struct Crop {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Crop {
    pub fn from_screen(screen: &CapturedScreen, rect: RECT) -> Self {
        let (width, height, bgra) = screen.crop_bgra(rect);
        Self {
            width,
            height,
            bgra,
        }
    }

    fn rgba(&self) -> Vec<u8> {
        self.bgra
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0], 255])
            .collect()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let file = File::create(path).map_err(|e| e.to_string())?;
        write_png(BufWriter::new(file), self.width, self.height, &self.rgba())
    }

    pub fn copy(&self, owner: HWND) -> Result<(), String> {
        ClipboardBitmap::from_bgra(
            &self.bgra,
            self.width,
            RECT {
                left: 0,
                top: 0,
                right: self.width as i32,
                bottom: self.height as i32,
            },
        )?
        .publish(owner)
    }
}

pub struct ClipboardBitmap(HGLOBAL);

impl ClipboardBitmap {
    /// Pack the selected rows into the one bitmap that Windows will own.
    pub fn from_bgra(pixels: &[u8], frame_width: u32, rect: RECT) -> Result<Self, String> {
        let stride = frame_width as usize * 4;
        if stride == 0
            || pixels.len() % stride != 0
            || rect.left < 0
            || rect.top < 0
            || rect.left >= rect.right
            || rect.top >= rect.bottom
            || rect.right as u32 > frame_width
            || rect.bottom as usize > pixels.len() / stride
        {
            return Err("截图选区无效。".into());
        }
        let row_bytes = (rect.right - rect.left) as usize * 4;
        let image_len = row_bytes * (rect.bottom - rect.top) as usize;
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: rect.right - rect.left,
            biHeight: rect.bottom - rect.top,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: image_len as u32,
            ..Default::default()
        };
        let header_size = std::mem::size_of_val(&header);
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, header_size + image_len)
                .map_err(|_| "无法为剪贴板分配截图内存。".to_string())?;
            let bitmap = Self(memory);
            let ptr = GlobalLock(memory).cast::<u8>();
            if ptr.is_null() {
                return Err("无法访问剪贴板截图内存。".into());
            }
            std::ptr::write_unaligned(ptr.cast::<BITMAPINFOHEADER>(), header);
            let left = rect.left as usize * 4;
            for (row, y) in (rect.top as usize..rect.bottom as usize).rev().enumerate() {
                let source = y * stride + left;
                let target = std::slice::from_raw_parts_mut(
                    ptr.add(header_size + row * row_bytes),
                    row_bytes,
                );
                copy_nonoverlapping(pixels.as_ptr().add(source), target.as_mut_ptr(), row_bytes);
                // GDI can clear alpha when drawing marks, but the screenshot is opaque.
                for pixel in target.chunks_exact_mut(4) {
                    pixel[3] = 255;
                }
            }
            let _ = GlobalUnlock(memory);
            Ok(bitmap)
        }
    }

    pub fn publish(mut self, owner: HWND) -> Result<(), String> {
        unsafe {
            OpenClipboard(owner).map_err(|_| "无法打开剪贴板，请重试。".to_string())?;
            let result = EmptyClipboard()
                .map_err(|_| "无法清空剪贴板，请重试。".to_string())
                .and_then(|_| {
                    SetClipboardData(CF_DIB, HANDLE(self.0 .0))
                        .map_err(|_| "未能将截图写入剪贴板。".to_string())
                });
            if result.is_ok() {
                self.0 = HGLOBAL::default();
            }
            let _ = CloseClipboard();
            result.map(|_| ())
        }
    }
}

impl Drop for ClipboardBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = GlobalFree(self.0);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn packs_only_the_selected_rows_in_windows_bitmap_order() {
    let frame = [
        1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 11, 12, 13, 0, 14, 15, 16, 0, 17, 18, 19, 0,
    ];
    let packed = ClipboardBitmap::from_bgra(
        &frame,
        3,
        RECT {
            left: 1,
            top: 0,
            right: 3,
            bottom: 2,
        },
    )
    .unwrap();
    unsafe {
        let ptr = GlobalLock(packed.0).cast::<BITMAPINFOHEADER>();
        assert!(!ptr.is_null());
        let header = ptr.read_unaligned();
        let (width, height, depth) = (header.biWidth, header.biHeight, header.biBitCount);
        assert_eq!((width, height, depth), (2, 2, 32));
        assert_eq!(
            std::slice::from_raw_parts(ptr.add(1).cast::<u8>(), 16),
            &[14, 15, 16, 255, 17, 18, 19, 255, 4, 5, 6, 255, 7, 8, 9, 255],
        );
        let _ = GlobalUnlock(packed.0);
    }
}

pub fn save_crop_png(screen: &CapturedScreen, rect: RECT, path: &Path) -> Result<(), String> {
    Crop::from_screen(screen, rect).save(path)
}

pub fn prompt_save_png_dialog(owner: HWND) -> Option<PathBuf> {
    prompt_save_image(owner, "png")
}

pub fn prompt_save_image(owner: HWND, extension: &str) -> Option<PathBuf> {
    let kind = if extension == "png" {
        "截图"
    } else {
        "动图"
    };
    let default_name = unsafe {
        let st: SYSTEMTIME = GetLocalTime();
        format!(
            "{kind}_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.{extension}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    };

    let mut file_buf = vec![0u16; 1024];
    for (dst, src) in file_buf.iter_mut().zip(default_name.encode_utf16()) {
        *dst = src;
    }

    let filter: Vec<u16> = format!(
        "{} 图片 (*.{extension})\0*.{extension}\0\0",
        extension.to_ascii_uppercase()
    )
    .encode_utf16()
    .collect();
    let def_ext = crate::dialog::wide(extension);
    let title = crate::dialog::wide(&format!("保存{kind}"));

    let init_dir: Option<Vec<u16>> = std::env::var_os("USERPROFILE").map(|p| {
        let mut pb = PathBuf::from(p);
        pb.push("Pictures");
        let screenshots = pb.join("Screenshots");
        if screenshots.is_dir() {
            pb = screenshots;
        }
        let s = pb.to_string_lossy();
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    });

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrInitialDir: init_dir
            .as_ref()
            .map(|v| PCWSTR(v.as_ptr()))
            .unwrap_or(PCWSTR::null()),
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT,
        ..Default::default()
    };

    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let len = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            let path = PathBuf::from(String::from_utf16_lossy(&file_buf[..len]));
            return Some(path);
        }
    }
    None
}
