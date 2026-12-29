//! Anonymous release checks and approval-only installs isolated from proxy traffic.
mod install;
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use reqwest::blocking::Client;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::branding::REPOSITORY_URL;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Clone, Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
    size: u64,
}

fn packages(os: &str, arch: &str) -> &'static [&'static str] {
    match (os, arch) {
        ("macos", "aarch64" | "x86_64") => &["macos-universal.dmg"],
        ("windows", "x86_64") => &["windows-x64.msi", "windows-x64-portable.zip"],
        ("windows", "aarch64") => &["windows-arm64.msi", "windows-arm64-portable.zip"],
        ("linux", "x86_64") => &[
            "linux-x86_64.AppImage",
            "linux-x86_64.deb",
            "linux-x86_64.rpm",
        ],
        ("linux", "aarch64") => &[
            "linux-aarch64.AppImage",
            "linux-aarch64.deb",
            "linux-aarch64.rpm",
        ],
        _ => &[],
    }
}

fn installed_formats() -> &'static [&'static str] {
    let formats = packages(std::env::consts::OS, std::env::consts::ARCH);
    if formats.is_empty() {
        return formats;
    }
    #[cfg(target_os = "linux")]
    {
        if install::appimage_path().is_some() {
            return &formats[..1];
        }
        if Path::new("/usr/bin/dpkg").is_file() {
            return &formats[1..2];
        }
        if Path::new("/usr/bin/rpm").is_file() {
            return &formats[2..];
        }
        &formats[1..]
    }
    #[cfg(windows)]
    {
        let msi = std::env::current_exe().is_ok_and(|exe| {
            ["ProgramFiles", "ProgramW6432"]
                .iter()
                .filter_map(std::env::var_os)
                .any(|root| exe.starts_with(root))
        });
        if msi { &formats[..1] } else { &formats[1..] }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    formats
}

#[derive(Default)]
enum Status {
    #[default]
    Idle,
    Current,
    Available(Version, Vec<Asset>),
    Installed(Version),
    Failed(String),
}

fn select(release: Release, current: &str, formats: &[&str]) -> Result<Status, String> {
    let version = release
        .tag_name
        .strip_prefix('v')
        .and_then(|s| Version::parse(s).ok())
        .ok_or("Invalid GitHub release tag.")?;
    if release.draft || release.prerelease || !version.pre.is_empty() || !version.build.is_empty() {
        return Err("Expected a stable GitHub release.".into());
    }
    if !version
        .cmp_precedence(&Version::parse(current).unwrap())
        .is_gt()
    {
        return Ok(Status::Current);
    }
    let assets = formats
        .iter()
        .filter_map(|format| {
            let name = format!("perseid-{version}-{format}");
            release
                .assets
                .iter()
                .find(|asset| {
                    asset.name == name
                        && (1..=MAX_PACKAGE).contains(&asset.size)
                        && asset
                            .digest
                            .as_deref()
                            .and_then(|d| d.strip_prefix("sha256:"))
                            .is_some_and(|hash| {
                                hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                            })
                })
                .cloned()
        })
        .collect();
    Ok(Status::Available(version, assets))
}

fn client(seconds: u64) -> Result<Client, String> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .user_agent(concat!("Perseid/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(seconds))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 4
                && matches!(
                    attempt.url().host_str(),
                    Some(
                        "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|e| e.to_string())
}

fn check() -> Result<Status, String> {
    let repo = REPOSITORY_URL.trim_start_matches("https://github.com/");
    let response = client(20)?
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .send()
        .map_err(|e| e.to_string())?;
    match response.status().as_u16() {
        200 => {}
        404 => return Err("No public stable release found.".into()),
        403 | 429 => return Err("GitHub denied the check. Try again later.".into()),
        status => return Err(format!("GitHub returned HTTP {status}.")),
    }
    let release = serde_json::from_reader(response.take(1024 * 1024))
        .map_err(|_| "Could not read the GitHub release.")?;
    select(release, CURRENT, installed_formats())
}

fn save(reader: impl Read, asset: &Asset, folder: &Path) -> std::io::Result<PathBuf> {
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    let mut hash = Sha256::new();
    let mut stream = reader.take(asset.size + 1);
    let mut buffer = [0; 32768];
    let mut size = 0;
    loop {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        file.write_all(&buffer[..count])?;
        size += count as u64;
    }
    use std::fmt::Write as _;
    let mut digest = String::from("sha256:");
    for byte in hash.finalize() {
        write!(digest, "{byte:02x}").unwrap();
    }
    if size != asset.size || asset.digest.as_ref() != Some(&digest) {
        return Err(std::io::Error::other(
            "Package size or SHA-256 mismatch. Download discarded.",
        ));
    }
    let path = folder.join(&asset.name);
    file.persist_noclobber(&path)?;
    Ok(path)
}

fn fetch(version: &Version, asset: &Asset) -> Result<reqwest::blocking::Response, String> {
    let response = client(300)?
        .get(format!(
            "{REPOSITORY_URL}/releases/download/v{version}/{}",
            asset.name
        ))
        .send()
        .map_err(|e| e.without_url().to_string())?;
    if response.status() != 200 {
        return Err(format!("Download failed (HTTP {}).", response.status()));
    }
    Ok(response)
}

// A previous download is only a candidate. Copy through the same bounded
// verifier as a fresh response so installers never run from Downloads.
fn prepare<R: Read>(
    asset: &Asset,
    cache: &Path,
    downloads: Option<&Path>,
    staging: &Path,
    fetch: impl FnOnce() -> Result<R, String>,
) -> Result<PathBuf, String> {
    for folder in std::iter::once(cache).chain(downloads) {
        let candidate = folder.join(&asset.name);
        if candidate
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == asset.size)
            && let Ok(file) = std::fs::File::open(candidate)
            && let Ok(path) = save(file, asset, staging)
        {
            return Ok(path);
        }
    }
    let verified = save(fetch()?, asset, staging).map_err(|e| e.to_string())?;
    // Keep a verified copy for an interrupted or declined OS install.
    let cached = cache.join(&asset.name);
    if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(cache)
        && let Ok(mut source) = std::fs::File::open(&verified)
        && std::io::copy(&mut source, &mut tmp).is_ok()
    {
        let _ = tmp.persist(cached);
    }
    Ok(verified)
}

fn install_update(version: &Version, asset: &Asset) -> Result<(), String> {
    let cache = dirs::cache_dir()
        .ok_or("Update cache unavailable.")?
        .join("perseid/updates");
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let staging = tempfile::tempdir_in(&cache).map_err(|e| e.to_string())?;
    let package = prepare(
        asset,
        &cache,
        dirs::download_dir().as_deref(),
        staging.path(),
        || fetch(version, asset),
    )?;
    install::apply(&package).map_err(|e| format!("Installation did not complete. {e}"))?;
    let _ = std::fs::remove_file(cache.join(&asset.name));
    Ok(())
}

const AUTO_KEY: &str = "perseid.updates.automatic";
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Default)]
pub(super) struct Updates {
    status: Status,
    pending: Option<Receiver<Status>>,
    automatic: bool,
    next_check: Option<Instant>,
    prompt: bool,
    installing: bool,
}

impl Updates {
    pub fn new(storage: Option<&dyn eframe::Storage>) -> Self {
        let automatic = storage.and_then(|s| s.get_string(AUTO_KEY)).as_deref() != Some("false");
        Self {
            automatic,
            ..Default::default()
        }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string(AUTO_KEY, self.automatic.to_string());
    }

    fn start(&mut self, ctx: &egui::Context, task: impl FnOnce() -> Status + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(task());
            ctx.request_repaint();
        });
    }

    fn check_now(&mut self, ctx: &egui::Context) {
        self.next_check = Some(Instant::now() + INTERVAL);
        self.start(ctx, || check().unwrap_or_else(Status::Failed));
    }

    fn due(&self, now: Instant) -> bool {
        self.automatic
            && self.pending.is_none()
            && !self.prompt
            && !matches!(self.status, Status::Installed(_))
            && self.next_check.is_none_or(|next| now >= next)
    }

    fn poll(&mut self, about_open: bool) {
        if let Some(rx) = &self.pending {
            let status = match rx.try_recv() {
                Ok(status) => status,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Status::Failed("Update interrupted.".into()),
            };
            self.prompt = !about_open
                && (self.installing
                    || (self.automatic
                        && matches!(&status, Status::Available(_, assets) if !assets.is_empty())));
            self.status = status;
            self.pending = None;
            self.installing = false;
        }
    }

    pub fn tick(&mut self, ctx: &egui::Context, about_open: bool) {
        self.poll(about_open);
        if self.due(Instant::now()) {
            self.check_now(ctx);
        }
        if about_open {
            self.prompt = false;
        }
        if self.prompt {
            let mut open = true;
            egui::Window::new("Perseid update")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    self.controls(ui);
                    if !self.installing
                        && ui
                            .button(if matches!(self.status, Status::Available(..)) {
                                "Later"
                            } else {
                                "Close"
                            })
                            .clicked()
                    {
                        self.prompt = false;
                    }
                });
            self.prompt &= open;
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.automatic,
            "Automatically check GitHub for updates",
        );
        self.controls(ui);
        if self.pending.is_none()
            && !matches!(self.status, Status::Installed(_))
            && ui.button("Check for updates on GitHub").clicked()
        {
            self.check_now(ui.ctx());
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if self.installing {
                    "Preparing, verifying and installing the update…"
                } else {
                    "Checking GitHub…"
                });
            });
            return;
        }
        let mut selected = None;
        match &self.status {
            Status::Idle => {}
            Status::Current => {
                ui.label("You’re up to date.");
            }
            Status::Failed(reason) => {
                ui.label(reason);
            }
            Status::Installed(version) => {
                ui.strong(format!("Perseid {version} installed"));
                ui.label("Save your work, then quit and reopen Perseid to use the update.");
            }
            Status::Available(version, assets) => {
                ui.strong(format!("Perseid {version} is available"));
                ui.hyperlink_to(
                    "Release notes",
                    format!("{REPOSITORY_URL}/releases/tag/v{version}"),
                );
                if assets.is_empty() {
                    ui.label("No verifiable package for this device. See release notes.");
                } else {
                    ui.label("Perseid will reuse a verified copy or fetch the update from GitHub. Your system may request permission.");
                    if assets.len() > 1 {
                        ui.weak("Choose your current installation format.");
                    }
                    for asset in assets {
                        let format = if asset.name.ends_with(".zip") {
                            "portable ZIP"
                        } else {
                            asset.name.rsplit('.').next().unwrap_or_default()
                        };
                        if ui.button(format!("Install update ({format})")).clicked() {
                            selected = Some((version.clone(), asset.clone()));
                        }
                    }
                }
            }
        }
        if let Some((version, asset)) = selected {
            self.installing = true;
            self.start(ui.ctx(), move || match install_update(&version, &asset) {
                Ok(()) => Status::Installed(version),
                Err(reason) => Status::Failed(reason),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package() -> Asset {
        Asset {
            name: "perseid-0.10.0-windows-arm64.msi".into(),
            size: 3,
            digest: Some(
                "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            ),
        }
    }

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![package()],
        }
    }

    #[test]
    fn auto_checks_obey_preference_schedule_and_require_approval() {
        let now = Instant::now();
        assert!(!Updates::default().due(now));
        let mut updates = Updates::new(None);
        assert!(updates.due(now));
        updates.next_check = Some(now + INTERVAL);
        assert!(!updates.due(now));
        assert!(updates.due(now + INTERVAL));
        let (tx, rx) = mpsc::channel();
        updates.pending = Some(rx);
        assert!(!updates.due(now + INTERVAL));
        tx.send(Status::Available(Version::new(0, 10, 0), vec![package()]))
            .unwrap();
        updates.poll(false);
        assert!(updates.prompt);
        assert!(!updates.installing && updates.pending.is_none());
        assert!(!updates.due(now + INTERVAL));
        updates.prompt = false;
        updates.automatic = false;
        assert!(!updates.due(now + INTERVAL));
    }

    #[test]
    fn verified_local_and_cached_packages_never_fetch_again() {
        let cache = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let asset = package();
        let cached = cache.path().join(&asset.name);
        let existing = downloads.path().join(&asset.name);
        std::fs::write(&cached, b"bad").unwrap();
        std::fs::write(&existing, b"abc").unwrap();
        let offline = || -> Result<&[u8], String> { panic!("unexpected download") };
        let path = prepare(
            &asset,
            cache.path(),
            Some(downloads.path()),
            tmp.path(),
            offline,
        )
        .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"abc");
        assert_eq!(std::fs::read(existing).unwrap(), b"abc");
        let tmp = tempfile::tempdir().unwrap();
        assert!(prepare(&asset, cache.path(), None, tmp.path(), || Ok(&b"xyz"[..])).is_err());
        assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
        prepare(&asset, cache.path(), None, tmp.path(), || Ok(&b"abc"[..])).unwrap();
        let retry = tempfile::tempdir().unwrap();
        let path = prepare(&asset, cache.path(), None, retry.path(), offline).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"abc");
    }

    #[test]
    fn stable_versions_use_semver_and_exact_package_names() {
        let formats = packages("windows", "aarch64");
        let choose = |release| select(release, "0.9.0", formats);
        let Status::Available(_, assets) = choose(release("v0.10.0")).unwrap() else {
            panic!()
        };
        assert_eq!(assets.len(), 1);
        for tag in ["v0.9.0", "v0.8.9"] {
            assert!(matches!(choose(release(tag)), Ok(Status::Current)));
        }
        for tag in ["v0.10.0-beta.2", "v../other", "latest"] {
            assert!(choose(release(tag)).is_err());
        }
        assert!(
            choose(Release {
                draft: true,
                ..release("v0.10.0")
            })
            .is_err()
        );
        assert!(
            choose(Release {
                prerelease: true,
                ..release("v0.10.0")
            })
            .is_err()
        );
        let mut invalid = release("v0.10.0");
        invalid.assets[0].digest = None;
        invalid.assets.push(Asset {
            name: "../perseid-0.10.0-windows-arm64.msi".into(),
            ..package()
        });
        assert!(matches!(choose(invalid),Ok(Status::Available(_, a)) if a.is_empty()));
        assert!(
            matches!(select(release("v0.10.0"),"0.9.0",packages("windows","x86_64")),Ok(Status::Available(_,a)) if a.is_empty())
        );
    }

    #[test]
    fn desktop_matrix_covers_eleven_packages() {
        let mut all = std::collections::HashSet::<&str>::new();
        for os in ["windows", "linux", "macos"] {
            for arch in ["x86_64", "aarch64"] {
                all.extend(packages(os, arch));
            }
        }
        assert_eq!(all.len(), 11);
        assert_eq!(packages("macos", "aarch64"), packages("macos", "x86_64"));
        assert!(packages("linux", "x86").is_empty());
    }

    #[test]
    fn verifies_before_saving_and_never_replaces_files() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        for data in ["ab", "abcde", "xyz"] {
            assert!(save(data.as_bytes(), &package(), folder).is_err());
            assert_eq!(folder.read_dir().unwrap().count(), 0);
        }
        let path = save("abc".as_bytes(), &package(), folder).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        std::fs::write(&path, b"existing").unwrap();
        assert!(save("abc".as_bytes(), &package(), folder).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"existing");
    }
}
