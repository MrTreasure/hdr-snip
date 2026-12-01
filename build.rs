use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn on_path(name: &str) -> Option<PathBuf> {
    env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|path| path.join(name))
            .find(|path| path.is_file())
    })
}

fn sdk_rc() -> Option<PathBuf> {
    let root = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("ProgramFiles(x86)").map(|p| PathBuf::from(p).join("Windows Kits/10"))
        })?;
    let mut versions: Vec<_> = fs::read_dir(root.join("bin")).ok()?.flatten().collect();
    versions.sort_by_cached_key(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .split('.')
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    });
    versions
        .into_iter()
        .rev()
        .flat_map(|entry| {
            ["x64", "arm64", "x86"].map(|host| entry.path().join(host).join("rc.exe"))
        })
        .find(|path| path.is_file())
}

fn cvtres() -> Option<PathBuf> {
    on_path("cvtres.exe").or_else(|| {
        let root = PathBuf::from(env::var_os("SystemRoot")?).join("Microsoft.NET");
        ["Framework64", "Framework"]
            .into_iter()
            .map(|kind| root.join(kind).join("v4.0.30319/cvtres.exe"))
            .find(|p| p.is_file())
    })
}

fn run(tool: &mut Command) {
    let status = tool
        .status()
        .unwrap_or_else(|e| panic!("Could not run {tool:?}: {e}"));
    assert!(status.success(), "{tool:?} failed: {status}");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/hdr-snip.rc");
    println!("cargo:rerun-if-changed=assets/hdr-snip.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let assets = Path::new("assets");
    let gnu = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target architecture");
    if gnu {
        let prefix = match arch.as_str() {
            "x86_64" => "x86_64",
            "x86" => "i686",
            "aarch64" => "aarch64",
            _ => panic!("Unsupported architecture {arch}"),
        };
        let resource = out.join("hdr-snip-icon.o");
        if let Some(windres) = env::var_os("WINDRES")
            .map(PathBuf::from)
            .or_else(|| on_path(&format!("{prefix}-w64-mingw32-windres.exe")))
            .or_else(|| on_path(&format!("{prefix}-w64-mingw32-windres")))
            .or_else(|| on_path("windres.exe"))
        {
            run(Command::new(windres)
                .current_dir(assets)
                .args(["hdr-snip.rc", "-O", "coff", "-o"])
                .arg(&resource));
            println!("cargo:rustc-link-arg={}", resource.display());
            return;
        }
    }
    let resource = out.join("hdr-snip.res");
    let rc = on_path("rc.exe")
        .or_else(sdk_rc)
        .expect("Install a Windows SDK or use windres to compile the icon");
    run(Command::new(rc)
        .current_dir(assets)
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg("hdr-snip.rc"));
    let resource = if gnu {
        let object = out.join("hdr-snip-icon.obj");
        let machine = match arch.as_str() {
            "x86_64" => "/MACHINE:X64",
            "x86" => "/MACHINE:X86",
            "aarch64" => "/MACHINE:ARM64",
            _ => unreachable!(),
        };
        let converter = cvtres().expect("Install cvtres.exe or use windres for GNU icon resources");
        run(Command::new(converter)
            .args(["/NOLOGO", machine])
            .arg(format!("/OUT:{}", object.display()))
            .arg(&resource));
        object
    } else {
        resource
    };
    println!("cargo:rustc-link-arg={}", resource.display());
}
