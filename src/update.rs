//! Updates from the GitHub releases of Ringmaster: ask for the latest
//! release, compare its version with this one, download its zip, check
//! the app inside (bundle id, version, signature) and swap it in place of
//! the running Ringmaster.app. Network and file work runs on a thread of
//! the caller; main.rs shows the toasts and relaunches.
//!
//! Only the release's public JSON and zip are fetched (with `curl`, so a
//! download gets no quarantine flag); nothing about the user is sent.

use std::path::{Path, PathBuf};
use std::process::Command;

const LATEST: &str = "https://api.github.com/repos/SDH4114/ringmaster/releases/latest";
const BUNDLE_ID: &str = "dev.ringmaster.terminal";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// `1.2.0` (the tag without its `v`).
    pub version: String,
    /// The zip for this Mac's architecture.
    pub zip: String,
}

/// The release asset's name ends with this on this Mac.
fn asset_suffix() -> &'static str {
    match (cfg!(target_os = "macos"), cfg!(target_arch = "aarch64")) {
        (true, true) => "-macos-arm64.zip",
        (true, false) => "-macos-x86_64.zip",
        // Linux: the tarball; packages (.deb/.rpm) update through the
        // system's package manager.
        (false, true) => "-linux-aarch64.tar.gz",
        (false, false) => "-linux-x86_64.tar.gz",
    }
}

/// The latest release from GitHub's JSON (`releases/latest`).
pub fn parse_latest(json: &str) -> Result<Release, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("bad answer from GitHub: {e}"))?;
    let tag = v["tag_name"].as_str().ok_or("no release found")?;
    let zip = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| {
            a["name"]
                .as_str()
                .is_some_and(|n| n.ends_with(asset_suffix()))
        })
        .find_map(|a| a["browser_download_url"].as_str())
        .ok_or_else(|| format!("release {tag} has no download for this system"))?;
    Ok(Release {
        version: tag.trim_start_matches('v').to_string(),
        zip: zip.to_string(),
    })
}

/// Version `latest` is newer than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    crate::notice::parse_version(latest) > crate::notice::parse_version(current)
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let ua = format!("Ringmaster/{}", env!("CARGO_PKG_VERSION"));
    let out = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--max-time", "300", "-H"])
        .arg(format!("User-Agent: {ua}"))
        .args(args)
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("couldn't reach GitHub ({})", err.trim()));
    }
    Ok(out.stdout)
}

/// Asks GitHub for the latest release.
pub fn fetch_latest() -> Result<Release, String> {
    let body = curl(&["-H", "Accept: application/vnd.github+json", LATEST])?;
    parse_latest(&String::from_utf8_lossy(&body))
}

/// The running Ringmaster.app, if it runs from one (not `cargo run`).
pub fn app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

