//! User-initiated, anonymous GitHub downloads isolated from proxy traffic.
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::Duration,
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

#[derive(Default)]
enum Status {
    #[default]
    Idle,
    Current,
    Available(Version, Vec<Asset>),
    Saved(PathBuf),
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
    select(
        release,
        CURRENT,
        packages(std::env::consts::OS, std::env::consts::ARCH),
    )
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

fn download(version: Version, asset: Asset) -> Result<Status, String> {
    let folder = dirs::download_dir().ok_or("Unable to locate Downloads.")?;
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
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
    save(response, &asset, &folder)
        .map(Status::Saved)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("{} already exists in Downloads.", asset.name)
            } else {
                e.to_string()
            }
        })
}

#[derive(Default)]
pub(super) struct Updates {
    status: Status,
    pending: Option<(&'static str, Receiver<Status>)>,
}

impl Updates {
    fn start(
        &mut self,
        ui: &egui::Ui,
        label: &'static str,
        task: impl FnOnce() -> Result<Status, String> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ui.ctx().clone();
        self.pending = Some((label, rx));
        std::thread::spawn(move || {
            let _ = tx.send(task().unwrap_or_else(Status::Failed));
            ctx.request_repaint();
        });
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        if let Some((label, rx)) = &self.pending {
            match rx.try_recv() {
                Ok(status) => self.status = status,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(*label);
                    });
                    return;
                }
                Err(_) => self.status = Status::Failed("Update interrupted.".into()),
            }
            self.pending = None;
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
            Status::Saved(path) => {
                ui.label(format!("SHA-256 verified. Saved to {}", path.display()));
                ui.weak("Close Perseid before installing the downloaded package.");
            }
            Status::Available(version, assets) => {
                ui.strong(format!("Perseid {version} is available"));
                ui.hyperlink_to(
                    "Release notes",
                    format!("{REPOSITORY_URL}/releases/tag/v{version}"),
                );
                if assets.is_empty() {
                    ui.label("No verifiable package for this device. See release notes.");
                }
                for asset in assets {
                    if ui
                        .button(format!(
                            "Download {} ({:.1} MB)",
                            asset.name,
                            asset.size as f64 / 1e6
                        ))
                        .clicked()
                    {
                        selected = Some((version.clone(), asset.clone()));
                    }
                }
            }
        }
        if let Some((version, asset)) = selected {
            self.start(
                ui,
                "Downloading to Downloads and verifying SHA-256…",
                move || download(version, asset),
            );
        } else if ui.button("Check for updates on GitHub").clicked() {
            self.start(ui, "Checking GitHub…", check);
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
