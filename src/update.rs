//! Update check and install from this app's GitHub releases (archives built by `.github/workflows/build.yml`).
//! Blocking: run it off the UI thread.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/winstriker/CANopen-Analyzer/releases/latest";
/// The app's executable in the release archives.
const BIN: &str = if cfg!(windows) {
    "canopen-transceiver.exe"
} else {
    "canopen-transceiver"
};
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A newer release with an archive for this platform.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// The release page (notes).
    pub page: String,
    pub url: String,
    pub size: u64,
}

/// This platform's release archive.
fn asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("CANopenTransceiver-linux-x64.tar.gz"),
        ("windows", "x86_64") => Some("CANopenTransceiver-windows-x64.zip"),
        ("macos", "aarch64") => Some("CANopenTransceiver-macos-arm64.zip"),
        _ => None,
    }
}

// shortcut: ring lacks post-quantum key exchange (deprecated for that); fine for fetching public releases,
// switch to rustls' aws-lc-rs provider once the CI cross builds have cmake.
#[allow(deprecated)]
fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent(concat!("canopen-transceiver/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
}

/// The latest release, if it's newer than this build and has an archive for this platform.
pub fn check() -> Result<Option<Release>, String> {
    latest(VERSION)
}

fn latest(current: &str) -> Result<Option<Release>, String> {
    let json = agent()
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| format!("Update check failed: {e}"))?;
    parse_latest(&json, current, asset_name())
}

fn parse_latest(json: &str, current: &str, asset: Option<&str>) -> Result<Option<Release>, String> {
    #[derive(serde::Deserialize)]
    struct Latest {
        tag_name: String,
        html_url: String,
        assets: Vec<Asset>,
    }
    #[derive(serde::Deserialize)]
    struct Asset {
        name: String,
        size: u64,
        browser_download_url: String,
    }
    let latest: Latest = serde_json::from_str(json).map_err(|e| format!("Update check failed: {e}"))?;
    let version = latest.tag_name.trim_start_matches('v');
    if !newer(version, current) {
        return Ok(None);
    }
    Ok(latest
        .assets
        .into_iter()
        .find(|a| Some(a.name.as_str()) == asset)
        .map(|a| Release {
            version: version.into(),
            page: latest.html_url,
            url: a.browser_download_url,
            size: a.size,
        }))
}

/// `a` > `b`, both "x.y.z". Anything else (pre-releases, garbage) is never newer.
fn newer(a: &str, b: &str) -> bool {
    fn parse(v: &str) -> Option<[u64; 3]> {
        let mut parts = v.split('.').map(|p| p.parse().ok());
        let v = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(v)
    }
    matches!((parse(a), parse(b)), (Some(a), Some(b)) if a > b)
}

/// Downloads the release archive, counting the bytes received into `done`.
pub fn download(release: &Release, done: &AtomicU64) -> Result<Vec<u8>, String> {
    let err = |e: &dyn std::fmt::Display| format!("Download failed: {e}");
    let mut response = agent().get(&release.url).call().map_err(|e| err(&e))?;
    let mut reader = response.body_mut().as_reader();
    let mut data = Vec::with_capacity(release.size as usize);
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| err(&e))?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        done.store(data.len() as u64, Ordering::Relaxed);
    }
    if data.len() as u64 != release.size {
        return Err(err(&format!("got {} of {} bytes", data.len(), release.size)));
    }
    Ok(data)
}

