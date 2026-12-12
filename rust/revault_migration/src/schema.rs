//! Migration schemas evolve independently of native containers. Keep one
//! adjacent adapter per change and apply them in order to each decoded frame.
//! Binary file frames use the same layout throughout schemas 1 through 4.
use crate::{
    ArchiveRecord, ArtifactKind, MigrationError, MigrationHeader, MigrationRecord, Result,
    VaultRecord,
};

type Step = fn(MigrationRecord) -> Result<MigrationRecord>;
const STEPS: &[Step] = &[one_to_two, two_to_three, three_to_four];
pub(crate) const CURRENT: u32 = STEPS.len() as u32 + 1;

pub(crate) struct Upgrade {
    kind: ArtifactKind,
    steps: &'static [Step],
}

impl Upgrade {
    pub(crate) fn new(header: &MigrationHeader) -> Result<Self> {
        let version = header.migration_schema_version;
        if !(1..=CURRENT).contains(&version) {
            return Err(MigrationError::InvalidHeader(format!(
                "unsupported migration schema {version}"
            )));
        }
        Ok(Self {
            kind: header.artifact_kind,
            steps: &STEPS[(version - 1) as usize..],
        })
    }

    pub(crate) fn record(&self, mut record: MigrationRecord) -> Result<MigrationRecord> {
        match (&self.kind, &record) {
            (ArtifactKind::Vault, MigrationRecord::Vault(_))
            | (ArtifactKind::Archive, MigrationRecord::Archive(_)) => {}
            _ => {
                return Err(MigrationError::CorruptFrame(
                    "record kind differs from migration header".into(),
                ))
            }
        }
        for step in self.steps {
            record = step(record)?;
        }
        Ok(record)
    }
}

fn one_to_two(record: MigrationRecord) -> Result<MigrationRecord> {
    // The wire decoder supplies None for absent permissions and descriptions.
    // An old stream has no explicit directory entries to reconstruct.
    match record {
        MigrationRecord::Archive(
            ArchiveRecord::Directory { .. }
            | ArchiveRecord::Start {
                description: Some(_),
                ..
            }
            | ArchiveRecord::FileStart {
                permissions: Some(_),
                ..
            }
            | ArchiveRecord::Symlink {
                permissions: Some(_),
                ..
            },
        ) => Err(MigrationError::CorruptFrame(
            "schema 1 cannot carry schema 2 metadata".into(),
        )),
        other => Ok(other),
    }
}

fn two_to_three(record: MigrationRecord) -> Result<MigrationRecord> {
    // Password profiles are additive. Never synthesize credentials or
    // infer a source signing mode from the destination's defaults.
    match record {
        MigrationRecord::Vault(VaultRecord::PasswordProfile { .. }) => Err(
            MigrationError::CorruptFrame("password profiles require schema 3".into()),
        ),
        other => Ok(other),
    }
}

fn three_to_four(record: MigrationRecord) -> Result<MigrationRecord> {
    // Schema 4 retains the original variants for absent descriptions.
    // Empty descriptions are distinct and must never be invented.
    match record {
        MigrationRecord::Vault(VaultRecord::FormDefinitionWithDescriptions { .. })
        | MigrationRecord::Archive(
            ArchiveRecord::VariableWithDescription { .. }
            | ArchiveRecord::FormDefinitionWithDescriptions { .. }
            | ArchiveRecord::FormRecordWithDescription { .. },
        ) => Err(MigrationError::CorruptFrame(
            "item descriptions require schema 4".into(),
        )),
        other => Ok(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SecretBytes;

    fn archive(version: u32) -> Result<Upgrade> {
        Upgrade::new(&MigrationHeader {
            artifact_kind: ArtifactKind::Archive,
            source_native_version: 1,
            migration_schema_version: version,
            target_native_version: None,
            operation_id: [0; 16],
        })
    }

    #[test]
    fn every_source_runs_only_the_remaining_adapters() {
        assert!(archive(0).is_err());
        assert!(archive(CURRENT + 1).is_err());
        for version in 1..=4 {
            let path = archive(version).unwrap();
            assert_eq!(path.steps.len(), (4 - version) as usize);
            assert!(path
                .record(MigrationRecord::Vault(VaultRecord::Start {
                    structure_version: 1
                }))
                .is_err());
            let directory = MigrationRecord::Archive(ArchiveRecord::Directory {
                path: "/a".into(),
                permissions: None,
            });
            assert_eq!(path.record(directory).is_ok(), version >= 2);
            let described = MigrationRecord::Archive(ArchiveRecord::VariableWithDescription {
                name: "value".into(),
                sensitivity: "normal".into(),
                value: SecretBytes::new(vec![1]),
                description: Some(String::new()),
            });
            assert_eq!(
                path.record(described.clone()).ok(),
                (version == 4).then_some(described)
            );
            let vault = Upgrade {
                kind: ArtifactKind::Vault,
                steps: path.steps,
            };
            let password = MigrationRecord::Vault(VaultRecord::PasswordProfile {
                name: "profile".into(),
                password: SecretBytes::new(vec![2]),
            });
            assert_eq!(vault.record(password).is_ok(), version >= 3);
        }
    }
}
