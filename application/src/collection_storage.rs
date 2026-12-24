//! Scratch files are disposable only after their source batch is committed.
use anyhow::{ensure, Result};
use sqlx::PgPool;
use std::path::Path;
use uuid::Uuid;

pub async fn cleanup_committed(pool: &PgPool) -> Result<u64> {
    let root = crate::tenants::staging_root()?;
    let batches: Vec<(Uuid, String)> = sqlx::query_as(&crate::tenants::sql(
        "SELECT run_id,source_id FROM collection.batches WHERE status='Committed'",
    ))
    .fetch_all(pool)
    .await?;
    let mut bytes = 0;
    for (run, source) in batches {
        bytes += cleanup_source(&root.join(run.to_string()), &source)?;
    }
    Ok(bytes)
}

pub fn cleanup_source(directory: &Path, source: &str) -> Result<u64> {
    ensure!(
        !source.is_empty()
            && source
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        "Invalid cleanup source"
    );
    let metadata = match std::fs::symlink_metadata(directory) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "Staging directory must not be a symlink"
    );
    let mut bytes = 0;
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let own = name == format!("{source}.jsonl") || name.starts_with(&format!("{source}-"));
        if own && (name.ends_with(".jsonl") || name.ends_with(".partial")) {
            let length = entry.metadata()?.len();
            std::fs::remove_file(entry.path())?;
            bytes += length;
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_only_removes_committed_source_scratch() -> Result<()> {
        let root = std::env::temp_dir().join(format!("sam-storage-{}", Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        for file in [
            "defender_devices.jsonl",
            "defender_devices-one.jsonl",
            "defender_devices-two.partial",
            "defender_software_evidence-one.jsonl",
            "m365.jsonl",
            "m365-day.jsonl",
            "m365-unfinished.partial",
            "m365_other-day.jsonl",
            "notes.txt",
        ] {
            std::fs::write(root.join(file), b"saved")?;
        }
        assert!(cleanup_source(&root, "../unsafe").is_err());
        assert!(cleanup_source(&root, "m365/../unsafe").is_err());
        assert!(cleanup_source(&root, "m365\\unsafe").is_err());
        assert_eq!(cleanup_source(&root, "m365")?, 15);
        assert_eq!(std::fs::read(root.join("m365_other-day.jsonl"))?, b"saved");
        assert_eq!(
            std::fs::read(root.join("defender_devices.jsonl"))?,
            b"saved"
        );
        assert_eq!(cleanup_source(&root, "m365")?, 0);
        assert_eq!(cleanup_source(&root, "defender_devices")?, 15);
        assert_eq!(
            std::fs::read(root.join("defender_software_evidence-one.jsonl"))?,
            b"saved"
        );
        assert_eq!(std::fs::read(root.join("notes.txt"))?, b"saved");
        assert_eq!(cleanup_source(&root, "defender_devices")?, 0);
        std::fs::remove_file(root.join("defender_software_evidence-one.jsonl"))?;
        std::fs::remove_file(root.join("m365_other-day.jsonl"))?;
        std::fs::remove_file(root.join("notes.txt"))?;
        std::fs::remove_dir(root)?;
        Ok(())
    }
}
