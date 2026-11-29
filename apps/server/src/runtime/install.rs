//! Installs the pinned pi release into `<runtime_dir>/pi/<version>/`.
//!
//! The archive is checked against a SHA-256 compiled into this binary, unpacked into a temp directory
//! beside the target and renamed into place, so a half-finished install is never used.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

/// The pi release this build runs. Bump it deliberately: the RPC protocol is a contract.
/// `just pi-checksums <version>` prints the table below for a new release.
pub const PI_VERSION: &str = "1.6.0";

/// `(target, sha256)` for each `pi-<target>.tar.gz` asset of [`PI_VERSION`].
const PI_ASSETS: &[(&str, &str)] = &[
    (
        "darwin-arm64",
        "6429287b7ae98d726ec577815d14fd680e7c587e89ecc5153b4a145dc4adba33",
    ),
    (
        "darwin-x64",
        "5b69cd87c3b00e74cce2d1499df3b7a1ec73632f11abf64696d110f0f4dc4192",
    ),
    (
        "linux-arm64",
        "5404547b9739be596d50ae7142c52535899e8e7dd37a7bace9be593e0355b468",
    ),
    (
        "linux-x64",
        "ef77dbe4379b3bdeb425a1e1b862fa3c915c255000dfe4965c98eee96a5765d1",
    ),
];

const RELEASES_URL: &str = "https://github.com/earendil-works/pi/releases/download";

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("pi has no release for {os}/{arch}; set TUTTOFARE_PI_BIN to a pi binary")]
    UnsupportedPlatform {
        os: &'static str,
        arch: &'static str,
    },
    #[error("could not download {url}: {source}")]
    Download {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("checksum mismatch for {asset}: expected {expected}, got {actual}")]
    Checksum {
        asset: String,
        expected: String,
        actual: String,
    },
    #[error("the archive has no pi/pi executable")]
    MissingExecutable,
    #[error("could not install pi into {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// The asset name and checksum for the platform this binary was built for.
fn current_asset() -> Result<(String, &'static str), InstallError> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let target = format!("{os}-{arch}");
    PI_ASSETS
        .iter()
        .find(|(name, _)| *name == target)
        .map(|(name, sha)| (format!("pi-{name}.tar.gz"), *sha))
        .ok_or(InstallError::UnsupportedPlatform {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        })
}

/// The directory a given version installs into.
#[must_use]
pub fn version_dir(runtime_dir: &Path, version: &str) -> PathBuf {
    runtime_dir.join("pi").join(version)
}

/// The executable inside an installed version.
#[must_use]
pub fn executable(install_dir: &Path) -> PathBuf {
    install_dir.join("pi")
}

/// Returns the pinned pi executable, downloading and verifying it first if needed.
///
/// # Errors
///
/// When this platform has no release, or the download, checksum or unpacking fails.
pub async fn ensure_installed(runtime_dir: &Path) -> Result<PathBuf, InstallError> {
    let target = version_dir(runtime_dir, PI_VERSION);
    let binary = executable(&target);
    if binary.is_file() {
        return Ok(binary);
    }
    let (asset, sha) = current_asset()?;
    let url = format!("{RELEASES_URL}/v{PI_VERSION}/{asset}");
    tracing::info!(version = PI_VERSION, %url, "downloading pi");
    let archive = download(&url).await?;
    let runtime_dir = runtime_dir.to_owned();
    let target_for_task = target.clone();
    tokio::task::spawn_blocking(move || {
        install_archive(&archive, &asset, sha, &runtime_dir, &target_for_task)
    })
    .await
    .map_err(|error| io_error(&target, std::io::Error::other(error)))??;
    tracing::info!(version = PI_VERSION, path = %binary.display(), "pi installed");
    Ok(binary)
}

