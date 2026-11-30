//! What a sub-agent on a separate computer hands back: on each report, its `outputs/` folder is
//! copied from its computer (relative to where `computer_run` starts, `/root`) to its parent's
//! working directory at `subagents/<name>-<short id>/`, replacing the copy of its previous report.
//!
//! Only plain files and folders are copied, at most [`MAX_BYTES`] in all. The copy is put together
//! beside its destination and renamed into place, so the parent never sees half of it. Copies of
//! one sub-agent are made one at a time, and a report of an earlier run never replaces the copy
//! of a later one.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use super::super::{AgentRecord, Supervisor};

/// The folder a sub-agent puts its results in.
pub(super) const DIR: &str = "outputs";
/// The folder in the parent's working directory the copies go to.
const PARENT_DIR: &str = "subagents";
/// The most a copy may hold.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// How deep folders may nest.
const MAX_DEPTH: usize = 32;

/// By sub-agent: held while its outputs are copied, with when the run whose copy is in place
/// settled (epoch milliseconds).
static PUBLISHED: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<i64>>>>> =
    LazyLock::new(Mutex::default);

/// Forgets a deleted sub-agent's copies.
pub(super) fn forget(id: &str) {
    PUBLISHED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(id);
}

/// Copies the sub-agent's `outputs/` to the working directory of `parent_home` (the agent whose
/// working directory its parent uses) for the report of the run that settled at `settled_at`, and
/// returns the line that report gets about it.
pub(super) async fn collect(
    agents: &Supervisor,
    child: &AgentRecord,
    parent_home: &str,
    settled_at: i64,
) -> String {
    let folder = folder_name(&child.name, &child.id);
    let shown = format!("{PARENT_DIR}/{folder}/");
    let slot = Arc::clone(
        PUBLISHED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(child.id.clone())
            .or_default(),
    );
    let mut published = slot.lock().await;
    if *published > settled_at {
        return format!(
            "[A later report's copy of its {DIR}/ folder is already in {shown}, so this one's was \
             not copied.]"
        );
    }
    let copied = copy(agents, child, parent_home, &folder).await;
    if copied == Ok(true) {
        *published = settled_at;
    }
    drop(published);
    match copied {
        Ok(true) => format!(
            "[Its {DIR}/ folder was copied to {shown} in your working directory, replacing any \
             earlier copy.]"
        ),
        Ok(false) => format!("[It left nothing in {DIR}/, so nothing was copied to {shown}.]"),
        Err(error) => {
            tracing::warn!(agent = %child.id, %error, "could not copy a sub-agent's outputs");
            failed_to(&shown, &error)
        }
    }
}

/// The line a report gets when the outputs could not even be looked for.
pub(super) fn failed(child: &AgentRecord, error: &str) -> String {
    let shown = format!("{PARENT_DIR}/{}/", folder_name(&child.name, &child.id));
    failed_to(&shown, error)
}

fn failed_to(shown: &str, error: &str) -> String {
    let error: String = error.chars().filter(|c| !c.is_control()).collect();
    format!("[Its {DIR}/ folder could not be copied to {shown}: {error}]")
}

async fn copy(
    agents: &Supervisor,
    child: &AgentRecord,
    parent_home: &str,
    folder: &str,
) -> Result<bool, String> {
    let budget = usize::try_from(MAX_BYTES).unwrap_or(usize::MAX);
    let archive = agents
        .computers()
        .archive(&child.id, DIR, budget)
        .await
        .map_err(|error| error.to_string())?;
    let Some(archive) = archive else {
        return Ok(false);
    };
    let parent = agents.agent_dir(parent_home).join("work").join(PARENT_DIR);
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || {
        place(&archive, &parent, &folder)
            .map(|()| true)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Unpacks the outputs in `parent/.<folder>.partial`, then renames that to `parent/<folder>`.
fn place(archive: &[u8], parent: &Path, folder: &str) -> io::Result<()> {
    if fs::symlink_metadata(parent).is_ok_and(|meta| !meta.is_dir()) {
        return Err(io::Error::other(format!(
            "{PARENT_DIR} in your working directory is not a folder"
        )));
    }
    fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".{folder}.partial"));
    remove(&staging)?;
    fs::create_dir(&staging)?;
    let mut left = MAX_BYTES;
    let filled = (|| {
        unpack(archive, &staging, &mut left)?;
        let dest = parent.join(folder);
        remove(&dest)?;
        fs::rename(&staging, &dest)
    })();
    if filled.is_err()
        && let Err(error) = remove(&staging)
    {
        tracing::warn!(path = %staging.display(), %error, "could not remove a partial copy");
    }
    filled
}

