//! 可在录制页之外使用的录制历史和中断恢复。

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use magekit_shared::types::{RecordingTask, RecordingTaskStatus};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct RecordingHistoryEntry {
    pub id: Uuid,
    pub anchor: String,
    pub started_at: DateTime<Utc>,
    pub input: PathBuf,
    pub output: Option<PathBuf>,
    pub status: RecordingTaskStatus,
    #[serde(default)]
    pub end_reason: Option<String>,
    owner: Option<u32>,
}

impl RecordingHistoryEntry {
    pub(super) fn active(&self) -> bool {
        self.owner
            .is_some_and(magekit_shared::utils::process_is_running)
    }

    pub(crate) fn can_recover(&self) -> bool {
        !self.active()
            && self
                .output
                .as_ref()
                .is_none_or(|path| path == &self.input || !path.is_file())
            && self
                .input
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
            && fs::metadata(&self.input).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
    }

    pub(crate) fn status_label(&self) -> &'static str {
        match &self.status {
            RecordingTaskStatus::Recording if self.active() => "录制中",
            RecordingTaskStatus::Transcoding if self.active() => "转码中",
            RecordingTaskStatus::Recording | RecordingTaskStatus::Transcoding => "录制中断",
            RecordingTaskStatus::Completed => "已完成",
            RecordingTaskStatus::Cancelled => "已取消",
            RecordingTaskStatus::Failed(_) => "失败",
        }
    }
}

pub(crate) struct RecordingHistory {
    directory: PathBuf,
    write_lock: Mutex<()>,
}

