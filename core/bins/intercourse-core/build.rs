//! Windows resources for both programs: the app icon (drawn by the same code
//! as the tray icon), a manifest (modern controls, sharp text on scaled
//! displays) and version info (the name Task Manager shows).
//!
//! Needs `windres` (MinGW) or `rc` (Visual Studio) on PATH. Without one the
//! programs still build and work, just with plain dialogs and no icon.

#[path = "../../crates/ic-platform-windows/src/art.rs"]
#[allow(dead_code)]
mod art;

use std::path::Path;
use std::process::Command;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../crates/ic-platform-windows/src/art.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let out = Path::new(&out);
    if let Err(e) = write_inputs(out) {
        println!("cargo:warning=skipping Windows resources: {e}");
        return;
    }
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    // MinGW's GCC links its own `default-manifest.o` into every program, which
    // would leave two manifests. So the GNU build compiles ours under that
    // name and puts it first on GCC's search path (-B): it replaces the stock one.
    let (tool, args, link_arg): (&str, Vec<&str>, String) = if msvc {
        ("rc", vec!["/nologo", "/fo", "app.res", "app.rc"], out.join("app.res").display().to_string())
    } else {
        (
            "windres",
            vec!["-i", "app.rc", "-o", "default-manifest.o", "-O", "coff"],
            format!("-B{}/", out.display()),
        )
    };
    println!("cargo:rerun-if-env-changed=IC_RC");
    let tool = std::env::var("IC_RC").unwrap_or_else(|_| tool.to_string());
    match Command::new(&tool).args(&args).current_dir(out).status() {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={link_arg}");
        }
        Ok(s) => println!("cargo:warning=`{tool}` failed ({s}); building without the icon and manifest"),
        Err(_) => println!("cargo:warning=`{tool}` not found; building without the icon and manifest"),
    }
}

fn write_inputs(out: &Path) -> std::io::Result<()> {
    std::fs::write(out.join("intercourse.ico"), art::ico_file(&[16, 20, 24, 32, 40, 48, 64], true))?;
    std::fs::write(out.join("app.manifest"), MANIFEST)?;
    let v = |k: &str| std::env::var(k).unwrap_or_else(|_| "0".into());
    let (major, minor, patch) =
        (v("CARGO_PKG_VERSION_MAJOR"), v("CARGO_PKG_VERSION_MINOR"), v("CARGO_PKG_VERSION_PATCH"));
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let rc = format!(
        r#"1 ICON "intercourse.ico"
1 24 "app.manifest"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Intercourse"
      VALUE "ProductName", "Intercourse"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    std::fs::write(out.join("app.rc"), rc)
}
