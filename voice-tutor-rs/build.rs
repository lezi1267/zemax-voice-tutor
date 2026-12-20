use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=bridge/ZemaxBridge.cs");

    #[cfg(target_os = "windows")]
    {
        let csc = Path::new(r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe");
        let zdir = std::env::var("ZEMAX_DIR")
            .unwrap_or_else(|_| r"C:\Program Files\Ansys Zemax OpticStudio 2023 R1.00".to_string());
        let zpath = Path::new(&zdir);
        let out = Path::new("zemax-bridge.exe");

        if csc.exists() && zpath.join("ZOSAPI_Interfaces.dll").exists() {
            let status = Command::new(csc)
                .args([
                    "/nologo",
                    "/optimize+",
                    "/platform:x64",
                    "/utf8output",
                    "/target:exe",
                    &format!("/out:{}", out.display()),
                    &format!("/r:{}", zpath.join("ZOSAPI_NetHelper.dll").display()),
                    &format!("/r:{}", zpath.join("ZOSAPI_Interfaces.dll").display()),
                    &format!("/r:{}", zpath.join("ZOSAPI.dll").display()),
                    "/r:System.Web.Extensions.dll",
                    r"bridge\ZemaxBridge.cs",
                ])
                .status();
            match status {
                Ok(s) if s.success() => {}
                Ok(s) => println!("cargo:warning=ZemaxBridge.cs compile exited with {s}"),
                Err(e) => println!("cargo:warning=failed to run csc.exe: {e}"),
            }
        }
    }
}