/// Puts the downloaded archive in place of the running app. Returns what `restart` launches.
/// macOS: the whole .app bundle is replaced; Linux and Windows: the executable.
/// shortcut: `canopen-emulator` (also in the archives) isn't updated; add it next to the executable if needed.
pub fn install(archive: &[u8]) -> Result<PathBuf, String> {
    let err = |e: &dyn std::fmt::Display| format!("Install failed: {e}");
    // Resolved before replacing: on Linux the old path reads "... (deleted)" afterwards
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| err(&e))?;
    if cfg!(target_os = "macos") {
        let bundle = exe
            .ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .ok_or_else(|| err(&"not running from an app bundle"))?;
        replace_bundle(archive, bundle).map_err(|e| err(&e))?;
        return Ok(bundle.to_path_buf());
    }
    let bin = if cfg!(windows) {
        file_from_zip(archive, BIN)
    } else {
        file_from_tar_gz(archive, BIN)
    }
    .map_err(|e| err(&e))?;
    let new = exe.with_extension("update");
    fs::write(&new, bin).map_err(|e| err(&e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).map_err(|e| err(&e))?;
    }
    // Windows can't overwrite a running executable; self_replace moves it aside first
    let r = self_replace::self_replace(&new).map_err(|e| err(&e));
    let _ = fs::remove_file(&new);
    r.map(|_| exe)
}

/// Starts the installed app (`install`'s result). The caller quits.
pub fn restart(path: &Path) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "macos") {
        // A new instance of the bundle, while this one is still running
        let mut cmd = std::process::Command::new("open");
        cmd.arg("-n").arg(path);
        cmd
    } else {
        std::process::Command::new(path)
    };
    cmd.spawn().map(drop).map_err(|e| format!("Restart failed: {e}"))
}

fn file_from_zip(archive: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| e.to_string())?;
    let mut file = zip.by_name(name).map_err(|e| format!("{name}: {e}"))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data).map_err(|e| e.to_string())?;
    Ok(data)
}

fn file_from_tar_gz(archive: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in tar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        if entry.path().is_ok_and(|p| p == Path::new(name)) {
            let mut data = Vec::new();
            entry.read_to_end(&mut data).map_err(|e| e.to_string())?;
            return Ok(data);
        }
    }
    Err(format!("{name} not found in the archive"))
}

/// Replaces `bundle` with the .app in the zip: unpacked next to it, then swapped in by renaming.
fn replace_bundle(archive: &[u8], bundle: &Path) -> Result<(), String> {
    let parent = bundle.parent().ok_or("no parent folder")?;
    let new = parent.join(".canopen-transceiver-update.app");
    let old = parent.join(".canopen-transceiver-old.app");
    let _ = fs::remove_dir_all(&new);
    let _ = fs::remove_dir_all(&old);
    let r = unpack_app(archive, &new).and_then(|()| {
        fs::rename(bundle, &old).map_err(|e| e.to_string())?;
        fs::rename(&new, bundle).map_err(|e| {
            let _ = fs::rename(&old, bundle);
            e.to_string()
        })
    });
    let _ = fs::remove_dir_all(&new);
    if r.is_ok() {
        let _ = fs::remove_dir_all(&old); // else it may be the only copy left
    }
    r
}

