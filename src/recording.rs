use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::RECT;

use crate::capture::MonitorFrames;

pub const LENGTHS: [u32; 4] = [8, 15, 30, 60];
pub const FRAME_RATES: [u32; 3] = [8, 10, 15];
pub const LIMITS: [u32; 4] = [0, 5, 8, 15];
const CREATE_NO_WINDOW: u32 = 0x08000000;
const STOP: u8 = 1;
const CANCEL: u8 = 2;
const ENCODING: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Webp,
    Avif,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Webp => "webp",
            Self::Avif => "avif",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub format: Format,
    pub seconds: u32,
    pub fps: u32,
    pub mb: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            format: Format::Webp,
            seconds: 8,
            fps: 10,
            mb: 0,
        }
    }
}

fn config_path() -> io::Result<PathBuf> {
    let root =
        env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("找不到 LOCALAPPDATA"))?;
    Ok(PathBuf::from(root).join("HDR Snip").join("recording.txt"))
}

impl Options {
    pub fn load() -> Self {
        let mut options = Self::default();
        let Ok(text) = config_path().and_then(fs::read_to_string) else {
            return options;
        };
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            match key {
                "format" => {
                    options.format = if value == "avif" {
                        Format::Avif
                    } else {
                        Format::Webp
                    }
                }
                "seconds" => set_choice(&mut options.seconds, value, &LENGTHS),
                "fps" => set_choice(&mut options.fps, value, &FRAME_RATES),
                "max_mb" => set_choice(&mut options.mb, value, &LIMITS),
                _ => {}
            }
        }
        options
    }

    pub fn save(self) -> io::Result<()> {
        let path = config_path()?;
        fs::create_dir_all(path.parent().expect("recording settings folder"))?;
        let tmp = path.with_extension("tmp");
        fs::write(
            &tmp,
            format!(
                "format={}\nseconds={}\nfps={}\nmax_mb={}\n",
                self.format.extension(),
                self.seconds,
                self.fps,
                self.mb
            ),
        )?;
        fs::rename(tmp, path)
    }
}

fn set_choice(destination: &mut u32, value: &str, choices: &[u32]) {
    if let Ok(value) = value.parse::<u32>() {
        if choices.contains(&value) {
            *destination = value;
        }
    }
}

pub fn find_ffmpeg() -> Result<PathBuf, String> {
    let configured = env::var_os("HDR_SNIP_FFMPEG").map(PathBuf::from);
    let adjacent = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("ffmpeg.exe")));
    let paths = env::var_os("PATH").unwrap_or_default();
    configured.into_iter().chain(adjacent)
        .chain(env::split_paths(&paths).map(|path| path.join("ffmpeg.exe")))
        .find(|path| path.is_absolute() && path.is_file())
        .ok_or_else(|| "动图需要 FFmpeg。请将支持 libwebp_anim、libaom-av1 和 libx264 的 ffmpeg.exe 放在程序旁边。".into())
}

#[derive(Default)]
pub struct Control {
    command: AtomicU8,
    phase: AtomicU8,
}

