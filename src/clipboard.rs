use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::ptr::copy_nonoverlapping;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND, RECT, SYSTEMTIME};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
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
        let mut png = Vec::new();
        write_png(&mut png, self.width, self.height, &self.rgba())?;
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: self.width as i32,
            biHeight: self.height as i32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: self.bgra.len() as u32,
            ..Default::default()
        };
        let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
        unsafe {
            OpenClipboard(owner).map_err(|_| "无法打开剪贴板，请重试。".to_string())?;
            let result = (|| {
                EmptyClipboard().map_err(|_| "无法清空剪贴板，请重试。".to_string())?;
                let dib = set_clipboard_data(CF_DIB, header_size + self.bgra.len(), |ptr| {
                    copy_nonoverlapping(&header as *const _ as *const u8, ptr, header_size);
                    let row_bytes = self.width as usize * 4;
                    for (y, row) in self.bgra.chunks_exact(row_bytes).rev().enumerate() {
                        copy_nonoverlapping(
                            row.as_ptr(),
                            ptr.add(header_size + y * row_bytes),
                            row_bytes,
                        );
                    }
                });
                let format = RegisterClipboardFormatW(windows::core::w!("PNG"));
                let png_ok = format != 0
                    && set_clipboard_data(format, png.len(), |ptr| {
                        copy_nonoverlapping(png.as_ptr(), ptr, png.len());
                    });
                if dib || png_ok {
                    Ok(())
                } else {
                    Err("未能将截图写入剪贴板。".into())
                }
            })();
            let _ = CloseClipboard();
            result
        }
    }
}

unsafe fn set_clipboard_data(format: u32, len: usize, copy: impl FnOnce(*mut u8)) -> bool {
    let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, len) else {
        return false;
    };
    let ptr = GlobalLock(memory) as *mut u8;
    if !ptr.is_null() {
        copy(ptr);
        let _ = GlobalUnlock(memory);
        if SetClipboardData(format, HANDLE(memory.0)).is_ok() {
            return true;
        }
    }
    let _ = GlobalFree(memory);
    false
}

pub fn save_crop_png(screen: &CapturedScreen, rect: RECT, path: &Path) -> Result<(), String> {
    Crop::from_screen(screen, rect).save(path)
}

pub fn prompt_save_png_dialog(owner: HWND) -> Option<PathBuf> {
    let default_name = unsafe {
        let st: SYSTEMTIME = GetLocalTime();
        format!(
            "截图_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.png",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    };

    let mut file_buf = vec![0u16; 1024];
    for (dst, src) in file_buf.iter_mut().zip(default_name.encode_utf16()) {
        *dst = src;
    }

    let filter: Vec<u16> = "PNG 图片 (*.png)\0*.png\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext: Vec<u16> = "png\0".encode_utf16().collect();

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
        lpstrTitle: windows::core::w!("保存截图"),
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT,
        ..Default::default()
    };

    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let len = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])));
        }
    }
    None
}