impl RecordingHistory {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            write_lock: Mutex::new(()),
        }
    }

    fn path(&self, id: Uuid) -> PathBuf {
        self.directory.join(format!("{id}.json"))
    }

    fn read(&self, id: Uuid) -> Result<RecordingHistoryEntry> {
        let entry: RecordingHistoryEntry = serde_json::from_slice(&fs::read(self.path(id))?)?;
        anyhow::ensure!(
            entry.id == id,
            "Recording history identity does not match its file"
        );
        Ok(entry)
    }

    fn write(&self, entry: &RecordingHistoryEntry) -> Result<()> {
        magekit_shared::utils::write_private_file_atomic(
            &self.path(entry.id),
            &serde_json::to_vec_pretty(entry)?,
        )
    }

    pub(crate) fn begin(&self, task: &RecordingTask, anchor: String) -> Result<()> {
        let _guard = self.write_lock.lock().expect("录制历史写入锁");
        self.write(&RecordingHistoryEntry {
            id: task.id,
            anchor,
            started_at: task.start_time,
            input: task.output_path.clone(),
            output: None,
            status: RecordingTaskStatus::Recording,
            end_reason: None,
            owner: Some(std::process::id()),
        })
    }

    pub(crate) fn finish(
        &self,
        id: Uuid,
        input: &Path,
        output: Option<PathBuf>,
        status: RecordingTaskStatus,
        end_reason: Option<String>,
    ) -> Result<()> {
        let _guard = self.write_lock.lock().expect("录制历史写入锁");
        let mut entry = self.read(id)?;
        entry.input = input.to_owned();
        entry.output = output;
        entry.status = status;
        if end_reason.is_some() {
            entry.end_reason = end_reason;
        }
        entry.owner = None;
        self.write(&entry)
    }

    pub(crate) fn note_active(
        &self,
        id: Uuid,
        input: &Path,
        status: RecordingTaskStatus,
    ) -> Result<()> {
        let _guard = self.write_lock.lock().expect("录制历史写入锁");
        let mut entry = self.read(id)?;
        entry.input = input.to_owned();
        entry.status = status;
        self.write(&entry)
    }

    pub(crate) fn list(&self) -> Result<Vec<RecordingHistoryEntry>> {
        let files = match fs::read_dir(&self.directory) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut entries = Vec::new();
        for file in files {
            let path = file?.path();
            if path.extension().is_some_and(|ext| ext == "json")
                && let Some(id) = path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .and_then(|value| Uuid::parse_str(value).ok())
            {
                entries.push(
                    self.read(id)
                        .with_context(|| format!("Invalid recording history file {path:?}"))?,
                );
            }
        }
        entries.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.started_at));
        Ok(entries)
    }

    pub(crate) fn import_ts(&self, input: &Path) -> Result<()> {
        let input = input.canonicalize()?;
        let metadata = fs::metadata(&input)?;
        anyhow::ensure!(
            input
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
                && metadata.is_file()
                && metadata.len() > 0,
            "{}",
            crate::i18n::tr("请选择非空 TS 文件")
        );
        let _guard = self.write_lock.lock().expect("录制历史写入锁");
        if self.list()?.iter().any(|entry| {
            entry.input == input || entry.input.canonicalize().is_ok_and(|path| path == input)
        }) {
            return Ok(());
        }
        let anchor = input
            .file_stem()
            .context("Invalid recording filename")?
            .to_string_lossy()
            .into_owned();
        self.write(&RecordingHistoryEntry {
            id: Uuid::new_v4(),
            anchor,
            started_at: metadata.modified()?.into(),
            input,
            output: None,
            status: RecordingTaskStatus::Completed,
            end_reason: None,
            owner: None,
        })
    }

    fn claim(&self, id: Uuid) -> Result<(PathBuf, PathBuf)> {
        let _guard = self.write_lock.lock().expect("录制历史写入锁");
        let mut entry = self.read(id)?;
        anyhow::ensure!(
            entry.can_recover(),
            "{}",
            crate::i18n::tr("该录制暂不可恢复")
        );
        let stem = entry
            .input
            .file_stem()
            .and_then(|name| name.to_str())
            .context("Invalid recording filename")?;
        let destination = magekit_shared::generate_output_path(
            entry
                .input
                .parent()
                .context("Missing recording output directory")?,
            stem,
            "mp4",
        )?;
        entry.status = RecordingTaskStatus::Transcoding;
        entry.owner = Some(std::process::id());
        self.write(&entry)?;
        Ok((entry.input, destination))
    }

    pub(crate) async fn recover_mp4(
        &self,
        id: Uuid,
        ffmpeg: &Path,
    ) -> Result<Option<std::io::Error>> {
        let (input, output) = self.claim(id)?;
        match remux_recording(ffmpeg, &input, &output).await {
            Ok(warning) => {
                self.finish(
                    id,
                    &input,
                    Some(output),
                    RecordingTaskStatus::Completed,
                    None,
                )?;
                Ok(warning)
            }
            Err(error) => {
                self.finish(
                    id,
                    &input,
                    None,
                    RecordingTaskStatus::Failed(error.to_string()),
                    None,
                )?;
                Err(error)
            }
        }
    }
}

pub(crate) async fn remux_recording(
    ffmpeg: &Path,
    input_path: &Path,
    output_path: &Path,
) -> anyhow::Result<Option<std::io::Error>> {
    let extension = output_path
        .extension()
        .and_then(|ext| ext.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid recording conversion format"))?;
    let is_mp4 = extension.eq_ignore_ascii_case("mp4");
    let parent = output_path.parent().expect("录制输出路径必须包含目录");
    let temporary = tempfile::Builder::new()
        .prefix(".magekit-remux-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(parent)?
        .into_temp_path();

    let mut cmd = magekit_shared::create_tokio_command(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "warning", "-y", "-i"])
        .arg(input_path)
        .args(["-c", "copy", "-abort_on", "empty_output"]);
    if is_mp4 {
        cmd.args(["-bsf:a", "aac_adtstoasc", "-movflags", "+faststart"]);
    }

    let output = cmd.arg(&temporary).output().await?;
    if !output.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }

    if is_mp4 {
        // 流复制成功只代表写出了容器。先解码全部音视频，再发布成品。
        let decoded = magekit_shared::create_tokio_command(ffmpeg)
            .args(["-hide_banner", "-v", "error", "-xerror", "-nostdin", "-i"])
            .arg(&temporary)
            .args([
                "-map",
                "0:v?",
                "-map",
                "0:a?",
                "-abort_on",
                "empty_output+empty_output_stream",
                "-f",
                "null",
                "-",
            ])
            .output()
            .await?;
        if !decoded.status.success() {
            let error = String::from_utf8_lossy(&decoded.stderr).trim().to_owned();
            anyhow::bail!(
                "{}",
                crate::i18n::format("MP4 播放校验失败，已保留原录制（{}）", &[error])
            );
        }
    }

    // 发布成功后才删除源文件，避免覆盖同名成品。
    temporary.persist_noclobber(output_path)?;
    Ok(tokio::fs::remove_file(input_path).await.err())
}

