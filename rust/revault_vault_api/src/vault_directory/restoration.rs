use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Access removed during migration of one Lockbox.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContactRestoration {
    /// Stable archive identity.
    pub id: [u8; 16],
    /// Location selected for the migrated Lockbox.
    pub path: String,
    /// Recipients with a local name at migration time.
    pub contacts: BTreeMap<String, RestorationContact>,
    /// Grants that could not be associated with a local identity.
    pub unidentified: u64,
    /// Password grants removed during migration.
    #[serde(default)]
    pub removed_passwords: u64,
}

/// One former recipient of a migrated Lockbox.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestorationContact {
    /// Former public-key fingerprint when available.
    pub old_fingerprint: Option<String>,
    /// Persistent intent used to reconcile interrupted grants.
    pub receipt: Option<RestorationReceipt>,
}

/// Proof of the exact randomized grant prepared for a verified Contact.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestorationReceipt {
    /// Local identifier used to locate the prepared grant.
    pub grant: u64,
    /// Digest of the wrapped grant.
    pub digest: [u8; 32],
    /// Full fingerprint of the replacement public key.
    pub fingerprint: Vec<u8>,
}

fn path_for(id: LockboxId, location: &str) -> Result<LockboxPath> {
    let digest = crate::encode_hex(&Sha256::digest(location.as_bytes()));
    LockboxPath::new(format!("/migration/contact-restoration/{id}-{digest}.json"))
}

impl VaultDirectory {
    /// Record removed access before installing a migrated Lockbox. A retry
    /// preserves completed and dismissed entries, including an empty record.
    pub fn save_contact_restoration(
        &self,
        id: LockboxId,
        path: &str,
        contacts: BTreeMap<String, Option<String>>,
        unidentified: u64,
        removed_passwords: u64,
    ) -> Result<()> {
        let absolute = std::path::absolute(path).map_err(|e| Error::Io(e.to_string()))?;
        let path = absolute
            .to_str()
            .ok_or_else(|| Error::InvalidInput("invalid Lockbox path".into()))?;
        let record = path_for(id, path)?;
        if self.lockbox.borrow().stat(&record).is_some() {
            return Ok(());
        }
        let contacts = contacts
            .into_iter()
            .map(|(name, old_fingerprint)| {
                (
                    name,
                    RestorationContact {
                        old_fingerprint,
                        receipt: None,
                    },
                )
            })
            .collect();
        self.update_contact_restoration(&ContactRestoration {
            id: *id.as_bytes(),
            path: path.to_owned(),
            contacts,
            unidentified,
            removed_passwords,
        })
    }

    /// Persist progress inside the encrypted Vault.
    pub fn update_contact_restoration(&self, entry: &ContactRestoration) -> Result<()> {
        let bytes =
            serde_json::to_vec(entry).map_err(|e| Error::CorruptVaultRecord(e.to_string()))?;
        self.put_record_replace(
            &path_for(LockboxId::from_bytes(entry.id), &entry.path)?,
            &bytes,
        )
    }

    /// List unresolved migration entries in stable archive order.
    pub fn pending_contact_restorations(&self) -> Result<Vec<ContactRestoration>> {
        let root = "/migration/contact-restoration";
        let mut result = Vec::new();
        for name in self.list_record_names(root, ".json")? {
            let path = LockboxPath::new(format!("{root}/{name}.json"))?;
            let entry: ContactRestoration = serde_json::from_slice(&self.get_record(&path)?)
                .map_err(|e| Error::CorruptVaultRecord(e.to_string()))?;
            if path_for(LockboxId::from_bytes(entry.id), &entry.path)? != path {
                return Err(Error::CorruptVaultRecord(
                    "restoration record identity mismatch".into(),
                ));
            }
            if !entry.contacts.is_empty() || entry.unidentified > 0 || entry.removed_passwords > 0 {
                result.push(entry);
            }
        }
        Ok(result)
    }
}
