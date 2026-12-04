//! yt-dlp 的中间文件按任务隔离，媒体和附件在成功后一起发布。

use crate::config::DownloadRequest;
use crate::utils::ytdlp_task_directory;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(super) struct StagedOutput {
    directory: PathBuf,
    destination: PathBuf,
}

impl StagedOutput {
    pub(super) fn prepare(request: &mut DownloadRequest) -> io::Result<Option<Self>> {
        let Some(id) = request.extra.task_id else {
            return Ok(None);
        };
        let destination = request
            .output
            .full_path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(&request.output.directory)
            .to_owned();
        let directory = ytdlp_task_directory(&destination, id);
        if let Some(path) = &mut request.output.full_path {
            let name = path.file_name().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "download output must have a filename",
                )
            })?;
            *path = directory.join(name);
        }
        request.output.directory = directory.clone();
        Ok(Some(Self {
            directory,
            destination,
        }))
    }

    pub(super) fn verify(&self, output: &Path) -> io::Result<()> {
        if output
            .canonicalize()?
            .starts_with(self.directory.canonicalize()?)
            && output.is_file()
        {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "yt-dlp did not produce a file in the task directory",
            ))
        }
    }

    pub(super) fn publish(self, output: &Path) -> io::Result<PathBuf> {
        let root = self.directory.canonicalize()?;
        let output = output.canonicalize()?;
        let relative = output.strip_prefix(&root).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "yt-dlp output is outside the task directory",
            )
        })?;
        if !output.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "yt-dlp did not produce a file",
            ));
        }
        let mut files = Vec::new();
        collect_finished_files(&root, &root, &mut files)?;
        // 成品最后发布，附件发布失败时可以把本次发布的文件移回去继续重试。
        files.retain(|file| file != relative);
        files.push(relative.to_owned());

        'numbering: for suffix in 0u64.. {
            let destinations: Vec<_> = files
                .iter()
                .map(|file| self.destination.join(numbered_path(file, relative, suffix)))
                .collect();
            if destinations.iter().any(|file| file.exists()) {
                continue;
            }
            let mut moved: Vec<(PathBuf, &Path)> = Vec::new();
            for (file, destination) in files.iter().zip(&destinations) {
                let source = root.join(file);
                if let Err(error) = move_without_replacing(&source, destination) {
                    for (source, destination) in moved.into_iter().rev() {
                        move_without_replacing(destination, &source)?;
                    }
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        continue 'numbering;
                    }
                    return Err(error);
                }
                moved.push((source, destination.as_path()));
            }
            if let Err(error) = fs::remove_dir_all(&self.directory) {
                tracing::warn!("无法清理 yt-dlp 暂存目录 {:?}: {error}", self.directory);
            }
            return Ok(destinations.into_iter().last().expect("成品总是在最后发布"));
        }
        unreachable!("u64 suffix iteration always returns or fails");
    }
}

fn collect_finished_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<PathBuf>,
) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_finished_files(root, &path, files)?;
        } else if file_type.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.ends_with(".part")
                && !name.ends_with(".ytdl")
                && !name.contains(".part-Frag")
                && !name.ends_with(".part.mp4")
            {
                files.push(
                    path.strip_prefix(root)
                        .expect("目录项来自任务目录")
                        .to_owned(),
                );
            }
        }
    }
    Ok(())
}

fn numbered_path(file: &Path, output: &Path, suffix: u64) -> PathBuf {
    if suffix == 0 {
        return file.to_owned();
    }
    let stem = output
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if file.parent() == output.parent()
        && let Some(extension) = name.strip_prefix(stem).filter(|rest| rest.starts_with('.'))
    {
        // 同步重命名 video.mp4、video.zh.vtt 和 video.info.json。
        return file.with_file_name(format!("{stem}_{suffix}{extension}"));
    }
    let mut name = file.file_stem().expect("输出文件名不能为空").to_os_string();
    name.push(format!("_{suffix}"));
    if let Some(extension) = file.extension() {
        name.push(".");
        name.push(extension);
    }
    file.with_file_name(name)
}

fn move_without_replacing(source: &Path, destination: &Path) -> io::Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut temporary = tempfile::TempPath::try_from_path(source)?;
    temporary.disable_cleanup(true);
    temporary
        .persist_noclobber(destination)
        .map_err(|error| error.error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use magekit_shared::TaskId;

    #[test]
    fn publishes_separate_yt_dlp_media_and_matching_sidecars() {
        let output = tempfile::tempdir().unwrap();
        let stage = |bytes: &[u8]| {
            let directory = ytdlp_task_directory(output.path(), TaskId::new_v4());
            fs::create_dir_all(&directory).unwrap();
            let media = directory.join("video.part.one.mp4");
            fs::write(&media, bytes).unwrap();
            fs::write(directory.join("video.part.one.zh.vtt"), bytes).unwrap();
            fs::write(directory.join("unfinished.webm.part"), bytes).unwrap();
            fs::write(directory.join("video.part.one.part.mp4"), bytes).unwrap();
            StagedOutput {
                directory,
                destination: output.path().to_owned(),
            }
            .publish(&media)
            .unwrap()
        };
        assert_eq!(stage(b"first"), output.path().join("video.part.one.mp4"));
        assert_eq!(stage(b"second"), output.path().join("video.part.one_1.mp4"));
        assert_eq!(
            fs::read(output.path().join("video.part.one.mp4")).unwrap(),
            b"first"
        );
        assert_eq!(
            fs::read(output.path().join("video.part.one_1.zh.vtt")).unwrap(),
            b"second"
        );
        assert!(!output.path().join("unfinished.webm.part").exists());
        assert!(!output.path().join("video.part.one.part.mp4").exists());
    }
}
