use std::sync::OnceLock;
use std::time::{Duration, Instant};

use half::f16;
use windows::core::{Interface, Result, Type};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
    IDirect3D11CaptureFramePoolStatics2,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{BOOL, E_INVALIDARG, LPARAM, POINT, RECT, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, HDC, HMONITOR, MONITORINFOEXW,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::dib::Dib;

const LUT_MAX: usize = 16384;

fn linear_to_srgb_lut() -> &'static [u8; LUT_MAX + 1] {
    static LUT: OnceLock<[u8; LUT_MAX + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0u8; LUT_MAX + 1];
        for (i, slot) in table.iter_mut().enumerate() {
            let x = (i as f32) / (LUT_MAX as f32);
            let srgb = if x <= 0.0031308 {
                x * 12.92
            } else {
                1.055 * x.powf(1.0 / 2.4) - 0.055
            };
            *slot = (srgb * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        table
    })
}

#[derive(Debug, Clone)]
pub struct DisplayHdrInfo {
    #[allow(dead_code)]
    pub hdr_supported: bool,
    pub hdr_enabled: bool,
    pub sdr_white_mult: f32,
    pub sdr_white_nits: f32,
    #[allow(dead_code)]
    pub device_name: String,
}

impl Default for DisplayHdrInfo {
    fn default() -> Self {
        Self {
            hdr_supported: false,
            hdr_enabled: false,
            sdr_white_mult: 1.0,
            sdr_white_nits: 80.0,
            device_name: String::new(),
        }
    }
}

pub struct CapturedScreen {
    pub width: u32,
    pub height: u32,
    pub monitor_rect: RECT,

    pub bgra: Dib,
    pub hdr_info: DisplayHdrInfo,
    pub capture_ms: f64,
}

impl CapturedScreen {
    pub fn crop_bgra(&self, rect: RECT) -> (u32, u32, Vec<u8>) {
        let x0 = rect.left.clamp(0, self.width as i32) as u32;
        let y0 = rect.top.clamp(0, self.height as i32) as u32;
        let x1 = rect.right.clamp(0, self.width as i32) as u32;
        let y1 = rect.bottom.clamp(0, self.height as i32) as u32;
        let cw = x1.saturating_sub(x0).max(1);
        let ch = y1.saturating_sub(y0).max(1);
        let mut out = Vec::with_capacity((cw * ch * 4) as usize);
        let stride = (self.width * 4) as usize;
        for y in y0..(y0 + ch) {
            let row_start = (y as usize) * stride + (x0 as usize) * 4;
            out.extend_from_slice(&self.bgra.pixels()[row_start..row_start + (cw as usize) * 4]);
        }
        (cw, ch, out)
    }
}

fn monitor_info_for_handle(hmon: HMONITOR) -> (RECT, String) {
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
            let len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..len]);
            return (info.monitorInfo.rcMonitor, name);
        }
    }
    (
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        String::new(),
    )
}

pub fn target_monitor_under_cursor() -> (HMONITOR, RECT, String) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        if !hmon.is_invalid() {
            let (rect, name) = monitor_info_for_handle(hmon);
            return (hmon, rect, name);
        }

        let mut first: Option<HMONITOR> = None;
        unsafe extern "system" fn cb(hm: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
            let slot = &mut *(data.0 as *mut Option<HMONITOR>);
            if slot.is_none() {
                *slot = Some(hm);
            }
            BOOL(0)
        }
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(cb),
            LPARAM(&mut first as *mut _ as isize),
        );
        let hm = first.unwrap_or_default();
        let (rect, name) = monitor_info_for_handle(hm);
        (hm, rect, name)
    }
}

pub fn query_display_hdr_info(target_device: &str) -> DisplayHdrInfo {
    unsafe {
        let mut num_paths = 0u32;
        let mut num_modes = 0u32;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
            .is_err()
            || num_paths == 0
        {
            return DisplayHdrInfo::default();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes.max(1) as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut num_paths,
            paths.as_mut_ptr(),
            &mut num_modes,
            modes.as_mut_ptr(),
            None,
        )
        .is_err()
        {
            return DisplayHdrInfo::default();
        }

        let mut fallback: Option<DisplayHdrInfo> = None;
        for path in &paths[..num_paths as usize] {
            let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            let gdi_name = if DisplayConfigGetDeviceInfo(&mut src_name.header) == 0 {
                let len = src_name
                    .viewGdiDeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(src_name.viewGdiDeviceName.len());
                String::from_utf16_lossy(&src_name.viewGdiDeviceName[..len])
            } else {
                String::new()
            };

            let mut adv = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                    size: std::mem::size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            let adv_ok = DisplayConfigGetDeviceInfo(&mut adv.header) == 0;

            let mut sdr = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            let sdr_ok = DisplayConfigGetDeviceInfo(&mut sdr.header) == 0;

            let val = if adv_ok { adv.Anonymous.value } else { 0 };
            let hdr_supported = (val & 1) != 0;
            let hdr_enabled = (val & 2) != 0;
            let mult = if sdr_ok && sdr.SDRWhiteLevel > 0 {
                (sdr.SDRWhiteLevel as f32 / 1000.0).max(0.5)
            } else {
                1.0
            };
            let info = DisplayHdrInfo {
                hdr_supported,
                hdr_enabled,
                sdr_white_mult: mult,
                sdr_white_nits: (mult * 80.0).max(40.0),
                device_name: gdi_name.clone(),
            };
            if !target_device.is_empty() && gdi_name.eq_ignore_ascii_case(target_device) {
                return info;
            }
            if fallback.is_none() {
                fallback = Some(info);
            }
        }
        fallback.unwrap_or_default()
    }
}

