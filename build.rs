fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

        if target_env == "gnu" {
            let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
            let rc_path = out_dir.join("ytm_rust.rc");
            let obj_path = out_dir.join("ytm_rust_res.o");
            let icon_abs = std::env::current_dir()
                .unwrap()
                .join("assets")
                .join("icon.ico");
            let icon_rc = icon_abs.to_string_lossy().replace('\\', "/");

            let rc_content = format!(
                r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION 0,1,0,0
PRODUCTVERSION 0,1,0,0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "YT Music - Lightweight Native Desktop Player\0"
            VALUE "FileVersion", "0.1.0\0"
            VALUE "InternalName", "ytm-rust\0"
            VALUE "OriginalFilename", "ytm-rust.exe\0"
            VALUE "ProductName", "YT Music\0"
            VALUE "ProductVersion", "0.1.0\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
                icon = icon_rc
            );

            std::fs::write(&rc_path, rc_content).expect("Failed to write .rc file");
            let status = std::process::Command::new("windres")
                .args([
                    "-O",
                    "coff",
                    rc_path.to_str().unwrap(),
                    "-o",
                    obj_path.to_str().unwrap(),
                ])
                .status();

            match status {
                Ok(s) if s.success() => {
                    println!("cargo:rustc-link-arg={}", obj_path.display());
                }
                Ok(s) => {
                    println!("cargo:warning=windres exited with status {}", s);
                }
                Err(e) => {
                    println!("cargo:warning=Failed to run windres: {}", e);
                }
            }
        } else {
            let mut res = winres::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.set("ProductName", "YT Music");
            res.set(
                "FileDescription",
                "YT Music - Lightweight Native Desktop Player",
            );
            res.set("OriginalFilename", "ytm-rust.exe");
            let _ = res.compile();
        }
    }
}
