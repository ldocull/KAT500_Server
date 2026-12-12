// Build script: embeds the WR9R icon and version info in the Windows .exe
// (the same icon as K3_P3 Control). Does nothing on other systems.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=wr9r.ico");

    // Only for a Windows .exe (not when building for Linux on a Windows machine)
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let version = std::env::var("CARGO_PKG_VERSION").unwrap();
        let mut res = winres::WindowsResource::new();
        res.set_icon("wr9r.ico");
        res.set("ProductVersion", &version);
        res.set("ProductName", "KAT500 Server");
        res.set("FileDescription", "Elecraft KAT500 network server");
        res.set("CompanyName", "WR9R");
        res.set("LegalCopyright", "Larry O'Cull");
        // Current-style controls, and sharp text on high-DPI screens
        res.set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware>
    </windowsSettings>
  </application>
</assembly>"#,
        );
        if let Err(e) = res.compile() {
            println!("cargo:warning=Failed to embed Windows resources: {}", e);
        }
    }
}
