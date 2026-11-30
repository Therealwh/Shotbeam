use std::{
    fs::{self, File},
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

/// Only account and management metadata belongs in this file. Share URLs, share
/// passwords, and credentials must never become fields of these types.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publication {
    pub share_id: String,
    pub upload_id: String,
    pub local_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_right: Option<ComparisonSource>,
    pub created_at_ms: u64,
    pub expires_at: Option<String>,
    pub revoked_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ComparisonSource {
    pub upload_id: String,
    pub local_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ScopedPublication {
    origin: String,
    account_id: String,
    publication: Publication,
}

impl ScopedPublication {
    fn belongs_to(&self, origin: &str, account_id: &str) -> bool {
        self.origin == origin && self.account_id == account_id
    }
}

#[derive(Default)]
pub(crate) struct History(Vec<ScopedPublication>);

impl History {
    pub fn load(path: &Path) -> io::Result<Self> {
        match File::open(path) {
            Ok(file) => Ok(Self(serde_json::from_reader(io::BufReader::new(file))?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn list(&self, origin: &str, account_id: &str) -> impl Iterator<Item = &Publication> {
        self.0
            .iter()
            .filter(move |entry| entry.belongs_to(origin, account_id))
            .map(|entry| &entry.publication)
    }

    pub fn published_capture_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .0
            .iter()
            .flat_map(|entry| {
                let row = &entry.publication;
                std::iter::once(row.local_id.as_str()).chain(
                    row.comparison_right
                        .as_ref()
                        .map(|source| source.local_id.as_str()),
                )
            })
            .filter(|id| valid_capture_id(id))
            .map(str::to_owned)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub fn save(
        path: &Path,
        origin: &str,
        account_id: &str,
        publication: Publication,
    ) -> io::Result<()> {
        let mut history = Self::load(path)?;
        if let Some(entry) = history.0.iter_mut().find(|entry| {
            entry.belongs_to(origin, account_id)
                && entry.publication.share_id == publication.share_id
        }) {
            entry.publication = publication;
        } else {
            history.0.push(ScopedPublication {
                origin: origin.to_owned(),
                account_id: account_id.to_owned(),
                publication,
            });
        }

        let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(file.as_file_mut(), &history.0)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn valid_capture_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => byte == b'4',
            19 => b"89ab".contains(&byte),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "https://shotbeam.example";
    const ACCOUNT: &str = "11111111111111111111111111111111";
    const OTHER_ACCOUNT: &str = "22222222222222222222222222222222";
    const OTHER_ORIGIN: &str = "https://shotbeam.example:8443";

    fn publication() -> Publication {
        Publication {
            share_id: "33333333333333333333333333333333".into(),
            upload_id: "44444444444444444444444444444444".into(),
            local_id: "00000000-0000-4000-8000-000000000000".into(),
            comparison_right: None,
            created_at_ms: 100,
            expires_at: Some("2026-12-01T00:00:00Z".into()),
            revoked_at_ms: None,
        }
    }

    #[test]
    fn reopens_and_persists_revocation_without_a_local_capture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publication-history.json");
        let mut row = publication();
        History::save(&path, ORIGIN, ACCOUNT, row.clone()).unwrap();
        let reopened = History::load(&path).unwrap();
        assert_eq!(reopened.list(ORIGIN, ACCOUNT).collect::<Vec<_>>(), [&row]);

        row.revoked_at_ms = Some(200);
        History::save(&path, ORIGIN, ACCOUNT, row.clone()).unwrap();
        let reopened = History::load(&path).unwrap();
        assert_eq!(reopened.list(ORIGIN, ACCOUNT).collect::<Vec<_>>(), [&row]);
    }

    #[test]
    fn comparison_is_reopened_and_revoked_alongside_legacy_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publication-history.json");
        let legacy = publication();
        fs::write(
            &path,
            serde_json::json!([{
                "origin": ORIGIN,
                "account_id": ACCOUNT,
                "publication": {
                    "share_id": legacy.share_id,
                    "upload_id": legacy.upload_id,
                    "local_id": legacy.local_id,
                    "created_at_ms": legacy.created_at_ms,
                    "expires_at": legacy.expires_at,
                    "revoked_at_ms": null
                }
            }])
            .to_string(),
        )
        .unwrap();
        let mut comparison = publication();
        comparison.share_id = "55555555555555555555555555555555".into();
        comparison.comparison_right = Some(ComparisonSource {
            upload_id: "66666666666666666666666666666666".into(),
            local_id: "00000000-0000-4000-8000-000000000001".into(),
        });
        History::save(&path, ORIGIN, ACCOUNT, comparison.clone()).unwrap();
        assert_eq!(
            History::load(&path)
                .unwrap()
                .list(ORIGIN, ACCOUNT)
                .collect::<Vec<_>>(),
            [&legacy, &comparison]
        );
        comparison.revoked_at_ms = Some(200);
        History::save(&path, ORIGIN, ACCOUNT, comparison.clone()).unwrap();
        let history = History::load(&path).unwrap();
        assert_eq!(
            history.list(ORIGIN, ACCOUNT).collect::<Vec<_>>(),
            [&legacy, &comparison]
        );
        assert_eq!(history.list(OTHER_ORIGIN, ACCOUNT).count(), 0);
        assert_eq!(history.list(ORIGIN, OTHER_ACCOUNT).count(), 0);
        assert_eq!(
            history.published_capture_ids(),
            [
                legacy.local_id,
                comparison.comparison_right.unwrap().local_id,
            ]
        );
    }

    #[test]
    fn identical_management_ids_are_separated_by_origin_and_account() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publication-history.json");
        let row = publication();
        for (origin, account) in [
            (ORIGIN, ACCOUNT),
            (ORIGIN, OTHER_ACCOUNT),
            (OTHER_ORIGIN, ACCOUNT),
        ] {
            History::save(&path, origin, account, row.clone()).unwrap();
        }
        let mut revoked = row.clone();
        revoked.revoked_at_ms = Some(200);
        History::save(&path, ORIGIN, ACCOUNT, revoked.clone()).unwrap();
        let reopened = History::load(&path).unwrap();
        assert_eq!(
            reopened.list(ORIGIN, ACCOUNT).collect::<Vec<_>>(),
            [&revoked]
        );
        assert_eq!(
            reopened.list(ORIGIN, OTHER_ACCOUNT).collect::<Vec<_>>(),
            [&row]
        );
        assert_eq!(
            reopened.list(OTHER_ORIGIN, ACCOUNT).collect::<Vec<_>>(),
            [&row]
        );
        assert_eq!(reopened.list(OTHER_ORIGIN, OTHER_ACCOUNT).count(), 0);
    }

    #[test]
    fn snapshot_contains_only_metadata_and_invalid_files_are_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publication-history.json");
        let row = publication();
        History::save(&path, ORIGIN, ACCOUNT, row.clone()).unwrap();
        let written: serde_json::Value =
            serde_json::from_reader(File::open(&path).unwrap()).unwrap();
        assert_eq!(
            written,
            serde_json::json!([{
                "origin": ORIGIN,
                "account_id": ACCOUNT,
                "publication": {
                    "share_id": row.share_id,
                    "upload_id": row.upload_id,
                    "local_id": row.local_id,
                    "created_at_ms": row.created_at_ms,
                    "expires_at": row.expires_at,
                    "revoked_at_ms": null
                }
            }])
        );

        fs::write(&path, b"corrupt").unwrap();
        assert!(History::save(&path, ORIGIN, ACCOUNT, row).is_err());
        assert_eq!(fs::read(path).unwrap(), b"corrupt");
    }
}
