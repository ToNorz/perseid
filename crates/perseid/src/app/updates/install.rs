//! Install only a verified, explicitly approved, platform-matching release.
//! Never terminate the running session or bypass OS authorization.
use std::{io, path::Path, process::Command};

fn run(command: &mut Command) -> io::Result<()> {
    let output = command.output()?;
    if output.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(format!(
        "{} returned {}. {}",
        command.get_program().to_string_lossy(),
        output.status,
        message.trim().chars().take(300).collect::<String>()
    )))
}

#[cfg(target_os = "macos")]
pub(super) fn apply(package: &Path) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let bundle = exe
        .ancestors()
        .nth(3)
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "app")
                && path.join("Contents/MacOS/perseid") == exe
        })
        .ok_or_else(|| io::Error::other("Run the installed Perseid.app to update it."))?;
    install_bundle(package, bundle)
}

#[cfg(target_os = "macos")]
fn install_bundle(package: &Path, bundle: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let staging = tempfile::tempdir_in(bundle.parent().unwrap())?;
    let replacement = staging.path().join("Perseid.app");
    let mount = tempfile::tempdir()?;
    run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-readonly", "-nobrowse", "-mountpoint"])
        .arg(mount.path())
        .arg(package))?;
    let copy = run(Command::new("/usr/bin/ditto")
        .arg(mount.path().join("Perseid.app"))
        .arg(&replacement));
    let detach = run(Command::new("/usr/bin/hdiutil")
        .arg("detach")
        .arg(mount.path()));
    copy?;
    detach?;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&replacement))?;
    if !replacement.join("Contents/MacOS/perseid").is_file() {
        return Err(io::Error::other(
            "Missing Perseid executable in the update.",
        ));
    }
    // Both directories are on the same volume. A failed swap leaves the
    // existing bundle untouched, and the staging directory owns the old copy.
    let from = CString::new(replacement.as_os_str().as_bytes())?;
    let to = CString::new(bundle.as_os_str().as_bytes())?;
    // SAFETY: both C strings are live and NUL terminated for the syscall.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn appimage_path() -> Option<std::path::PathBuf> {
    let target = std::path::PathBuf::from(std::env::var_os("APPIMAGE")?);
    let mount = std::path::PathBuf::from(std::env::var_os("APPDIR")?);
    // Do not replace a parent application's image via inherited variables.
    (target.is_absolute()
        && target.is_file()
        && !target.is_symlink()
        && mount.is_absolute()
        && std::env::current_exe().ok()?.starts_with(mount))
    .then_some(target)
}

#[cfg(target_os = "linux")]
pub(super) fn apply(package: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if package.extension().is_some_and(|ext| ext == "AppImage") {
        let target = appimage_path()
            .ok_or_else(|| io::Error::other("Run Perseid from its AppImage to update it."))?;
        let mut staged = tempfile::NamedTempFile::new_in(target.parent().unwrap())?;
        io::copy(&mut std::fs::File::open(package)?, &mut staged)?;
        staged
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o755))?;
        staged.as_file().sync_all()?;
        staged.persist(target)?;
        return Ok(());
    }
    let mut command = Command::new("/usr/bin/pkexec");
    if package.extension().is_some_and(|ext| ext == "deb") {
        command.args(["/usr/bin/dpkg", "--install"]);
    } else if package.extension().is_some_and(|ext| ext == "rpm") {
        command.args(["/usr/bin/rpm", "--upgrade"]);
    } else {
        return Err(io::Error::other("Unsupported Linux package."));
    }
    run(command.arg(package))
}

#[cfg(windows)]
pub(super) fn apply(package: &Path) -> io::Result<()> {
    let system = std::path::PathBuf::from(
        std::env::var_os("SystemRoot")
            .ok_or_else(|| io::Error::other("Windows system directory unavailable."))?,
    )
    .join("System32");
    if package.extension().is_some_and(|ext| ext == "msi") {
        let status = Command::new(system.join("msiexec.exe"))
            .arg("/i")
            .arg(package)
            .arg("/norestart")
            .status()?;
        return match status.code() {
            Some(0 | 3010) => Ok(()),
            _ => Err(io::Error::other(format!(
                "Windows Installer returned {status}."
            ))),
        };
    }
    let exe = std::env::current_exe()?;
    let staging = tempfile::tempdir_in(exe.parent().unwrap())?;
    run(Command::new(system.join("tar.exe"))
        .arg("-xf")
        .arg(package)
        .arg("-C")
        .arg(staging.path())
        .arg("perseid.exe"))?;
    let new = staging.path().join("perseid.exe");
    if !new.is_file() || new.is_symlink() {
        return Err(io::Error::other("Missing executable in portable update."));
    }
    let backup = staging.path().join("previous.exe");
    std::fs::rename(&exe, &backup)?;
    if let Err(err) = std::fs::rename(&new, &exe) {
        if std::fs::rename(&backup, &exe).is_err() {
            let dir = staging.keep();
            return Err(io::Error::other(format!(
                "Restore previous.exe from {}",
                dir.display()
            )));
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(super) fn apply(_: &Path) -> io::Result<()> {
    Err(io::Error::other("Unsupported platform."))
}
