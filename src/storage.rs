use crate::{model::Snapshot, AppResult};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuntimeState {
    pub schema_version: u32,
    pub instance_id: Option<String>,
    pub snapshot: Snapshot,
    /// Durable ownership ledger: write before advertising, so a crash cannot
    /// leave discovery topics which we no longer know how to remove.
    pub discovery_topics: BTreeSet<String>,
    pub retained_discovery_topics: BTreeSet<String>,
    pub forgotten_monitors: BTreeSet<String>,
    pub availability_topics: BTreeSet<String>,
}
impl RuntimeState {
    pub fn load(path: &Path) -> AppResult<Self> {
        if !path.exists() {
            return Ok(Self {
                schema_version: 1,
                ..Self::default()
            });
        }
        if fs::metadata(path)?.len() > 2 * 1024 * 1024 {
            return Err("Runtime state exceeds the 2 MiB limit".into());
        }
        let value: Self = serde_json::from_slice(&fs::read(path)?)?;
        if value.schema_version != 1 {
            return Err(
                "Unsupported runtime state schema; preserve the file before resetting it".into(),
            );
        }
        if value.discovery_topics.len() > 2048
            || !value
                .retained_discovery_topics
                .is_subset(&value.discovery_topics)
            || value.snapshot.monitors.len() > 64
            || value.forgotten_monitors.len() > 512
            || value.availability_topics.len() > 64
        {
            return Err("Runtime registry exceeds its configured safety bounds".into());
        }
        Ok(value)
    }
    pub fn save(&self, path: &Path) -> AppResult<()> {
        atomic_json(path, self)
    }
}

pub fn atomic_json(path: &Path, value: &impl Serialize) -> AppResult<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".displaymqtt-{}-{:016x}.tmp",
        std::process::id(),
        rand::random::<u64>()
    ));
    let result: AppResult<()> = (|| {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        serde_json::to_writer_pretty(&mut file, value)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        replace(&temporary, path)?;
        #[cfg(unix)]
        {
            fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(not(windows))]
fn replace(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn replace(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // REPLACE_EXISTING | WRITE_THROUGH; both names are on the same filesystem.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0x1 | 0x8) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
