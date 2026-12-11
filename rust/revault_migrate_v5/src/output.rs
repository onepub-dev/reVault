use revault_migration_format::ArtifactReader;
use std::{error::Error, fs::File, io::BufReader, path::Path};
use zeroize::Zeroizing;

/// Publish only a complete authenticated artifact, without replacing any destination.
pub(super) fn write_verified(
    output: &Path,
    passphrase: &[u8],
    export: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = tempfile::tempdir_in(parent)?;
    let staged = tempfile::TempPath::try_from_path(directory.path().join("export"))?;
    export(&staged)?;
    let file = File::open(&staged)?;
    file.sync_all()?;
    let mut reader = ArtifactReader::new(BufReader::new(file), passphrase)?;
    while let Some((_, frame)) = reader.next_frame()? {
        drop(Zeroizing::new(frame));
    }
    if !reader.is_complete() {
        return Err("incomplete encrypted export".into());
    }
    drop(reader);
    staged.persist_noclobber(output)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}
