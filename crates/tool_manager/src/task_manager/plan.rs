//! 将已解析的下载选项转换为下载执行请求。

use super::{choose_download_strategy, platform_hint_from_url};
use download::{DownloadError, DownloadRequest, DownloadResult, DownloadStrategy};
use magekit_shared::{DownloadOptions, PlatformCookie, TaskId};
use std::path::PathBuf;

pub(super) fn download_request(
    task_id: TaskId,
    url: &str,
    options: &DownloadOptions,
    output_path: Option<PathBuf>,
    cookies: Option<&[PlatformCookie]>,
) -> DownloadResult<DownloadRequest> {
    let parsed_url: url::Url = url
        .parse()
        .map_err(|error| DownloadError::InvalidRequest(format!("无效的 URL: {error}")))?;
    let platform_hint = platform_hint_from_url(url);

    // 解析 ffmpeg_args，提取 headers 和其他参数
    let mut headers_map = std::collections::HashMap::new();
    let mut other_ffmpeg_args = Vec::new();
    let mut args = options.ffmpeg_args.iter();
    while let Some(arg) = args.next() {
        if arg == "-headers"
            && let Some(value) = args.next()
        {
            for line in value.split("\r\n") {
                if let Some((key, value)) = line.trim().split_once(':') {
                    headers_map.insert(key.trim().to_owned(), value.trim().to_owned());
                }
            }
        } else {
            other_ffmpeg_args.push(arg.clone());
        }
    }

    // 构建 tool_args（传递非 headers 的 ffmpeg 参数）
    let mut tool_args = std::collections::HashMap::new();
    if !other_ffmpeg_args.is_empty() {
        // key 必须是 "ffmpeg"（参见 crates/download/src/downloader/ffmpeg.rs:59）
        tool_args.insert("ffmpeg".to_owned(), other_ffmpeg_args);
    }

    // 🔧 仅在会走 yt-dlp（Auto）时传递 format_id，避免 Direct/ffmpeg 场景产生误导日志
    if options.download_url.is_none()
        && options.ffmpeg_url.is_none()
        && !options.format_id.is_empty()
    {
        let mut ytdlp_args = vec!["-f".to_string(), options.format_id.clone()];

        // YouTube：优先尝试合并为 mp4；若编码不兼容则由下载层后处理转码为 H.264/AAC mp4。
        if platform_hint == Some("youtube") && options.format_id.contains('+') {
            ytdlp_args.push("--merge-output-format".to_string());
            ytdlp_args.push("mp4".to_string());
        }

        tool_args.insert("ytdlp".to_owned(), ytdlp_args);
    }

    // Direct/ffmpeg 策略时，下载目标应使用解析得到的真实资源 URL，而不是用户输入的页面/短链。
    // 否则会把 HTML/跳转页落盘成 .mp4（表现为 moov atom not found / 无法播放）。
    let download_target_url = if let Some(stream_url) = options.ffmpeg_url.as_deref() {
        stream_url
    } else if let Some(direct_url) = options.download_url.as_deref() {
        direct_url
    } else {
        parsed_url.as_str()
    };

    let parsed_download_url = download_target_url
        .parse()
        .map_err(|error| DownloadError::InvalidRequest(format!("无效的下载 URL: {error}")))?;

    // 对 Douyin 直链资源补齐必要的默认 headers，避免服务端返回 HTML/JSON。
    if platform_hint == Some("douyin") {
        headers_map.entry("User-Agent".to_string()).or_insert_with(|| {
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/90.0.4430.212 Safari/537.36".to_string()
        });
        headers_map
            .entry("Referer".to_string())
            .or_insert_with(|| "https://www.douyin.com/".to_string());
        headers_map
            .entry("Origin".to_string())
            .or_insert_with(|| "https://www.douyin.com".to_string());
    }
    // Bilibili 直链通常要求 Referer/UA，否则可能 403 或返回非媒体内容。
    if platform_hint == Some("bilibili") {
        headers_map.entry("User-Agent".to_string()).or_insert_with(|| {
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36".to_string()
        });
        headers_map
            .entry("Referer".to_string())
            .or_insert_with(|| "https://www.bilibili.com/".to_string());
        headers_map
            .entry("Origin".to_string())
            .or_insert_with(|| "https://www.bilibili.com".to_string());
    }

    let strategy = choose_download_strategy(options, url);
    let full_path = match strategy {
        DownloadStrategy::Auto | DownloadStrategy::YtDlp => None,
        _ => output_path,
    };

    Ok(DownloadRequest {
        url: parsed_download_url,
        output: download::DownloadOutput {
            directory: options.output_path.clone(),
            template: options.output_template.clone(),
            // yt-dlp 场景不使用 full_path，避免固定后缀导致生成 “.mp4.webm” 等迷惑文件名
            full_path,
        },
        strategy,
        extra: download::DownloadExtra {
            task_id: Some(task_id),
            headers: headers_map,
            cookie: magekit_extractor::cookies::build_cookie_header(platform_hint, cookies),
            query: Vec::new(),
            tool_args,
        },
        timeout: None,
        bandwidth_limit: None,
        retries: download::RetryPolicy::default(),
        resume: true,
    })
}