async fn download(url: &str) -> Result<Vec<u8>, InstallError> {
    let wrap = |source| InstallError::Download {
        url: url.to_owned(),
        source,
    };
    let response = super::http_client(None)
        .map_err(wrap)?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(wrap)?;
    let mut bytes =
        Vec::with_capacity(usize::try_from(response.content_length().unwrap_or(0)).unwrap_or(0));
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk.map_err(wrap)?);
    }
    Ok(bytes)
}

/// Verifies `archive` and unpacks its `pi/` directory into `target`.
fn install_archive(
    archive: &[u8],
    asset: &str,
    expected_sha: &str,
    runtime_dir: &Path,
    target: &Path,
) -> Result<(), InstallError> {
    let actual = sha256_hex(archive);
    if actual != expected_sha {
        return Err(InstallError::Checksum {
            asset: asset.to_owned(),
            expected: expected_sha.to_owned(),
            actual,
        });
    }
    let parent = target.parent().unwrap_or(runtime_dir);
    std::fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    let staging = tempfile_dir(parent)?;
    // `unpack` refuses entries that escape the destination.
    tar::Archive::new(flate2::read::GzDecoder::new(archive))
        .unpack(staging.path())
        .map_err(|error| io_error(staging.path(), error))?;
    let unpacked = staging.path().join("pi");
    if !executable(&unpacked).is_file() {
        return Err(InstallError::MissingExecutable);
    }
    match std::fs::rename(&unpacked, target) {
        Ok(()) => Ok(()),
        // Another process finished the same install first.
        Err(_) if executable(target).is_file() => Ok(()),
        Err(error) => Err(io_error(target, error)),
    }
}

fn tempfile_dir(parent: &Path) -> Result<TempDir, InstallError> {
    let path = parent.join(format!(".install-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir(&path).map_err(|error| io_error(&path, error))?;
    Ok(TempDir(path))
}

/// Removes the staging directory however the install ends.
struct TempDir(PathBuf);

impl TempDir {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.0.display(), %error, "could not remove a pi staging directory");
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

fn io_error(path: &Path, source: std::io::Error) -> InstallError {
    InstallError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Reads a whole gzip stream; used by tests to build archives.
#[cfg(test)]
fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::GzEncoder::new(bytes, flate2::Compression::fast())
        .read_to_end(&mut out)
        .unwrap();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(u64::try_from(contents.len()).unwrap());
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, path, *contents).unwrap();
        }
        gzip(&builder.into_inner().unwrap())
    }

    #[test]
    fn installs_a_verified_archive() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = archive(&[("pi/pi", b"#!/bin/sh\n"), ("pi/theme/dark.json", b"{}")]);
        let target = version_dir(dir.path(), "9.9.9");
        install_archive(&bytes, "a", &sha256_hex(&bytes), dir.path(), &target).unwrap();
        assert!(executable(&target).is_file());
        assert!(target.join("theme/dark.json").is_file());
        // The staging directory is gone.
        let leftovers: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec!["9.9.9"]);
    }

    #[test]
    fn rejects_a_checksum_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = archive(&[("pi/pi", b"#!/bin/sh\n")]);
        let target = version_dir(dir.path(), "9.9.9");
        let error = install_archive(&bytes, "a", &"0".repeat(64), dir.path(), &target);
        assert!(matches!(error, Err(InstallError::Checksum { .. })));
        assert!(!target.exists());
    }

    #[test]
    fn rejects_an_archive_without_the_executable() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = archive(&[("other/pi", b"#!/bin/sh\n")]);
        let target = version_dir(dir.path(), "9.9.9");
        let error = install_archive(&bytes, "a", &sha256_hex(&bytes), dir.path(), &target);
        assert!(matches!(error, Err(InstallError::MissingExecutable)));
        assert!(!target.exists());
    }

    #[test]
    fn this_platform_has_a_pinned_asset() {
        // Tuttofare is built for macOS and Linux on arm64/x64; every one of them needs a checksum.
        if matches!(std::env::consts::OS, "macos" | "linux")
            && matches!(std::env::consts::ARCH, "aarch64" | "x86_64")
        {
            assert!(current_asset().is_ok());
        }
    }
}