impl Control {
    pub fn stop(&self) {
        let _ = self
            .command
            .compare_exchange(0, STOP, Ordering::Relaxed, Ordering::Relaxed);
    }
    pub fn cancel(&self) {
        self.command.store(CANCEL, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.command.load(Ordering::Relaxed) == CANCEL
    }
    pub fn encoding(&self) -> bool {
        self.phase.load(Ordering::Relaxed) == ENCODING
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let path = env::temp_dir().join(format!("hdr-snip-record-{}-{unique}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for name in ["source.mkv", "result.webp", "result.avif", "encoder.log"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

pub struct Output {
    scratch: Scratch,
    format: Format,
}

impl Output {
    fn path(&self) -> PathBuf {
        self.scratch
            .0
            .join(format!("result.{}", self.format.extension()))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        // Publish only a complete file, including when replacing an existing export.
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".{}.part", std::process::id()));
        let temporary = PathBuf::from(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let copied = File::open(self.path()).and_then(|mut input| io::copy(&mut input, &mut file));
        drop(file);
        let result = copied.and_then(|_| fs::rename(&temporary, path));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
}

pub fn fit_dimensions(width: u32, height: u32) -> (u32, u32) {
    if width <= 1920 && height <= 1080 {
        return (width, height);
    }
    let scale = (1920.0 / f64::from(width)).min(1080.0 / f64::from(height));
    (
        (f64::from(width) * scale).round().max(1.0) as u32,
        (f64::from(height) * scale).round().max(1.0) as u32,
    )
}

pub fn record(
    area: RECT,
    encoder: &Path,
    options: Options,
    control: &Control,
) -> Result<Option<Output>, String> {
    let scratch = Scratch::new().map_err(|e| format!("无法创建录制临时目录：{e}"))?;
    let size = capture(area, encoder, options, control, &scratch)?;
    let Some(size) = size else { return Ok(None) };
    control.phase.store(ENCODING, Ordering::Relaxed);
    let output = Output {
        scratch,
        format: options.format,
    };
    if encode(encoder, &output, size, options, control)? {
        Ok(Some(output))
    } else {
        Ok(None)
    }
}

fn ffmpeg(exe: &Path, dir: &Scratch) -> io::Result<Command> {
    let log = File::create(dir.0.join("encoder.log"))?;
    let mut command = Command::new(exe);
    command
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostats",
            "-n",
            "-nostdin",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    Ok(command)
}

struct Encoder(Child);

impl Encoder {
    fn start(command: &mut Command) -> Result<Self, String> {
        command
            .spawn()
            .map(Self)
            .map_err(|error| format!("无法启动 FFmpeg：{error}"))
    }

    fn finish(&mut self, control: &Control, scratch: &Scratch) -> Result<bool, String> {
        loop {
            if control.cancelled() {
                return Ok(false);
            }
            match self.0.try_wait().map_err(|e| e.to_string())? {
                Some(status) if status.success() => return Ok(true),
                Some(status) => {
                    let log = fs::read_to_string(scratch.0.join("encoder.log")).unwrap_or_default();
                    let first = log.lines().take(3).collect::<Vec<_>>().join("\n");
                    return Err(format!("FFmpeg 编码失败（{status}）。\n{first}"));
                }
                None => std::thread::sleep(Duration::from_millis(30)),
            }
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn capture(
    area: RECT,
    exe: &Path,
    opts: Options,
    control: &Control,
    scratch: &Scratch,
) -> Result<Option<(u32, u32)>, String> {
    let mut frames =
        MonitorFrames::for_selection(area).map_err(|e| format!("无法开始采集：{e}"))?;
    let (width, height) = frames.dimensions();
    let (out_w, out_h) = fit_dimensions(width, height);
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let until = Instant::now() + Duration::from_secs(3);
    while control.command.load(Ordering::Relaxed) == 0
        && !frames
            .read(&mut pixels)
            .map_err(|e| format!("读取录制画面失败：{e}"))?
    {
        if Instant::now() >= until {
            return Err("等待录制画面超时。".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if control.command.load(Ordering::Relaxed) != 0 {
        return Ok(None);
    }
    let mut command = ffmpeg(exe, scratch).map_err(|e| e.to_string())?;
    let mut encoder = Encoder::start(
        command
            .stdin(Stdio::piped())
            .args(["-f", "rawvideo", "-pixel_format", "bgra", "-video_size"])
            .arg(format!("{width}x{height}"))
            .arg("-framerate")
            .arg(opts.fps.to_string())
            .args(["-i", "pipe:0", "-an", "-vf"])
            .arg(format!(
                "scale={out_w}:{out_h}:flags=lanczos:out_color_matrix=bt709"
            ))
            .args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "15",
                "-threads",
                "4",
                "-pix_fmt",
                "yuv444p",
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "iec61966-2-1",
            ])
            .arg(scratch.0.join("source.mkv")),
    )?;
    let mut input = encoder.0.stdin.take().expect("frame input pipe");
    let start = Instant::now();
    let mut written = 0;
    let frame_limit = opts.seconds * opts.fps;
    while written < frame_limit && control.command.load(Ordering::Relaxed) == 0 {
        let due =
            ((start.elapsed().as_secs_f64() * f64::from(opts.fps)) as u32 + 1).min(frame_limit);
        if written >= due {
            std::thread::sleep(Duration::from_millis(4));
            continue;
        }
        if written != 0 {
            let _ = frames
                .read(&mut pixels)
                .map_err(|e| format!("读取录制画面失败：{e}"))?;
        }
        // Keep the playback clock even if a frame could not be fetched in time.
        while written < due && !control.cancelled() {
            input.write_all(&pixels).map_err(|e| {
                let log = fs::read_to_string(scratch.0.join("encoder.log")).unwrap_or_default();
                format!(
                    "录制帧无法送入 FFmpeg：{e}\n{}",
                    log.lines().take(2).collect::<Vec<_>>().join("\n")
                )
            })?;
            written += 1;
        }
    }
    drop(frames);
    drop(input);
    control.phase.store(ENCODING, Ordering::Relaxed);
    if !encoder.finish(control, scratch)? {
        return Ok(None);
    }
    if written < 2 {
        return Err("录制时间太短，至少需要两帧。".into());
    }
    Ok(Some((out_w, out_h)))
}

fn encode(
    exe: &Path,
    output: &Output,
    size: (u32, u32),
    opts: Options,
    control: &Control,
) -> Result<bool, String> {
    let mut dimensions = size;
    let mut fps = opts.fps;
    let limit = u64::from(opts.mb) * 1_000_000;
    for attempt in 0..5usize {
        if control.cancelled() {
            return Ok(false);
        }
        let path = output.path();
        if attempt > 0 {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        let mut command = ffmpeg(exe, &output.scratch).map_err(|e| e.to_string())?;
        command
            .arg("-i")
            .arg(output.scratch.0.join("source.mkv"))
            .args(["-an", "-vf"]);
        let (w, h) = dimensions;
        command.arg(format!("fps={fps},scale={w}:{h}:flags=lanczos"));
        match output.format {
            Format::Webp => {
                command
                    .args([
                        "-c:v",
                        "libwebp_anim",
                        "-compression_level",
                        "4",
                        "-quality",
                    ])
                    .arg(["78", "65", "55", "49", "46"][attempt])
                    .args(["-pix_fmt", "yuv420p", "-loop", "0"]);
            }
            Format::Avif => {
                command
                    .args([
                        "-c:v",
                        "libaom-av1",
                        "-cpu-used",
                        "7",
                        "-threads",
                        "4",
                        "-row-mt",
                        "1",
                        "-b:v",
                        "0",
                        "-crf",
                    ])
                    .arg(["29", "37", "43", "48", "52"][attempt])
                    .args([
                        "-pix_fmt",
                        "yuv420p",
                        "-color_primaries",
                        "bt709",
                        "-colorspace",
                        "bt709",
                        "-color_trc",
                        "iec61966-2-1",
                        "-loop",
                        "0",
                        "-f",
                        "avif",
                    ]);
            }
        }
        let mut process = Encoder::start(command.arg(&path))?;
        if !process.finish(control, &output.scratch)? {
            return Ok(false);
        }
        let bytes = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        if limit == 0 || bytes <= limit {
            return Ok(true);
        }
        fps = fps.min(8);
        if attempt >= 1 {
            let scale = ((limit as f64 / bytes as f64).sqrt() * 0.9).clamp(0.4, 0.87);
            dimensions = (
                (f64::from(w) * scale).floor().max(4.0) as u32,
                (f64::from(h) * scale).floor().max(4.0) as u32,
            );
        }
    }
    Err(format!(
        "动图未能压到 {} MB 以下。请缩短时长或选更小的录制区域。",
        opts.mb
    ))
}

#[cfg(test)]
#[test]
fn caps_the_selected_area_without_stretching_or_upscaling() {
    assert_eq!(fit_dimensions(640, 360), (640, 360));
    assert_eq!(fit_dimensions(1600, 900), (1600, 900));
    assert_eq!(fit_dimensions(2400, 1350), (1920, 1080));
    assert_eq!(fit_dimensions(3000, 900), (1920, 576));
}

#[cfg(test)]
#[test]
#[ignore = "requires FFmpeg with the three recording encoders"]
fn exports_animated_webp_and_avif() {
    let exe = find_ffmpeg().unwrap();
    for format in [Format::Webp, Format::Avif] {
        let scratch = Scratch::new().unwrap();
        let control = Control::default();
        let output = Output { scratch, format };
        let mut command = ffmpeg(&exe, &output.scratch).unwrap();
        let mut generator = Encoder::start(
            command
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=320x180:rate=10:duration=1.2",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                ])
                .arg(output.scratch.0.join("source.mkv")),
        )
        .unwrap();
        assert!(generator.finish(&control, &output.scratch).unwrap());
        let options = Options {
            format,
            ..Options::default()
        };
        assert!(encode(&exe, &output, (319, 179), options, &control).unwrap());
        let encoded = fs::read(output.path()).unwrap();
        match format {
            Format::Webp => assert!(encoded.windows(4).filter(|w| *w == b"ANMF").count() > 1),
            Format::Avif => assert_eq!(&encoded[4..12], b"ftypavis"),
        }
        let probe_dir = std::env::var_os("HDR_SNIP_TEST_OUTPUT");
        if let Some(path) = probe_dir {
            let path = PathBuf::from(path).join(format!("animation.{}", format.extension()));
            fs::copy(output.path(), path).unwrap();
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires an interactive Windows desktop and FFmpeg"]
fn records_a_real_region_and_releases_the_capture_session() {
    crate::capture::keep_runtime_for_worker().unwrap();
    let exe = find_ffmpeg().unwrap();
    let (_, monitor, _) = crate::capture::target_monitor_under_cursor();
    let area = RECT {
        left: monitor.left + 42,
        top: monitor.top + 43,
        right: monitor.left + 363,
        bottom: monitor.top + 222,
    };
    for format in [Format::Webp, Format::Avif] {
        let control = Control::default();
        let opts = Options {
            format,
            seconds: 1,
            ..Options::default()
        };
        let output = record(area, &exe, opts, &control).unwrap().unwrap();
        let path = output.path();
        let size = fs::metadata(&path).unwrap().len();
        assert!(size > 0);
        eprintln!("{}: 321 × 179, {} bytes", format.extension(), size);
        drop(output);
        assert!(!path.exists());
    }
}