/// Unpacks the "<name>.app/..." entries of the zip into `to`.
fn unpack_app(archive: &[u8], to: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| e.to_string())?;
    let mut has_bin = false;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(path) = file.enclosed_name() else { continue };
        let mut parts = path.components();
        if !parts
            .next()
            .is_some_and(|c| Path::new(c.as_os_str()).extension().is_some_and(|e| e == "app"))
        {
            continue;
        }
        let dest = to.join(parts.as_path());
        if file.is_dir() {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        fs::create_dir_all(dest.parent().unwrap_or(to)).map_err(|e| e.to_string())?;
        let mut out = fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = file.unix_mode().unwrap_or(0o755) & 0o777;
            fs::set_permissions(&dest, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
        }
        has_bin |= parts.as_path() == Path::new("Contents/MacOS").join(BIN);
    }
    if has_bin {
        Ok(())
    } else {
        Err("no app in the archive".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn versions() {
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.4.0", "0.4.0"));
        assert!(!newer("0.3.9", "0.4.0"));
        assert!(!newer("0.5.0-rc1", "0.4.0"));
        assert!(!newer("0.5", "0.4.0"));
    }

    #[test]
    fn latest_release() {
        let json = r#"{"tag_name":"v0.5.0","html_url":"https://x/tag","assets":[
            {"name":"a.zip","size":3,"browser_download_url":"https://x/a.zip"},
            {"name":"b.zip","size":4,"browser_download_url":"https://x/b.zip"}]}"#;
        let release = Release {
            version: "0.5.0".into(),
            page: "https://x/tag".into(),
            url: "https://x/b.zip".into(),
            size: 4,
        };
        assert_eq!(parse_latest(json, "0.4.0", Some("b.zip")), Ok(Some(release)));
        assert_eq!(parse_latest(json, "0.5.0", Some("b.zip")), Ok(None)); // up to date
        assert_eq!(parse_latest(json, "0.4.0", Some("c.zip")), Ok(None)); // no build for this platform
        assert_eq!(parse_latest(json, "0.4.0", None), Ok(None));
        assert!(parse_latest("{}", "0.4.0", Some("b.zip")).is_err());
    }

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o755);
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn archives() {
        let archive = zip(&[("canopen-emulator", b"emu"), (BIN, b"app")]);
        assert_eq!(file_from_zip(&archive, BIN).unwrap(), b"app");
        assert!(file_from_zip(&archive, "nope").is_err());

        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), Default::default()));
        for (name, data) in [("canopen-emulator", b"emu"), (BIN, b"app")] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            tar.append_data(&mut header, name, &data[..]).unwrap();
        }
        let archive = tar.into_inner().unwrap().finish().unwrap();
        assert_eq!(file_from_tar_gz(&archive, BIN).unwrap(), b"app");
        assert!(file_from_tar_gz(&archive, "nope").is_err());
    }

    #[test]
    fn bundle_swap() {
        let dir = std::env::temp_dir().join(format!("canopen-update-test-{}", std::process::id()));
        let bundle = dir.join("My Copy.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/MacOS").join(BIN), "old").unwrap();
        fs::write(bundle.join("Contents/stale"), "old").unwrap();
        let bin = format!("CANopen Transceiver.app/Contents/MacOS/{BIN}");
        // Not an app: the bundle stays as it was
        assert!(replace_bundle(&zip(&[("canopen-emulator", b"emu")]), &bundle).is_err());
        assert_eq!(fs::read(bundle.join("Contents/MacOS").join(BIN)).unwrap(), b"old");

        let archive = zip(&[
            (bin.as_str(), b"new"),
            ("CANopen Transceiver.app/Contents/Info.plist", b"plist"),
            ("canopen-emulator", b"emu"),
        ]);
        replace_bundle(&archive, &bundle).unwrap();
        assert_eq!(fs::read(bundle.join("Contents/MacOS").join(BIN)).unwrap(), b"new");
        assert_eq!(fs::read(bundle.join("Contents/Info.plist")).unwrap(), b"plist");
        assert!(!bundle.join("Contents/stale").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(bundle.join("Contents/MacOS").join(BIN))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        // Only the bundle is left: no staging folders
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The real latest release: its archive for this platform downloads and holds the app.
    /// `cargo test --lib update -- --ignored`
    #[test]
    #[ignore]
    fn github_latest_release() {
        let release = latest("0.0.0")
            .unwrap()
            .expect("a release with an archive for this platform");
        let done = AtomicU64::new(0);
        let archive = download(&release, &done).unwrap();
        assert_eq!(done.load(Ordering::Relaxed), release.size);
        if cfg!(target_os = "macos") {
            let dir = std::env::temp_dir().join(format!("canopen-update-gh-{}", std::process::id()));
            let bundle = dir.join("CANopen Transceiver.app");
            fs::create_dir_all(&bundle).unwrap();
            replace_bundle(&archive, &bundle).unwrap();
            assert!(bundle.join("Contents/MacOS").join(BIN).exists());
            fs::remove_dir_all(&dir).unwrap();
        } else if cfg!(windows) {
            assert!(!file_from_zip(&archive, BIN).unwrap().is_empty());
        } else {
            assert!(!file_from_tar_gz(&archive, BIN).unwrap().is_empty());
        }
    }
}
