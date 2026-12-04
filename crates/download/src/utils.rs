use std::path::PathBuf;
use std::{collections::hash_map::DefaultHasher, hash::Hasher, path::Path};

use magekit_shared::TaskId;
use sha2::{Digest, Sha256};

use crate::config::DownloadRequest;
use crate::error::{DownloadError, DownloadResult};

/// 在调用网络或外部工具之前验证请求边界。
pub fn validate_request(request: &DownloadRequest) -> DownloadResult<()> {
    if !matches!(request.url.scheme(), "http" | "https") || request.url.host_str().is_none() {
        return Err(DownloadError::InvalidRequest(
            "Only HTTP(S) URLs are supported".into(),
        ));
    }
    for (name, value) in &request.extra.headers {
        magekit_shared::validate_http_header(name, value)
            .map_err(|error| DownloadError::InvalidRequest(error.to_string()))?;
    }
    if let Some(cookie) = &request.extra.cookie {
        magekit_shared::validate_http_header("Cookie", cookie)
            .map_err(|error| DownloadError::InvalidRequest(error.to_string()))?;
    }
    if request.output.full_path.is_none()
        && let Some(template) = &request.output.template
    {
        validate_output_template(template)?;
    }
    Ok(())
}

/// 模板相对于输出目录；显式 full_path 则由调用方负责选择完整目标。
pub fn validate_output_template(template: &str) -> DownloadResult<()> {
    // 同时识别两个平台的路径分隔符，避免配置跨平台后变成绝对路径/目录穿越。
    if template.is_empty()
        || template.starts_with(['/', '\\'])
        || template.as_bytes().get(1) == Some(&b':')
        || template.chars().any(char::is_control)
        || template.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(DownloadError::InvalidRequest(
            "Output template must stay inside the selected output directory".into(),
        ));
    }
    Ok(())
}

/// 根据请求与 URL 生成输出路径
///
/// 优先级：
/// 1. full_path（如果指定）- 直接使用，不做任何修改
/// 2. directory + template - 旧逻辑，支持 %(ext)s 占位符
pub fn resolve_output_path(request: &DownloadRequest, url: &url::Url) -> DownloadResult<PathBuf> {
    // 🔧 优先使用 full_path
    if let Some(full_path) = &request.output.full_path {
        tracing::debug!("📁 使用指定的完整路径: {:?}", full_path);
        return Ok(full_path.clone());
    }

    // 降级到 directory + template 逻辑
    let dir = request.output.directory.clone();
    let tmpl = request
        .output
        .template
        .clone()
        .unwrap_or_else(|| "download.bin".to_string());

    let ext_from_path = url
        .path_segments()
        .and_then(|mut segs| segs.next_back())
        .and_then(|s| {
            // 去除查询参数
            let s_without_query = s.split('?').next().unwrap_or(s);
            s_without_query.rsplit_once('.').map(|(_, ext)| ext)
        })
        .filter(|s| !s.is_empty())
        .map(|ext| {
            // 🔧 流媒体格式转换为mp4（向后兼容）
            let ext_lower = ext.to_lowercase();
            if ext_lower == "m3u8" || ext_lower == "m3u" || ext_lower == "mpd" || ext_lower == "ts"
            {
                "mp4"
            } else {
                ext
            }
        });

    let filename = if tmpl.contains("%(ext)s") {
        if let Some(ext) = ext_from_path {
            tmpl.replace("%(ext)s", ext)
        } else {
            tmpl.replace("%(ext)s", "bin")
        }
    } else {
        tmpl
    };

    validate_output_template(&filename)?;
    Ok(dir.join(filename))
}

pub fn task_part_prefix(task_id: TaskId) -> String {
    format!(".magekit-{}-", task_id.simple())
}

/// yt-dlp 任务的同卷工作目录，暂停或退出后可复用。
pub fn ytdlp_task_directory(output_dir: &Path, task_id: TaskId) -> PathBuf {
    output_dir
        .join(".magekit-ytdlp")
        .join(task_id.simple().to_string())
}

/// 按任务、实际请求 URL 和文件名隔离直链断点。旧的同名 .part 无法确认归属。
pub fn direct_part_path(output_path: &Path, url: &url::Url, task_id: Option<TaskId>) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(url.as_str());
    hash.update([0]);
    if let Some(name) = output_path.file_name() {
        hash.update(name.as_encoded_bytes());
    }
    let digest = hex::encode(&hash.finalize()[..16]);
    let prefix = task_id.map_or_else(|| ".magekit-".to_string(), task_part_prefix);
    output_path.with_file_name(format!("{prefix}{digest}.part"))
}

/// HLS 分段缓存目录（稳定且尽量避免冲突）
///
/// 位置：`<output_dir>/.magekit-hls-cache/<hash>/`
/// hash 输入包含 url 与 output_path，确保不同输出/不同资源不会互相覆盖。
pub fn hls_cache_dir(output_path: &Path, url: &url::Url) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    hasher.write(url.as_str().as_bytes());
    hasher.write(output_path.to_string_lossy().as_bytes());
    let hash = hasher.finish();

    let output_dir = output_path.parent().unwrap_or_else(|| Path::new("."));
    output_dir
        .join(".magekit-hls-cache")
        .join(format!("{:016x}", hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DownloadOutput;

    #[test]
    fn test_resolve_output_path_m3u8_to_mp4() {
        let dir = std::path::PathBuf::from("/tmp");
        let output = DownloadOutput {
            directory: dir.clone(),
            template: Some("video.%(ext)s".to_string()),
            full_path: None,
        };

        let url = url::Url::parse("https://example.com/video.m3u8?auth=123").unwrap();
        let request = crate::config::DownloadRequest::new(url.clone(), output.clone());

        let path = resolve_output_path(&request, &url).unwrap();
        assert_eq!(path, dir.join("video.mp4"));
    }

    #[test]
    fn test_resolve_output_path_direct_template() {
        let dir = std::path::PathBuf::from("/tmp");
        let output = DownloadOutput {
            directory: dir.clone(),
            template: Some("my_video.mp4".to_string()),
            full_path: None,
        };

        let url = url::Url::parse("https://example.com/stream.m3u8").unwrap();
        let request = crate::config::DownloadRequest::new(url.clone(), output.clone());

        let path = resolve_output_path(&request, &url).unwrap();
        assert_eq!(path, dir.join("my_video.mp4"));
    }
}