struct CaptureApartment(bool);

impl CaptureApartment {
    fn enter() -> Result<Self> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self(true)),
            // A caller can already have an apartment with a different threading model.
            Err(error) if error.code() == RPC_E_CHANGED_MODE => Ok(Self(false)),
            Err(error) => Err(error),
        }
    }
}

impl Drop for CaptureApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { RoUninitialize() };
        }
    }
}

pub fn keep_runtime_for_worker() -> Result<()> {
    // The last MTA can unload Windows Graphics Capture while its free-threaded
    // callbacks are returning. Keep one initialization until the short-lived
    // worker exits. The tray never calls this function.
    std::mem::forget(CaptureApartment::enter()?);
    Ok(())
}

fn create_frame_pool(
    device: &IDirect3DDevice,
    format: DirectXPixelFormat,
    size: SizeInt32,
) -> Result<Direct3D11CaptureFramePool> {
    // The generated static method caches this factory for the whole process.
    // Windows can unload its implementation when our capture apartment closes.
    let factory =
        windows::core::factory::<Direct3D11CaptureFramePool, IDirect3D11CaptureFramePoolStatics2>(
        )?;
    let mut pool = std::ptr::null_mut();
    unsafe {
        (factory.vtable().CreateFreeThreaded)(
            factory.as_raw(),
            device.as_raw(),
            format,
            2,
            size,
            &mut pool,
        )
        .ok()?;
        Direct3D11CaptureFramePool::from_abi(pool)
    }
}

pub struct MonitorFrames {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<ID3D11Texture2D>,
    region: RECT,
    hdr: DisplayHdrInfo,
    _apartment: CaptureApartment,
}

impl MonitorFrames {
    pub fn for_selection(selection: RECT) -> Result<Self> {
        let center = POINT {
            x: selection.left + (selection.right - selection.left) / 2,
            y: selection.top + (selection.bottom - selection.top) / 2,
        };
        let monitor = unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTOPRIMARY) };
        let (bounds, device) = monitor_info_for_handle(monitor);
        let region = RECT {
            left: selection.left - bounds.left,
            top: selection.top - bounds.top,
            right: selection.right - bounds.left,
            bottom: selection.bottom - bounds.top,
        };
        Self::open(monitor, query_display_hdr_info(&device), Some(region))
    }

    fn open(hmon: HMONITOR, hdr_info: DisplayHdrInfo, chosen: Option<RECT>) -> Result<Self> {
        let apartment = CaptureApartment::enter()?;

        let mut d3d_dev: Option<ID3D11Device> = None;
        let mut d3d_ctx: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_dev),
                None,
                Some(&mut d3d_ctx),
            )?;
        }
        let d3d_dev = d3d_dev.unwrap();
        let d3d_ctx = d3d_ctx.unwrap();
        let dxgi_dev: IDXGIDevice = d3d_dev.cast()?;
        let winrt_dev: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev)?.cast()? };

        let interop: IGraphicsCaptureItemInterop =
            windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(hmon)? };
        let size = item.Size()?;

        let pixel_format = if hdr_info.hdr_enabled {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };

        let pool = create_frame_pool(&winrt_dev, pixel_format, size)?;
        let region = chosen.unwrap_or(RECT {
            left: 0,
            top: 0,
            right: size.Width,
            bottom: size.Height,
        });
        if region.left < 0
            || region.top < 0
            || region.right > size.Width
            || region.bottom > size.Height
            || region.right <= region.left
            || region.bottom <= region.top
        {
            return Err(E_INVALIDARG.into());
        }
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(false);
        session.StartCapture()?;

        Ok(Self {
            session,
            pool,
            device: d3d_dev,
            context: d3d_ctx,
            staging: None,
            region,
            hdr: hdr_info,
            _apartment: apartment,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (
            (self.region.right - self.region.left) as u32,
            (self.region.bottom - self.region.top) as u32,
        )
    }

    pub fn read(&mut self, bgra: &mut [u8]) -> Result<bool> {
        let Ok(frame) = self.pool.TryGetNextFrame() else {
            return Ok(false);
        };
        let result = (|| {
            let size = frame.ContentSize()?;
            if self.region.right > size.Width || self.region.bottom > size.Height {
                return Err(E_INVALIDARG.into());
            }
            let surface = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
            let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let (width, height) = self.dimensions();
            if bgra.len() != width as usize * height as usize * 4 {
                return Err(E_INVALIDARG.into());
            }
            if self.staging.is_none() {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe {
                    texture.GetDesc(&mut desc);
                }
                desc.Width = width;
                desc.Height = height;
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.MiscFlags = 0;
                unsafe {
                    self.device
                        .CreateTexture2D(&desc, None, Some(&mut self.staging))?;
                }
            }
            let staging = self.staging.as_ref().expect("DXGI staging texture");
            let bounds = D3D11_BOX {
                left: self.region.left as u32,
                top: self.region.top as u32,
                front: 0,
                right: self.region.right as u32,
                bottom: self.region.bottom as u32,
                back: 1,
            };
            unsafe {
                self.context
                    .CopySubresourceRegion(staging, 0, 0, 0, 0, &texture, 0, Some(&bounds));
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.context
                    .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                write_sdr_frame(&self.hdr, mapped, width as usize, height as usize, bgra);
                self.context.Unmap(staging, 0);
            }
            Ok(true)
        })();
        let _ = frame.Close();
        result
    }
}