fn plist_value(app: &Path, key: &str) -> Option<String> {
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", key, "raw", "-o", "-"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Checks a downloaded app before it replaces this one: Ringmaster's bundle
/// id, the version the release said, a binary, and a valid signature.
pub fn check_app(app: &Path, version: &str) -> Result<(), String> {
    if plist_value(app, "CFBundleIdentifier").as_deref() != Some(BUNDLE_ID) {
        return Err("the download is not Ringmaster".into());
    }
    let got = plist_value(app, "CFBundleShortVersionString").unwrap_or_default();
    if got != version {
        return Err(format!("the download is version {got}, not {version}"));
    }
    if !app.join("Contents/MacOS/ring").is_file() {
        return Err("the download has no ring binary".into());
    }
    let ok = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .output()
        .map_err(|e| format!("codesign: {e}"))?;
    if !ok.status.success() {
        return Err("the download's signature doesn't check out".into());
    }
    Ok(())
}

/// Puts `new` where `app` is. The old app is moved aside first and comes
/// back if the new one can't be moved in; then it is deleted.
pub fn swap(app: &Path, new: &Path) -> Result<(), String> {
    let parent = app.parent().ok_or("the app has no folder")?;
    let old = parent.join(format!(".Ringmaster-old-{}.app", std::process::id()));
    let _ = std::fs::remove_dir_all(&old);
    // On another volume, a rename fails: copy next to the app first.
    let staged = parent.join(format!(".Ringmaster-new-{}.app", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged);
    if std::fs::rename(new, &staged).is_err() {
        let out = Command::new("/usr/bin/ditto")
            .arg(new)
            .arg(&staged)
            .output()
            .map_err(|e| format!("ditto: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(format!(
                "can't write to {}: {}",
                parent.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    if let Err(e) = std::fs::rename(app, &old) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(format!("can't replace {}: {e}", app.display()));
    }
    if let Err(e) = std::fs::rename(&staged, app) {
        let _ = std::fs::rename(&old, app);
        let _ = std::fs::remove_dir_all(&staged);
        return Err(format!("can't replace {}: {e}", app.display()));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Downloads `release`, checks it and swaps it in for `app`. `work` is a
/// scratch folder (emptied first and removed after).
pub fn install(release: &Release, app: &Path, work: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    let result = (|| {
        let zip = work.join("update.zip");
        let zip_s = zip.to_string_lossy().into_owned();
        curl(&["-o", &zip_s, &release.zip])?;
        let out_dir = work.join("x");
        let out = Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(&zip)
            .arg(&out_dir)
            .output()
            .map_err(|e| format!("ditto: {e}"))?;
        if !out.status.success() {
            return Err("the download isn't a valid zip".into());
        }
        let new = out_dir.join("Ringmaster.app");
        check_app(&new, &release.version)?;
        swap(app, &new)
    })();
    let _ = std::fs::remove_dir_all(work);
    result
}

/// Starts `app` once process `pid` (this Ringmaster) has quit.
pub fn relaunch_after(pid: u32, app: &Path) -> Result<(), String> {
    Command::new("/bin/sh")
        .args([
            "-c",
            "while kill -0 \"$0\" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open \"$1\"",
        ])
        .arg(pid.to_string())
        .arg(app)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("relaunch: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ring-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_the_latest_release() {
        let json = format!(
            r#"{{"tag_name":"v1.2.0","assets":[
                {{"name":"notes.txt","browser_download_url":"https://x/notes.txt"}},
                {{"name":"Ringmaster-1.2.0{}","browser_download_url":"https://x/r.zip"}}]}}"#,
            asset_suffix()
        );
        let r = parse_latest(&json).unwrap();
        assert_eq!(r.version, "1.2.0");
        assert_eq!(r.zip, "https://x/r.zip");
        assert!(parse_latest(r#"{"tag_name":"v1.2.0","assets":[]}"#).is_err());
        assert!(parse_latest(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_latest("<html>").is_err());
    }

    #[test]
    fn newer_by_number() {
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(is_newer("1.1.1", "1.1.0"));
        assert!(!is_newer("1.1.0", "1.1.0"));
        assert!(!is_newer("1.0.9", "1.1.0"));
    }

    #[cfg(target_os = "macos")]
    fn fake_app(dir: &Path, id: &str, version: &str) -> PathBuf {
        let app = dir.join("Ringmaster.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>"#
            ),
        )
        .unwrap();
        std::fs::write(app.join("Contents/MacOS/ring"), "#!/bin/sh\n").unwrap();
        app
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_download_must_be_ringmaster_of_that_version() {
        let d = temp("check");
        let other = fake_app(&d.join("a"), "com.example.other", "1.2.0");
        assert!(
            check_app(&other, "1.2.0")
                .unwrap_err()
                .contains("not Ringmaster")
        );
        let old = fake_app(&d.join("b"), BUNDLE_ID, "1.1.0");
        assert!(check_app(&old, "1.2.0").unwrap_err().contains("1.1.0"));
        // Right id and version, but never signed: refused.
        let unsigned = fake_app(&d.join("c"), BUNDLE_ID, "1.2.0");
        assert!(
            check_app(&unsigned, "1.2.0")
                .unwrap_err()
                .contains("signature")
        );
        let _ = std::fs::remove_dir_all(d);
    }

    /// The whole install against a real release, into a temp folder
    /// (needs the network: only with RING_UPDATE_LIVE=1).
    #[test]
    #[cfg(target_os = "macos")]
    fn installs_a_real_release_when_asked() {
        if std::env::var("RING_UPDATE_LIVE").is_err() {
            return;
        }
        let d = temp("live");
        let app = fake_app(&d.join("Applications"), BUNDLE_ID, "0.9.0");
        let r = Release {
            version: "1.0.0".into(),
            zip: format!(
                "https://github.com/SDH4114/ringmaster/releases/download/v1.0.0/Ringmaster-1.0.0{}",
                asset_suffix()
            ),
        };
        install(&r, &app, &d.join("work")).unwrap();
        assert_eq!(
            plist_value(&app, "CFBundleShortVersionString").as_deref(),
            Some("1.0.0")
        );
        assert!(!d.join("work").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn swap_puts_the_new_app_in_place() {
        let d = temp("swap");
        let app = fake_app(&d.join("Applications"), BUNDLE_ID, "1.1.0");
        let new = fake_app(&d.join("dl"), BUNDLE_ID, "1.2.0");
        swap(&app, &new).unwrap();
        assert_eq!(
            plist_value(&app, "CFBundleShortVersionString").as_deref(),
            Some("1.2.0")
        );
        assert!(!new.exists());
        // Nothing left beside it.
        let left: Vec<_> = std::fs::read_dir(d.join("Applications")).unwrap().collect();
        assert_eq!(left.len(), 1);
        // A missing download changes nothing.
        assert!(swap(&app, &d.join("nope.app")).is_err());
        assert!(app.join("Contents/MacOS/ring").is_file());
        let _ = std::fs::remove_dir_all(d);
    }
}
