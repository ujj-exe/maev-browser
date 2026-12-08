// Builds target/bundle/maev.app around the maev binary built next to this one (`cargo build --bin maev` first).
use std::path::Path;

const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>maev</string>
<key>CFBundleIdentifier</key><string>app.maev.browser</string>
<key>CFBundleIconFile</key><string>Maev</string>
<key>CFBundleIconName</key><string>Maev</string>
<key>CFBundleName</key><string>Maev</string>
<key>CFBundleDisplayName</key><string>Maev</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSCameraUsageDescription</key><string>A website wants to use your camera.</string>
<key>NSMicrophoneUsageDescription</key><string>A website wants to use your microphone.</string>
<key>NSWebBrowserPublicKeyCredentialUsageDescription</key><string>A website wants to use your passkey.</string>
<key>CFBundleURLTypes</key><array><dict><key>CFBundleURLName</key><string>Web site URL</string>
  <key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array></dict></array>
<key>CFBundleDocumentTypes</key><array><dict><key>CFBundleTypeName</key><string>Web page</string><key>CFBundleTypeRole</key><string>Viewer</string>
  <key>LSItemContentTypes</key><array><string>public.html</string><string>public.xhtml</string></array></dict></array>
</dict></plist>
"#;

fn main() -> std::io::Result<()> {
    let bin = std::env::current_exe()?.with_file_name("maev");
    let app = Path::new("target/bundle/maev.app");
    // Copying a binary over a signed one in place invalidates its signature (macOS kills it at launch).
    let _ = std::fs::remove_dir_all(app);
    std::fs::create_dir_all(app.join("Contents/MacOS"))?;
    std::fs::copy(&bin, app.join("Contents/MacOS/maev"))?;
    std::fs::write(app.join("Contents/Info.plist"), PLIST)?;
    // Liquid Glass icon (light, dark, clear, tinted) plus a Maev.icns fallback, prebuilt from assets/Maev.icon so
    // building needs no Xcode. After editing the icon: xcrun actool assets/Maev.icon --compile assets/icon --app-icon Maev
    //   --platform macosx --target-device mac --minimum-deployment-target 14.0 --output-partial-info-plist /tmp/i.plist
    let res = app.join("Contents/Resources");
    std::fs::create_dir_all(&res)?;
    for f in ["Assets.car", "Maev.icns"] { std::fs::copy(Path::new("assets/icon").join(f), res.join(f))?; }
    // The commit it was built from, so the installed copy can tell when GitHub has a newer one (src/update.rs).
    if let Ok(o) = std::process::Command::new("git").args(["rev-parse", "HEAD"]).output() { std::fs::write(res.join("commit"), o.stdout)?; }
    // Registers the bundle with Launch Services so it shows up as a browser right away.
    let _ = std::process::Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister").arg("-f").arg(app).status();
    println!("{}", app.display());
    Ok(())
}
