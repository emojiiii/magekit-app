//! 频道首批作品的增量基线。未处理的新增作品会保留到下次查看。

use magekit_shared::ChannelVideoEntry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

type Baselines = BTreeMap<String, BTreeSet<String>>;

pub(crate) struct ChannelHistory {
    path: PathBuf,
    lock: Mutex<()>,
}

pub(crate) fn entry_key(entry: &ChannelVideoEntry) -> String {
    if entry.id.is_empty() {
        format!("url:{}", magekit_shared::normalize_url(&entry.url))
    } else {
        entry.id.clone()
    }
}

impl ChannelHistory {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    fn load(&self) -> anyhow::Result<Baselines> {
        Ok(match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Baselines::default(),
            Err(error) => return Err(error.into()),
        })
    }

    fn save(&self, data: &Baselines) -> anyhow::Result<()> {
        magekit_shared::utils::write_private_file_atomic(&self.path, &serde_json::to_vec(data)?)
    }

    pub(crate) fn compare(
        &self,
        channel: &str,
        entries: Vec<ChannelVideoEntry>,
    ) -> anyhow::Result<Vec<ChannelVideoEntry>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let _guard = self.lock.lock().expect("频道基线写入锁");
        let mut data = self.load()?;
        if let Some(seen) = data.get(channel) {
            let mut unique = BTreeSet::new();
            return Ok(entries
                .into_iter()
                .filter(|entry| {
                    let key = entry_key(entry);
                    !seen.contains(&key) && unique.insert(key)
                })
                .collect());
        }
        data.insert(channel.to_owned(), entries.iter().map(entry_key).collect());
        self.save(&data)?;
        Ok(Vec::new())
    }

    pub(crate) fn mark_seen(&self, channel: &str, entries: Vec<String>) -> anyhow::Result<()> {
        let _guard = self.lock.lock().expect("频道基线写入锁");
        let mut data = self.load()?;
        let seen = data.entry(channel.to_owned()).or_default();
        let before = seen.len();
        seen.extend(entries);
        if seen.len() != before {
            self.save(&data)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ChannelHistory, ChannelVideoEntry};

    fn clip(id: &str) -> ChannelVideoEntry {
        ChannelVideoEntry {
            id: id.into(),
            title: id.into(),
            url: format!("https://example.test/{id}"),
            duration: None,
            thumbnail: None,
            uploader: None,
            playlist_index: None,
            selected: false,
        }
    }

    #[test]
    fn completed_actions_advance_only_their_channel_baseline() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("channels.json");
        let history = ChannelHistory::new(path.clone());
        assert!(
            history
                .compare("channel-1", vec![clip("a")])
                .unwrap()
                .is_empty()
        );
        let updates = vec![clip("b"), clip("a"), clip("b")];
        assert_eq!(
            history.compare("channel-1", updates.clone()).unwrap(),
            vec![clip("b")]
        );
        assert_eq!(
            history.compare("channel-1", updates.clone()).unwrap(),
            vec![clip("b")]
        );
        history.mark_seen("channel-1", vec!["b".into()]).unwrap();
        assert!(
            ChannelHistory::new(path)
                .compare("channel-1", updates.clone())
                .unwrap()
                .is_empty()
        );
        assert!(
            history
                .compare("channel-2", vec![clip("a")])
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            history.compare("channel-2", updates).unwrap(),
            vec![clip("b")]
        );
    }
}
