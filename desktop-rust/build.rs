use std::env;
#[cfg(windows)]
use std::fs;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=OPUS_LIB_DIR");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    // Link static libopus.a (48 kHz stereo WebRTC audio) on all desktop OSes
    let opus_lib_dir = env::var("OPUS_LIB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            if target_os == "windows" {
                let local_app = env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
                PathBuf::from(local_app)
                    .join("DirectDeskBuild")
                    .join("toolchain")
                    .join("opus")
                    .join("lib")
            } else {
                PathBuf::from("/tmp/opus-install/lib")
            }
        });

    if opus_lib_dir.join("libopus.a").exists() {
        println!("cargo:rustc-link-search=native={}", opus_lib_dir.display());
        println!("cargo:rustc-link-lib=static=opus");
    } else if target_os == "windows" {
        panic!(
            "Static libopus.a not found in {}. Set OPUS_LIB_DIR or build toolchain/opus.",
            opus_lib_dir.display()
        );
    } else {
        // Fallback to pkg-config search path or standard Unix prefixes if OPUS_LIB_DIR was not prebuilt
        for candidate in ["/usr/local/lib", "/opt/homebrew/lib", "/usr/lib/x86_64-linux-gnu"] {
            let p = PathBuf::from(candidate);
            if p.join("libopus.a").exists() {
                println!("cargo:rustc-link-search=native={}", p.display());
                println!("cargo:rustc-link-lib=static=opus");
                break;
            }
        }
    }

    if target_os != "windows" {
        return;
    }

    #[cfg(windows)]
    compile_windows_resources();
}

#[cfg(windows)]
fn compile_windows_resources() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    if !ico_path.exists() {
        return;
    }

    let rc_path = out_dir.join("directdesk.rc");
    let obj_path = out_dir.join("directdesk_res.o");
    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "2.1.13-alpha".to_string());
    let ver_major = env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "2".to_string());
    let ver_minor = env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "1".to_string());
    let ver_patch = env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "13".to_string());
    let rc_content = format!(
        "1 ICON \"{ico_escaped}\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {ver_major},{ver_minor},{ver_patch},0\r\n\
         PRODUCTVERSION {ver_major},{ver_minor},{ver_patch},0\r\n\
         BEGIN\r\n\
           BLOCK \"StringFileInfo\"\r\n\
           BEGIN\r\n\
             BLOCK \"040904B0\"\r\n\
             BEGIN\r\n\
               VALUE \"FileDescription\", \"DirectDesk - Serverless P2P Remote Desktop\"\r\n\
               VALUE \"ProductName\", \"DirectDesk\"\r\n\
               VALUE \"ProductVersion\", \"{pkg_ver}\"\r\n\
               VALUE \"OriginalFilename\", \"DirectDesk-Windows-Portable.exe\"\r\n\
             END\r\n\
           END\r\n\
           BLOCK \"VarFileInfo\"\r\n\
           BEGIN\r\n\
             VALUE \"Translation\", 0x0409, 1200\r\n\
           END\r\n\
         END\r\n"
    );
    fs::write(&rc_path, rc_content).expect("write rc");

    let status = Command::new("windres")
        .args([
            "-i",
            &rc_path.to_string_lossy(),
            "-o",
            &obj_path.to_string_lossy(),
            "-O",
            "coff",
        ])
        .status();

    if let Ok(st) = status {
        if st.success() {
            println!("cargo:rustc-link-arg-bin=directdesk={}", obj_path.display());
            return;
        }
    }

    // Fallback to winres if windres is not on PATH (e.g. MSVC builds)
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/icon.ico");
    let _ = res.compile();
}