/// Unpacks the regular files and folders under `outputs/` in a tar archive into `dest`.
fn unpack(archive: &[u8], dest: &Path, left: &mut u64) -> io::Result<()> {
    let mut archive = tar::Archive::new(archive);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(relative) = inside(&path) else {
            continue;
        };
        let target = dest.join(&relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&target)?;
        } else if kind.is_file() {
            take(left, entry.size())?;
            if let Some(dir) = target.parent() {
                fs::create_dir_all(dir)?;
            }
            remove(&target)?;
            io::copy(&mut entry, &mut fs::File::create(&target)?)?;
        }
    }
    Ok(())
}

/// The part of an archive path below `outputs/`, when it has one and stays inside it.
fn inside(path: &Path) -> Option<PathBuf> {
    let mut components = path
        .components()
        .filter(|component| *component != Component::CurDir);
    if components.next()? != Component::Normal(DIR.as_ref()) {
        return None;
    }
    let mut relative = PathBuf::new();
    for component in components {
        match component {
            Component::Normal(part) => relative.push(part),
            _ => return None,
        }
    }
    (relative.components().count() > 0 && relative.components().count() <= MAX_DEPTH)
        .then_some(relative)
}

fn take(left: &mut u64, size: u64) -> io::Result<()> {
    *left = left.checked_sub(size).ok_or_else(|| {
        io::Error::other(format!(
            "{DIR}/ holds more than {} MiB",
            MAX_BYTES / (1024 * 1024)
        ))
    })?;
    Ok(())
}

/// Removes a file, link or folder, if there is one. Links are removed, never followed.
fn remove(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// `<name>-<short id>`, the name cut to letters, digits and dashes; just the short id when nothing
/// of the name is left.
fn folder_name(name: &str, id: &str) -> String {
    let mut short: Vec<char> = id
        .chars()
        .rev()
        .filter(char::is_ascii_hexdigit)
        .take(8)
        .collect();
    short.reverse();
    let short: String = short.into_iter().collect();
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        short
    } else {
        format!("{slug}-{short}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_folder() {
        let id = "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
        assert_eq!(
            folder_name("Find flaky tests", id),
            "find-flaky-tests-2e3f4a5b"
        );
        assert_eq!(folder_name("../..", id), "2e3f4a5b");
        assert_eq!(folder_name("Città: è già!", id), "citt-gi-2e3f4a5b");
    }

    #[test]
    fn keeps_archive_paths_inside_outputs() {
        let ok = |path: &str| inside(Path::new(path));
        assert_eq!(ok("outputs/a/b.txt"), Some(PathBuf::from("a/b.txt")));
        assert_eq!(ok("./outputs/b.txt"), Some(PathBuf::from("b.txt")));
        assert_eq!(ok("outputs"), None);
        assert_eq!(ok("outputs/../x"), None);
        assert_eq!(ok("other/x"), None);
        assert_eq!(ok("/outputs/x"), None);
    }

    #[test]
    fn unpacks_plain_files_and_replaces_the_earlier_copy() {
        let dir = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        for (path, body) in [
            ("outputs/report.md", "done"),
            ("outputs/nested/data.csv", "1,2"),
            ("elsewhere.txt", "not an output"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(u64::try_from(body.len()).unwrap());
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, path, body.as_bytes())
                .unwrap();
        }
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        builder
            .append_link(&mut link, "outputs/link", "/etc/passwd")
            .unwrap();
        let archive = builder.into_inner().unwrap();

        let parent = dir.path().join("parent/subagents");
        fs::create_dir_all(parent.join("scout-1/old")).unwrap();
        place(&archive, &parent, "scout-1").unwrap();
        let copy = parent.join("scout-1");
        assert_eq!(fs::read_to_string(copy.join("report.md")).unwrap(), "done");
        assert_eq!(
            fs::read_to_string(copy.join("nested/data.csv")).unwrap(),
            "1,2"
        );
        assert!(fs::symlink_metadata(copy.join("link")).is_err());
        assert!(!copy.join("old").exists());
        assert!(!dir.path().join("parent/subagents/elsewhere.txt").exists());
        assert!(!parent.join(".scout-1.partial").exists());
    }
}
