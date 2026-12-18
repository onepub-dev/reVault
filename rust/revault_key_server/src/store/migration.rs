//! Offline conversion into a new sibling directory. Never edit the source records.
use super::*;

fn require_regular(path: &Path) -> std::io::Result<()> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid());
    }
    Ok(())
}

fn copy_private(src: &Path, dst: &Path, key: &StorageKey) -> std::io::Result<()> {
    require_regular(src)?;
    fs::write(dst, key.encode(dst, &fs::read(src)?)?)
}

// Plain replay traditionally stops at an incomplete tail. During migration
// reject incomplete input instead of silently publishing a partial copy.
fn check_frames(path: &Path, magic: &[u8; 4], header_len: usize) -> std::io::Result<()> {
    require_regular(path)?;
    let mut f = File::open(path)?;
    let end = f.metadata()?.len();
    let mut header = vec![0; header_len];
    while f.stream_position()? < end {
        f.read_exact(&mut header)?;
        if &header[..4] != magic {
            return Err(invalid());
        }
        let n =
            u32::from_be_bytes(header[header_len - 8..header_len - 4].try_into().unwrap()) as usize;
        if n > 64 * 1024 * 1024 {
            return Err(invalid());
        }
        let mut bytes = vec![0; n];
        f.read_exact(&mut bytes)?;
        if checksum(&bytes).to_be_bytes() != header[header_len - 4..] {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Copy a stopped plaintext server into a new encrypted state directory.
/// The destination is published only after successful encrypted replay.
pub fn encrypt_state(mut config: ServerConfig, source: &Path) -> Result<(), StoreError> {
    let key = config.storage_key.clone();
    let dest = config.state_dir.clone();
    if !key.enabled() || dest.try_exists()? || !dest.is_absolute() {
        return Err(StoreError::Config(
            "migration requires a protected configuration and a new absolute state_dir".into(),
        ));
    }
    let parent = dest.parent().ok_or_else(invalid)?;
    let temporary = tempfile::tempdir_in(parent)?;
    let root = temporary.path();
    let exchanges = source.join("exchanges");
    let _lock = crate::exchange_store::lock_for_migration(&exchanges)?;
    let secret = source.join("server.secret");
    if fs::metadata(&secret)?.len() != 32 {
        return Err(invalid().into());
    }
    copy_private(&secret, &root.join("server.secret"), &key)?;
    for name in ["replication-state.bin", "replication-origin-sequence"] {
        let input = source.join(name);
        if input.try_exists()? {
            copy_private(&input, &root.join(name), &key)?
        }
    }
    let pending = source.join("replication-outbox.bin");
    if pending.try_exists()? {
        check_frames(&pending, OUTBOX_MAGIC, OUTBOX_HEADER_LEN)?;
        let output = StateFile::new(root.join("replication-outbox.bin"), &key);
        for (seq, request) in load_outbox_pending(&StateFile::new(pending, &StorageKey::default()))?
        {
            append_outbox_event(&output, seq, &request)?;
        }
    }

    let target = root.join("exchanges");
    fs::create_dir_all(target.join("accounting"))?;
    for name in ["accounting/aggregate", "accounting/pending"] {
        let input = exchanges.join(name);
        if input.try_exists()? {
            copy_private(&input, &target.join(name), &key)?
        }
    }
    for item in fs::read_dir(&exchanges)? {
        let item = item?;
        if item.path().extension().is_some_and(|ext| ext == "json") {
            copy_private(&item.path(), &target.join(item.file_name()), &key)?;
        }
    }

    // No mail, network replication, or topology tasks while copying.
    config.state_dir = root.to_owned();
    config.replication_peer_urls.clear();
    config.smtp_host = None;
    let output = PublishStore::open(config.clone())?;
    output.exchanges.stats()?;
    let segments = fs::read_dir(source)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("published-payloads-")
                && e.path().extension().is_some_and(|s| s == "seg")
        })
        .count();
    if segments != output.shards.len() {
        return Err(StoreError::Config(
            "source and destination shard counts must match".into(),
        ));
    }
    for (id, shard) in output.shards.iter().enumerate() {
        let path = source.join(format!("published-payloads-{id:03}.seg"));
        check_frames(&path, RECORD_MAGIC, RECORD_HEADER_LEN)?;
        let mut input = Segment {
            inner: File::open(path)?,
            key: StorageKey::default(),
            id,
        };
        let mut file = lock_store(&shard.file, "migration")?;
        for (hash, mut entry) in replay(&mut input)? {
            if output.code_hash(&entry.publish_code) != hash || output.shard_for(&hash) != id {
                return Err(invalid().into());
            }
            let payload = read_payload(&mut input, entry.payload_offset, entry.payload_len)?;
            (entry.payload_offset, entry.payload_len) =
                append_put(&mut file, &hash, &entry, &payload)?;
            if entry.receives > 0 {
                append_receive_count(&mut file, &hash, entry.receives)?
            }
        }
        file.sync_all()?;
    }
    drop(output);
    drop(PublishStore::open(config)?);
    if dest.try_exists()? {
        return Err(invalid().into());
    }
    fs::rename(root, &dest)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}