#[cfg(test)]
mod tests {
    use super::{RecordingHistory, RecordingTask, RecordingTaskStatus};
    use chrono::Utc;
    use std::fs;
    use uuid::Uuid;

    #[tokio::test]
    async fn recovery_reopens_saved_history_and_preserves_existing_mp4() {
        let Ok(ffmpeg) = which::which("ffmpeg") else {
            return;
        };
        let temporary = tempfile::tempdir().unwrap();
        let directory = temporary.path();
        let input = directory.join("stream.ts");
        let existing = input.with_extension("mp4");
        let fixture = magekit_shared::create_tokio_command(&ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=96x64:rate=25",
                "-t",
                "1",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-f",
                "mpegts",
            ])
            .arg(&input)
            .output()
            .await
            .unwrap();
        assert!(
            fixture.status.success(),
            "{}",
            String::from_utf8_lossy(&fixture.stderr)
        );
        fs::write(&existing, b"existing output").unwrap();

        let journal_path = directory.join("journal");
        let journal = RecordingHistory::new(journal_path.clone());
        let task = RecordingTask {
            id: Uuid::new_v4(),
            room_id: Uuid::new_v4(),
            output_path: input.clone(),
            start_time: Utc::now(),
            duration: 1,
            recorded_bytes: fs::metadata(&input).unwrap().len(),
            status: RecordingTaskStatus::Recording,
        };
        journal.begin(&task, "Streamer".to_owned()).unwrap();
        assert!(journal.recover_mp4(task.id, &ffmpeg).await.is_err());
        journal
            .finish(
                task.id,
                &input,
                Some(input.clone()),
                RecordingTaskStatus::Failed("Stream ended".to_owned()),
                None,
            )
            .unwrap();
        drop(journal);

        let reopened = RecordingHistory::new(journal_path);
        reopened.import_ts(&input).unwrap();
        let records = reopened.list().unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].can_recover());
        assert!(
            reopened
                .recover_mp4(task.id, &ffmpeg)
                .await
                .unwrap()
                .is_none()
        );
        let records = reopened.list().unwrap();
        assert_eq!(records[0].status, RecordingTaskStatus::Completed);
        assert!(!records[0].can_recover());
        let recovered = records[0].output.as_ref().unwrap();
        assert_ne!(recovered, &existing);
        assert!(recovered.is_file());
        assert_eq!(fs::read(existing).unwrap(), b"existing output");
        assert!(!input.exists());
    }

    #[test]
    fn importing_legacy_ts_rejects_empty_and_deduplicates_the_path() {
        let temporary = tempfile::tempdir().unwrap();
        let input = temporary.path().join("old capture.TS");
        let journal = RecordingHistory::new(temporary.path().join("history"));
        fs::write(&input, b"").unwrap();
        assert!(journal.import_ts(&input).is_err());
        fs::write(&input, b"TS fixture").unwrap();
        journal.import_ts(&input).unwrap();
        journal.import_ts(&input).unwrap();
        let records = journal.list().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].anchor, "old capture");
        assert!(records[0].can_recover());
    }
}