impl Drop for MonitorFrames {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

unsafe fn write_sdr_frame(
    hdr_info: &DisplayHdrInfo,
    mapped: D3D11_MAPPED_SUBRESOURCE,
    w: usize,
    h: usize,
    bgra: &mut [u8],
) {
    let pitch = mapped.RowPitch as usize;
    if hdr_info.hdr_enabled {
        let lut = linear_to_srgb_lut();
        let inv_mult = 1.0f32 / hdr_info.sdr_white_mult.max(0.5);
        let scale = LUT_MAX as f32;
        unsafe {
            let base = mapped.pData as *const u8;
            for y in 0..h {
                let row_ptr = base.add(y * pitch) as *const u16;
                let row_u16 = std::slice::from_raw_parts(row_ptr, w * 4);
                let dst = &mut bgra[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let si = x * 4;
                    let di = x * 4;
                    let r_lin = (f16::from_bits(row_u16[si]).to_f32() * inv_mult).clamp(0.0, 1.0);
                    let g_lin =
                        (f16::from_bits(row_u16[si + 1]).to_f32() * inv_mult).clamp(0.0, 1.0);
                    let b_lin =
                        (f16::from_bits(row_u16[si + 2]).to_f32() * inv_mult).clamp(0.0, 1.0);
                    let r = lut[(r_lin * scale + 0.5) as usize];
                    let g = lut[(g_lin * scale + 0.5) as usize];
                    let b = lut[(b_lin * scale + 0.5) as usize];
                    dst[di] = b;
                    dst[di + 1] = g;
                    dst[di + 2] = r;
                    dst[di + 3] = 255;
                }
            }
        }
    } else {
        unsafe {
            let base = mapped.pData as *const u8;
            for y in 0..h {
                let src = std::slice::from_raw_parts(base.add(y * pitch), w * 4);
                let dst = &mut bgra[y * w * 4..(y + 1) * w * 4];
                dst.copy_from_slice(src);
                for px in dst.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
        }
    }
}

pub fn capture_active_monitor() -> Result<CapturedScreen> {
    let t0 = Instant::now();
    let (monitor, monitor_rect, device) = target_monitor_under_cursor();
    let hdr_info = query_display_hdr_info(&device);
    let mut stream = MonitorFrames::open(monitor, hdr_info.clone(), None)?;
    let (width, height) = stream.dimensions();
    let mut bgra = Dib::new(width, height)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while !stream.read(bgra.pixels_mut())? {
        if Instant::now() >= deadline {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::ERROR_TIMEOUT.to_hresult(),
                "等待画面超时",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(CapturedScreen {
        width,
        height,
        monitor_rect,
        bgra,
        hdr_info,
        capture_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
#[test]
#[ignore = "requires interactive Windows Graphics Capture"]
fn capture_again_after_releasing_the_first_frame() {
    keep_runtime_for_worker().unwrap();
    for index in 1..=6 {
        eprintln!("Starting capture {index}");
        let screen = capture_active_monitor().expect("capture failed");
        assert!(screen.width > 0 && screen.height > 0);
        assert_eq!(
            screen.bgra.pixels().len(),
            screen.width as usize * screen.height as usize * 4
        );
        eprintln!(
            "Capture {index}: {}×{}, HDR={}",
            screen.width, screen.height, screen.hdr_info.hdr_enabled
        );
        drop(screen);
        std::thread::sleep(Duration::from_millis(250));
    }
}
