use crate::api::Client;
use crate::types::{default_concurrent, Chapter};
use crate::util;
use crate::util::{GREEN, RED, RST};
use indicatif::ProgressBar;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::thread;

#[derive(Clone)]
pub struct AudioParams {
    /// fqapi 音频接口必填；第三方降级路径忽略。
    pub book_id: String,
    pub tone: usize,
    pub fallbacks: Vec<usize>,
    pub ft: String,
    pub force: bool,
    pub verbose: bool,
    pub abr: u32,
    pub speed: Option<f32>,
    pub normalize: bool,
    pub post_cmd: String,
    pub lrc_mode: String,
    /// 解密产物为 MP4 时保持 .m4a 原样不转码
    pub keep_m4a: bool,
    /// `--mp3`：转码 MP3 而非默认 remux 为 Ogg Opus
    pub mp3: bool,
    /// 是否获取书籍封面（--cover / audio.cover）
    pub cover: bool,
    /// 运行时获取的封面字节，run 下发给各章嵌入 ID3 APIC
    pub cover_img: Option<std::sync::Arc<Vec<u8>>>,
}

#[derive(Clone)]
pub struct TtsParams {
    pub voice: String,
    pub rate: String,
    pub volume: String,
    pub pitch: String,
    pub abr: u32,
    pub speed: Option<f32>,
    pub normalize: bool,
    pub cmd: String,
    pub lrc_mode: String,
    pub verbose: bool,
    /// 目录批量并发数（-j）：None=1 串行，上限 8
    pub jobs: Option<usize>,
}

pub struct AudioDownloader {
    api: Client,
    out_dir: PathBuf,
    p: AudioParams,
}

impl AudioDownloader {
    pub fn new(api: Client, out_dir: PathBuf, p: AudioParams) -> Self {
        AudioDownloader { api, out_dir, p }
    }

    pub async fn run(&self, chapters: &[&Chapter], book_title: Option<&str>) {
        if chapters.is_empty() {
            println!("  无章节");
            return;
        }
        // 165：磁盘满/无权限报错返回，不 panic 中断整个下载
        if let Err(e) = fs::create_dir_all(&self.out_dir) {
            eprintln!("  {RED}err{RST} 创建目录 {}: {e}", self.out_dir.display());
            return;
        }

        let total = chapters.len();
        let need_lrc = self.p.lrc_mode != "off";
        let pending: Vec<Chapter> = chapters
            .iter()
            .filter(|c| {
                if self.p.force {
                    return true;
                }
                let stem = util::format_filename(&self.p.ft, c);
                let Some(audio) = existing_audio(&self.out_dir, &stem) else {
                    return true;
                };
                if need_lrc && !audio.with_extension("lrc").exists() {
                    return true;
                }
                false
            })
            .map(|c| (*c).clone())
            .collect();
        let skip = total - pending.len();

        if pending.is_empty() {
            println!("{GREEN}ok{RST} 全部已存在 · {} 章", total);
            self.write_info_list(chapters, book_title);
            return;
        }

        let api = self.api.clone();
        let od = self.out_dir.clone();
        let mut p = AudioParams { ..self.p.clone() };

        // 批量预取 playinfo（单请求逗号多 id）；失败退化为空表，逐章兜底
        util::progress(&format!("批量获取音频信息（{} 章）", pending.len()));
        let ids: Vec<String> = pending.iter().map(|c| c.item_id.clone()).collect();
        let pre_map = api
            .fetch_audio_batch(&p.book_id, &ids, p.tone)
            .await
            .unwrap_or_default();
        util::clear_progress();
        if p.verbose {
            eprintln!(
                "  [verbose] audio: 批量 playinfo 命中 {}/{} 章",
                pre_map.len(),
                ids.len()
            );
        }
        let pre = std::sync::Arc::new(pre_map);

        // --cover：整本书取一次封面，各章嵌入 ID3 APIC；失败降级不阻塞下载
        if p.cover {
            util::progress("获取书籍封面");
            let r = fetch_book_cover(&api, &p.book_id).await;
            util::clear_progress();
            match r {
                Ok(bytes) => {
                    if p.verbose {
                        eprintln!("  [verbose] audio: 封面 {} 字节", bytes.len());
                    }
                    p.cover_img = Some(std::sync::Arc::new(bytes));
                }
                Err(e) => warn_fallback(&format!("  warn 封面获取失败，跳过嵌入: {}", e)),
            }
        }

        let max_jobs = default_concurrent();
        let pending_n = pending.len();
        if self.p.verbose {
            eprintln!(
                "  [verbose] audio: {}章, {}线程, force={}, lrc={}, abr={}",
                pending_n, max_jobs, self.p.force, self.p.lrc_mode, self.p.abr
            );
        }
        let (ok, fail, errs) =
            util::with_progress_async(pending, total, max_jobs, "green/cyan", move |ch, pb| {
                let api = api.clone();
                let od = od.clone();
                let p = p.clone();
                let pre = pre.clone();
                async move {
                    let r = dl_one(&api, &od, &ch, &p, &pre).await;
                    match &r {
                        Ok(_) => pb.set_message(format!("✓{:04}", ch.index)),
                        Err(e) => pb.set_message(format!("✗{:04}:{}", ch.index, e)),
                    }
                    r
                }
            })
            .await;

        println!("{GREEN}ok{RST} {ok} 章 · 跳过 {skip} 章");
        if fail > 0 {
            util::print_failures(&errs, " · 重跑同一命令可续传");
        }

        self.write_info_list(chapters, book_title);
    }

    fn write_info_list(&self, chapters: &[&Chapter], book_title: Option<&str>) {
        let path = self.out_dir.join("info.list");
        let title = book_title.unwrap_or("未知");
        // book_id 必写：update 依赖它查云端增量（存量旧目录无此字段走书名解析兜底）
        let mut json = format!(
            "{{\n  \"book_id\": \"{}\",\n  \"book_title\": \"{}\",\n  \"tone\": {},\n  \"chapters\": [\n",
            self.p.book_id, title.replace('\\', "\\\\").replace('"', "\\\""), self.p.tone);
        for (i, ch) in chapters.iter().enumerate() {
            let file = self.file_name(ch);
            let comma = if i + 1 < chapters.len() { "," } else { "" };
            json.push_str(&format!(
                "    {{\"idx\":{}, \"title\":\"{}\", \"file\":\"{}\"}}{}\n",
                ch.index,
                ch.title.replace('\\', "\\\\").replace('"', "\\\""),
                file,
                comma
            ));
        }
        json.push_str("  ]\n}\n");
        fs::write(&path, json).ok();
    }

    /// 章节默认文件名（无已落盘文件时的兜底扩展名）。
    fn fname(&self, ch: &Chapter) -> String {
        util::format_filename(&self.p.ft, ch) + ".mp3"
    }

    /// 章节音频实际文件名：优先已落盘的 `.m4a`/`.mp3`。
    fn file_name(&self, ch: &Chapter) -> String {
        let stem = util::format_filename(&self.p.ft, ch);
        match existing_audio(&self.out_dir, &stem) {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.fname(ch)),
            None => self.fname(ch),
        }
    }
}

/// 依容器魔数判断音频实际扩展名：MP4（`ftyp`）→ `.m4a`，其余按 MP3。
///
/// 番茄音频解密后仍是 MP4 容器（Opus 编码）；`dl_one` 有 ffmpeg 时会再
/// 把它转码成 MP3 落盘，`.m4a` 仅在无 ffmpeg/转码失败时作为降级输出。
pub fn detect_audio_ext(path: &Path) -> &'static str {
    let mut buf = [0u8; 12];
    if let Ok(mut f) = fs::File::open(path) {
        if f.read_exact(&mut buf).is_ok() {
            if &buf[4..8] == b"ftyp" {
                return ".m4a";
            }
            if &buf[0..4] == b"OggS" {
                return ".ogg";
            }
        }
    }
    ".mp3"
}

/// 非标准 Opus-in-MP4 修复（105 纯函数）：上游（Lavf 重封装）产出 mp4a sample entry
/// 内装 dOps（Opus DecoderSpecificInfo）而无 esds——ffmpeg 走 AAC 分支把 dOps 当
/// ASC 解析 → invalid sampling rate index → 解码/转码/ogg copy 全败。
/// 标准封装 tag 应为 Opus；mp4a 后 64B 窗口内见 dOps 且全文件无 esds → 等长替换 tag。
/// 返回是否修改；任何不符条件均不动文件。
fn patch_opus_sample_entry(data: &mut [u8]) -> bool {
    if data.windows(4).any(|w| w == b"esds") {
        return false; // 标准 AAC 封装（mp4a+esds）不碰
    }
    let Some(i) = data.windows(4).position(|w| w == b"mp4a") else {
        return false;
    };
    let end = (i + 64).min(data.len());
    if !data[i..end].windows(4).any(|w| w == b"dOps") {
        return false; // mp4a 后无 dOps：正常/其他封装
    }
    data[i..i + 4].copy_from_slice(b"Opus");
    true
}

/// 落盘版修复（best-effort）：读文件 → patch → 写回；条件不符零写入。
pub fn fix_opus_box(path: &Path) -> Result<bool, String> {
    let mut data = fs::read(path).map_err(|e| format!("读取文件失败: {}", e))?;
    if !patch_opus_sample_entry(&mut data) {
        return Ok(false);
    }
    fs::write(path, &data).map_err(|e| format!("写回文件失败: {}", e))?;
    Ok(true)
}

/// ffmpeg 是否可用（进程内只探测一次）。
fn ffmpeg_available() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

/// 降级提示（每次运行只提示一次，避免进度期间刷屏）。
fn warn_fallback(msg: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::Relaxed) {
        util::note(msg);
    }
}

/// 把 Opus-in-MP4 转码为 MP3（libmp3lame 64k）。
///
/// 番茄官方音源是 Opus 编码的 MP4，Android ≤9 与 iOS 的系统播放器不支持
/// 该组合；转成 MP3 后全平台可播，并恢复 ID3 嵌入/封面/abr 特性链。
/// 由 `dl_one` 在解密落盘前调用。
fn transcode_to_mp3(src: &Path, dst: &Path) -> Result<(), String> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(src)
        // 清除输入（mp4 容器）残留元数据，避免 major_brand/compatible_brands 等垃圾标签写入 ID3
        .args([
            "-map_metadata",
            "-1",
            "-vn",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "64k",
        ])
        .arg(dst)
        .output()
        .map_err(|e| format!("ffmpeg 执行失败: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg 转码失败 (exit={}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let size = fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    if size <= 1000 {
        return Err(format!("转码输出过小 ({}b)", size));
    }
    Ok(())
}

/// MP4(Opus) → Ogg(Opus) 容器 remux（`-c copy` 不重编码，秒级、无损）。
/// 默认输出路径（`--mp3` 走 transcode_to_mp3，`--keep-m4a` 保留原样）。
fn remux_ogg(src: &Path, dst: &Path) -> Result<(), String> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(src)
        .args(["-vn", "-map_metadata", "-1", "-c", "copy"])
        .arg(dst)
        .output()
        .map_err(|e| format!("ffmpeg 执行失败: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg remux 失败 (exit={}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let size = fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    if size <= 1000 {
        return Err(format!("remux 输出过小 ({}b)", size));
    }
    Ok(())
}

/// 查找已存在的音频文件（兼容旧 `.mp3` 与新 `.m4a`）。
fn existing_audio(out_dir: &Path, stem: &str) -> Option<PathBuf> {
    ["m4a", "mp3", "ogg"]
        .iter()
        .map(|ext| out_dir.join(format!("{}.{}", stem, ext)))
        .find(|p| p.exists())
}

/// 获取书籍封面图片字节（详情 thumb_url → HTTP 下载）
///
/// 被 `AudioDownloader::run` 在 `--cover` 时调用一次，结果放入
/// `AudioParams::cover_img` 下发各章；失败由调用方降级提示，不阻塞下载。
async fn fetch_book_cover(api: &Client, book_id: &str) -> Result<Vec<u8>, String> {
    // 走 fqapi 主通道（与 info cover 同源）；fetch_detail 的第三方降级可能返回非 JSON
    let v = crate::fqapi::get_json(&format!("/api/v1/books/{}", book_id), "")
        .await
        .map_err(|e| format!("详情请求失败: {}", e))?;
    let url = [
        "/data/thumb_url",
        "/data/detail_page_thumb_url",
        "/thumb_url",
        "/detail_page_thumb_url",
    ]
    .iter()
    .find_map(|p| v.pointer(p).and_then(|x| x.as_str()))
    .unwrap_or("");
    if url.is_empty() {
        return Err("详情无封面字段".into());
    }
    let resp = api
        .reqwest_client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("封面请求失败: {}", e))?;
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("封面读取失败: {}", e))?;
    if bytes.len() < 100 {
        return Err("封面数据过小".into());
    }
    Ok(bytes.to_vec())
}

/// 把书籍封面写入 MP3 的 ID3v2 APIC 帧
///
/// 被 `dl_one` 在 post_process 之后调用（abr 压缩重写文件会丢先前的
/// ID3，必须后写）；已有 CoverFront 先移除再写，幂等。
/// 仅接受 JPEG/PNG，其余格式返回 Err。
fn embed_cover(mp3: &Path, img: &[u8]) -> Result<(), String> {
    use id3::TagLike;
    let mime = if img.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if img.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "image/png"
    } else {
        return Err("不支持的封面格式".into());
    };
    let mut tag = id3::Tag::read_from_path(mp3).unwrap_or_else(|_| id3::Tag::new());
    tag.remove_picture_by_type(id3::frame::PictureType::CoverFront);
    tag.add_frame(id3::frame::Picture {
        mime_type: mime.into(),
        picture_type: id3::frame::PictureType::CoverFront,
        description: "cover".into(),
        data: img.to_vec(),
    });
    tag.write_to_path(mp3, id3::Version::Id3v24)
        .map_err(|e| format!("写入 ID3 失败: {}", e))
}

// ── Download single chapter ─────────────────────────────────

async fn dl_one(
    api: &Client,
    out_dir: &Path,
    ch: &Chapter,
    p: &AudioParams,
    pre: &std::collections::HashMap<String, (String, String)>,
) -> Result<(), String> {
    let name = util::format_filename(&p.ft, ch);
    let work = out_dir.join(format!("{}.download", name));

    // 已存在音频但缺 LRC，补生成（兼容 .m4a / .mp3）
    if !p.force {
        if let Some(existing) = existing_audio(out_dir, &name) {
            let lrc_path = existing.with_extension("lrc");
            if p.lrc_mode != "off" && !lrc_path.exists() {
                let content = api.fetch_content(&p.book_id, &ch.item_id).await.ok();
                let timeline = match fetch_timeline(&ch.item_id).await {
                    Some(t) => Some(t),
                    // 12g：speech 轴缺失 → timepoint 句级真轴；140：沿主 tone+回退链
                    // （补 LRC 时实际下载 tone 未知），全败退 duration 比例
                    None => {
                        fetch_timepoint_chain(
                            &api.reqwest_client,
                            &p.book_id,
                            &ch.item_id,
                            &tone_candidates(0, p.tone, &p.fallbacks),
                            content.as_deref().unwrap_or(""),
                            &util::chapter_heading(ch),
                        )
                        .await
                    }
                };
                handle_lrc(
                    &existing,
                    ch,
                    &p.lrc_mode,
                    p.verbose,
                    content.as_deref(),
                    timeline.as_deref(),
                    if timeline.is_some() {
                        None
                    } else {
                        // 134r：无 speech 轴 → 真实时长按字数比例铺满
                        fetch_audio_duration(&p.book_id, &ch.item_id, p.tone).await
                    },
                );
            }
            return Ok(());
        }
    }

    // 哈希对比：已存在文件且 --force 时，先对比大小再决定是否跳过
    if p.force {
        if let Some(existing) = existing_audio(out_dir, &name) {
            let old_size = std::fs::metadata(&existing).map(|m| m.len()).unwrap_or(0);
            let mut all_tones_force = vec![p.tone];
            all_tones_force.extend(p.fallbacks.iter().filter(|&&t| t != p.tone));
            for &t in &all_tones_force {
                if let Ok((audio_url, _)) = api.fetch_audio(&p.book_id, &ch.item_id, t).await {
                    if let Ok(resp) = api.reqwest_client.get(&audio_url).send().await {
                        let new_size = resp.content_length().unwrap_or(0);
                        if new_size == old_size && new_size > 1000 {
                            if p.verbose {
                                crate::util::note(&format!(
                                    "  {:04} {} 不变 ✓",
                                    ch.index, ch.title
                                ));
                            }
                            let content = api.fetch_content(&p.book_id, &ch.item_id).await.ok();
                            let timeline = if p.lrc_mode != "off" {
                                fetch_timeline(&ch.item_id).await
                            } else {
                                None
                            };
                            // 12g：speech 轴缺失 → timepoint 句级真轴；140：轴用实际
                            // 对比音色 t（与音频同音色防语速错配），失败退 duration 比例
                            let timeline = match timeline {
                                Some(tl) => Some(tl),
                                None if p.lrc_mode != "off" => {
                                    fetch_timepoint_chain(
                                        &api.reqwest_client,
                                        &p.book_id,
                                        &ch.item_id,
                                        &[t],
                                        content.as_deref().unwrap_or(""),
                                        &util::chapter_heading(ch),
                                    )
                                    .await
                                }
                                None => None,
                            };
                            handle_lrc(
                                &existing,
                                ch,
                                &p.lrc_mode,
                                p.verbose,
                                content.as_deref(),
                                timeline.as_deref(),
                                if timeline.is_some() {
                                    None
                                } else {
                                    // 134r：无 speech 轴 → 真实时长按字数比例铺满
                                    fetch_audio_duration(&p.book_id, &ch.item_id, p.tone).await
                                },
                            );
                            return Ok(());
                        }
                    }
                }
            }
            // 大小不同或无法获取 → 继续下载覆盖
        }
    }

    let mut all_tones = vec![p.tone];
    all_tones.extend(p.fallbacks.iter().filter(|&&t| t != p.tone));

    let mut last_err = String::new();
    for &t in &all_tones {
        // 主音色优先用批量预取结果；回退音色仍逐章获取
        let res = if t == p.tone {
            match pre.get(&ch.item_id) {
                Some(pair) => Ok(pair.clone()),
                None => api.fetch_audio(&p.book_id, &ch.item_id, t).await,
            }
        } else {
            api.fetch_audio(&p.book_id, &ch.item_id, t).await
        };
        let (audio_url, key_hex) = match res {
            Ok(v) => v,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        match download_file(&audio_url, &work, p.verbose) {
            Ok(_) => {
                if let Err(e) = decrypt_audio_file(&work, &key_hex) {
                    let _ = fs::remove_file(&work);
                    last_err = format!("tone={} 解密失败: {}", t, e);
                    continue;
                }
                // 105：上游 mp4a+dOps 混搭封装修复（best-effort，失败则后续转换 warn 兜底）
                let _ = fix_opus_box(&work);
                // 番茄音源解密后是 MP4(Opus)，普通播放器不支持 →
                // 默认 remux Ogg(Opus)；--mp3 转码 MP3；--keep-m4a 保留原样
                let mut ext = detect_audio_ext(&work);
                let mut src = work.clone();
                if ext == ".m4a" && !p.keep_m4a {
                    if ffmpeg_available() {
                        let (tmp_ext, tmp_path) = if p.mp3 {
                            (".mp3", out_dir.join(format!("{}.download.mp3", name)))
                        } else {
                            (".ogg", out_dir.join(format!("{}.download.ogg", name)))
                        };
                        let step = if p.mp3 {
                            transcode_to_mp3(&work, &tmp_path)
                        } else {
                            remux_ogg(&work, &tmp_path)
                        };
                        match step {
                            Ok(()) => {
                                let _ = fs::remove_file(&work);
                                src = tmp_path;
                                ext = tmp_ext;
                            }
                            Err(e) => {
                                let _ = fs::remove_file(&tmp_path);
                                if p.verbose {
                                    warn_fallback(&format!(
                                        "  warn 音频转换失败，保留 .m4a: {}",
                                        e
                                    ));
                                } else {
                                    warn_fallback(
                                        "  warn 音频转换失败，保留 .m4a（普通播放器可能无法播放）",
                                    );
                                }
                            }
                        }
                    } else {
                        warn_fallback("  warn 未检测到 ffmpeg，番茄音频保留 .m4a（Android ≤9/iOS 等播放器可能无法播放）");
                    }
                }
                let final_path = out_dir.join(format!("{}{}", name, ext));
                // 清掉同章另一扩展名的旧文件，避免残留两份
                for other in ["mp3", "m4a", "ogg"] {
                    let p_other = out_dir.join(format!("{}.{}", name, other));
                    if p_other != final_path {
                        let _ = fs::remove_file(&p_other);
                    }
                }
                if let Err(e) = fs::rename(&src, &final_path) {
                    let _ = fs::remove_file(&src);
                    last_err = format!("重命名音频失败: {}", e);
                    continue;
                }
                post_process(
                    &final_path,
                    p.abr,
                    p.speed,
                    p.normalize,
                    &p.post_cmd,
                    p.verbose,
                );
                // 封面必须在 post_process 之后写：abr 压缩重写文件会丢掉先前的 ID3
                if let Some(img) = &p.cover_img {
                    if final_path.extension().and_then(|e| e.to_str()) == Some("mp3") {
                        if let Err(e) = embed_cover(&final_path, img) {
                            warn_fallback(&format!("  warn 封面嵌入失败: {}", e));
                        }
                    } else {
                        warn_fallback("  warn 非 MP3 格式跳过封面嵌入");
                    }
                }
                let content = api.fetch_content(&p.book_id, &ch.item_id).await.ok();
                // 听书时间轴（真实毫秒时间戳 LRC）；文字章/失败返回 None 退化估算
                let timeline = if p.lrc_mode != "off" {
                    fetch_timeline(&ch.item_id).await
                } else {
                    None
                };
                // 12g：speech 轴缺失 → timepoint 句级真轴；140：轴用实际下载音色 t
                //（与 mp3 同音色防语速错配），失败退 duration 比例
                let timeline = match timeline {
                    Some(tl) => Some(tl),
                    None if p.lrc_mode != "off" => {
                        fetch_timepoint_chain(
                            &api.reqwest_client,
                            &p.book_id,
                            &ch.item_id,
                            &[t],
                            content.as_deref().unwrap_or(""),
                            &util::chapter_heading(ch),
                        )
                        .await
                    }
                    None => None,
                };
                handle_lrc(
                    &final_path,
                    ch,
                    &p.lrc_mode,
                    p.verbose,
                    content.as_deref(),
                    timeline.as_deref(),
                    if timeline.is_some() {
                        None
                    } else {
                        // 134r：无 speech 轴 → 真实时长按字数比例铺满
                        fetch_audio_duration(&p.book_id, &ch.item_id, p.tone).await
                    },
                );
                return Ok(());
            }
            Err(e) => {
                let _ = fs::remove_file(&work);
                last_err = format!("tone={}: {}", t, e);
            }
        }
    }
    Err(last_err)
}

/// 缓存文件是否仍是密文（TODO 136：m1279 修复前的历史版本曾把未解密密文
/// 落盘，缓存命中只查非空就直接播=杂音——命中密文一律删掉重拉）。
/// 读失败按非密文处理（让后续下载/播放路径自己报错）。
pub fn cache_ciphertext(path: &std::path::Path) -> bool {
    std::fs::read(path)
        .map(|d| fqapi_core::endpoints::video::needs_cenc_decrypt(&d))
        .unwrap_or(false)
}

/// CENC 加密音频就地解密（密钥来自 fqapi playinfo 的 `key_hex`）。
///
/// 明文流（`key_hex` 空）或非 mp4 容器直接返回 Ok。
pub fn decrypt_audio_file(path: &Path, key_hex: &str) -> Result<(), String> {
    if key_hex.is_empty() {
        return Ok(());
    }
    let mut data = fs::read(path).map_err(|e| format!("读取文件失败: {}", e))?;
    if !fqapi_core::endpoints::video::needs_cenc_decrypt(&data) {
        return Ok(());
    }
    let key = crate::fqapi::decode_hex(key_hex)?;
    fqapi_core::endpoints::video::decrypt_cenc_content(&mut data, &key)?;
    fs::write(path, &data).map_err(|e| format!("写回解密文件失败: {}", e))
}

pub fn download_file(url: &str, path: &PathBuf, verbose: bool) -> Result<(), String> {
    if verbose {
        crate::util::note(&format!("  [verbose] DL {}", &url[..url.len().min(80)]));
    }

    let r = std::process::Command::new("curl")
        .args([
            "-sfL",
            "--connect-timeout",
            "15",
            "--max-time",
            "120",
            "-o",
            &path.to_string_lossy(),
            url,
        ])
        .output();
    if let Ok(out) = r {
        if out.status.success() {
            let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            if size > 1000 {
                return Ok(());
            }
        }
        if verbose {
            let stderr = String::from_utf8_lossy(&out.stderr);
            crate::util::note(&format!(
                "  [verbose] curl fail: {}, err={}",
                out.status,
                stderr.trim()
            ));
        }
    }

    let q = format!(
        "curl -sfL --connect-timeout 15 --max-time 120 -o '{}' '{}'",
        path.to_string_lossy().replace('\'', "'\\''"),
        url
    );
    let r = std::process::Command::new("grun").args(["-s", &q]).output();
    if let Ok(out) = r {
        if out.status.success() {
            let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            if size > 1000 {
                return Ok(());
            }
        }
    }

    Err(format!(
        "下载失败: curl 和 grun 均失败 ({})",
        &url[..url.len().min(80)]
    ))
}

// ── Post-processing ─────────────────────────────────────────

pub fn post_process(
    path: &Path,
    abr: u32,
    speed: Option<f32>,
    normalize: bool,
    cmd_template: &str,
    verbose: bool,
) {
    if abr == 0 && speed.is_none() && !normalize && cmd_template.is_empty() {
        return;
    }
    if !path.exists() {
        eprintln!("  {RED}err{RST} {} 不存在", path.display());
        return;
    }

    let orig_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let tmp = path.with_extension("tmp.mp3");
    let _ = fs::remove_file(&tmp); // 清理上次残留

    let ok = if !cmd_template.is_empty() {
        let input_s = path.to_string_lossy().to_string();
        let output_s = tmp.to_string_lossy().to_string();
        let cmd = cmd_template
            .replace("{input}", &input_s)
            .replace("{output}", &output_s);
        if verbose {
            crate::util::note(&format!("  [verbose] post-process: {}", cmd));
        }
        match std::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .output()
        {
            Ok(out) if out.status.success() => true,
            Ok(out) => {
                crate::util::note(&format!(
                    "  err 后处理失败 (exit={}): {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
                false
            }
            Err(e) => {
                crate::util::note(&format!("  {RED}err{RST} 后处理命令执行失败: {}", e));
                false
            }
        }
    } else if abr > 0 {
        // lame 只接受 MP3；Opus/m4a 等容器直接跳过，保留原文件
        let is_mp3 = path
            .extension()
            .map(|e| e.eq_ignore_ascii_case("mp3"))
            .unwrap_or(false);
        if !is_mp3 {
            if verbose {
                crate::util::note("  [verbose] 非 MP3 容器，跳过 lame 压缩");
            }
            true
        } else {
            let p_s = path.to_string_lossy().to_string();
            let t_s = tmp.to_string_lossy().to_string();
            let abr_s = abr.to_string();
            let args = vec!["--abr", &abr_s, "--silent", &p_s, &t_s];
            match std::process::Command::new("lame").args(&args).output() {
                Ok(out) if out.status.success() => true,
                Ok(out) => {
                    crate::util::note(&format!(
                        "  err lame 压缩失败 (exit={}): {}",
                        out.status,
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                    false
                }
                Err(e) => {
                    crate::util::note(&format!("  {RED}err{RST} lame 未安装或执行失败: {}", e));
                    false
                }
            }
        }
    } else {
        true
    };

    if ok && tmp.exists() {
        let new_size = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        if new_size > 1000 {
            fs::rename(&tmp, path).unwrap_or_else(|e| {
                crate::util::note(&format!("  {RED}err{RST} 重命名失败: {}", e))
            });
            if verbose {
                crate::util::note(&format!(
                    "  [verbose] 压缩完成: {}→{} ({}% of original)",
                    path.display(),
                    new_size,
                    (new_size as f64 / orig_size.max(1) as f64 * 100.0) as u32
                ));
            }
        } else {
            crate::util::note(&format!(
                "  {RED}err{RST} 压缩后文件过小 ({}b), 保留原文件",
                new_size
            ));
            let _ = fs::remove_file(&tmp);
        }
    }
}

// ── LRC ─────────────────────────────────────────────────────

pub fn gen_lrc_text(ch: &Chapter) -> String {
    format!(
        "[ti:{}]\n[ar:fq]\n[00:00.00]{}\n",
        util::chapter_heading(ch),
        util::chapter_heading(ch)
    )
}

pub fn gen_lrc_text_full(ch: &Chapter, content: &str, duration: Option<f64>) -> String {
    let heading = util::chapter_heading(ch);
    let mut out = format!("[ti:{}]\n[ar:fq]\n[00:00.00]{}\n", heading, heading);
    let lines: Vec<&str> = content
        .lines()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty() && t.len() >= 5)
        .collect();
    match duration {
        // 134r：真实时长（video_duration）→ 按字数比例铺满（听文精确对齐）
        Some(dur) if dur > 3.0 && !lines.is_empty() => {
            let total: f64 = lines.iter().map(|t| t.chars().count() as f64).sum();
            let span = dur - 3.0;
            let mut acc = 0.0f64;
            for t in &lines {
                let sec = 3.0 + acc / total * span;
                out.push_str(&format!("[{:02}:{:05.2}]", (sec as u32) / 60, sec % 60.0));
                out.push_str(t);
                out.push('\n');
                acc += t.chars().count() as f64;
            }
        }
        // 退化估算（无时长接口）：chars 计数 + 4.4 字/秒——原 t.len() 是**字节**
        //（中文 3B/字 → 0.86s/字，LRC 系统性超前音频 3.7 倍）；
        // 语速 3.5→4.4 字/秒（NewAudio 实测 ~2000 字/500s ≈ 4.4）
        _ => {
            let mut sec: u32 = 3;
            for t in &lines {
                let m = sec / 60;
                let s = sec % 60;
                out.push_str(&format!("[{:02}:{:05.2}]", m, s as f64));
                out.push_str(t);
                out.push('\n');
                sec += (t.chars().count() as f64 / 4.4).max(1.0) as u32;
            }
        }
    }
    out
}

/// 听书章节时间轴：GET /api/v1/chapters/{item_id}/timeline 的 speech_text。
/// 普通文字章节（code 1301008 no available speech text）/ 空/失败 → None。
pub async fn fetch_timeline(item_id: &str) -> Option<String> {
    if item_id.is_empty() {
        return None;
    }
    let v = crate::fqapi::get_json(&format!("/api/v1/chapters/{}/timeline", item_id), "")
        .await
        .ok()?;
    if v.get("code").and_then(|c| c.as_i64()) != Some(0) {
        return None;
    }
    let s = v.get("data")?.get("speech_text")?.as_str()?;
    (!s.trim().is_empty()).then(|| s.to_string())
}

/// 134r：音频真实时长——GET /api/v1/audio/books/{book}/chapters/{ch} 的
/// video_model.video_duration（秒）。LRC 无 speech 轴时按字数比例铺满此时长。
pub async fn fetch_audio_duration(book_id: &str, item_id: &str, tone: usize) -> Option<f64> {
    if item_id.is_empty() {
        return None;
    }
    let v = crate::fqapi::get_json(
        &format!("/api/v1/audio/books/{book_id}/chapters/{item_id}"),
        &format!("tone_id={tone}"),
    )
    .await
    .ok()?;
    if v.get("code").and_then(|c| c.as_i64()) != Some(0) {
        return None;
    }
    let vm = v.get("data")?.get(0)?.get("video_model")?.as_str()?;
    let parsed: serde_json::Value = serde_json::from_str(vm).ok()?;
    parsed.get("video_duration")?.as_f64()
}

/// 12g：timepoint 句级真轴 → speech 行格式（`[ms,0]<ms,sp,ep>text`，交 speech_to_lrc）。
/// 双轨：req_type=2（audio/真人讲书）先试，失败/101041 降 1（tts/TTS·文字版）。
/// content=strip 后正文；失败/无句 → None（调用处回退 duration 比例，仅作最后兜底）。
pub async fn fetch_timepoint(
    client: &reqwest::Client,
    book_id: &str,
    item_id: &str,
    tone: usize,
    content: &str,
    heading: &str,
) -> Option<String> {
    if item_id.is_empty() || content.is_empty() {
        return None;
    }
    let dev = format!(
        "{:016}",
        7_000_000_000_000_000u64 + rand::random::<u64>() % 100_000_000_000
    );
    let common =
        fqapi_core::endpoints::book::DIRECTORY_READING_QUERY_SUFFIX.replace("{device_id}", &dev);
    // 137续：reading.snssdk.com 多 IP 轮询，坏节点（如 36.158）对请求回空 body——
    // reqwest 视为成功响应不换 IP，应用层只能换域名重试。api5 fqnovel 同 path
    // 实测 code:0 完整轴（2026-12-13 平板诊断）。
    for host in ["reading.snssdk.com", "api5-normal-sinfonlineb.fqnovel.com"] {
        for rt in [2u8, 1u8] {
            let url = format!(
                "https://{host}/reading/reader/audio/timepoint/\
                 ?book_id={book_id}&item_id={item_id}&req_type={rt}&tone_id={tone}{common}"
            );
            let Ok(resp) = client
                .get(&url)
                .header("X-Xs-From-Web", "0")
                .header(reqwest::header::USER_AGENT, "okhttp/5.0.0-alpha.2")
                .send()
                .await
            else {
                // 138 取证（m1426）：组合失败入 rust.log
                log::warn!("timepoint {host} rt{rt} book={book_id}: send fail");
                continue; // 网络失败试下一组合
            };
            let Ok(txt) = resp.text().await else {
                log::warn!("timepoint {host} rt{rt} book={book_id}: body read fail");
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) else {
                // 空 body/错误页（坏节点 EOF 实锤点）
                log::warn!(
                    "timepoint {host} rt{rt} book={book_id}: non-json ({}B): {:.80}",
                    txt.len(),
                    txt
                );
                continue;
            };
            if v.get("code").and_then(|c| c.as_i64()) == Some(0) {
                return timepoint_to_speech(&v, content, heading);
            }
            // code≠0（101041 AUDIO_SYNC_NOT_SUPPORT / 101042 NOT_READY /
            // 101049 TTS_MAY_HASNT_PRODUCT…）→ 试下一组合
            log::warn!(
                "timepoint {host} rt{rt} book={book_id}: code {}",
                v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1)
            );
        }
    }
    log::warn!("timepoint ALL-FAIL book={book_id} item={item_id} tone={tone}");
    None
}

/// 158/140：TTS/LRC tone 候选链——首候选（已验证 tone 或主 tone）打头，主 tone
/// 补位，回退列表去重追加；cached=0 视为未知从主 tone 起步。
pub(crate) fn tone_candidates(primary: usize, cached: usize, fallbacks: &[usize]) -> Vec<usize> {
    let start = if cached != 0 { cached } else { primary };
    let mut v = vec![start];
    if primary != start {
        v.push(primary);
    }
    for t in fallbacks {
        if !v.contains(t) {
            v.push(*t);
        }
    }
    v
}

/// 140：按 tone 链依次取 timepoint 轴，首个成功即返。
/// tones[0] 应=实际下载音色（轴与 mp3 同音色防语速错配），其后回退链。
pub(crate) async fn fetch_timepoint_chain(
    client: &reqwest::Client,
    book_id: &str,
    item_id: &str,
    tones: &[usize],
    content: &str,
    heading: &str,
) -> Option<String> {
    for &tone in tones {
        if let Some(s) = fetch_timepoint(client, book_id, item_id, tone, content, heading).await {
            return Some(s);
        }
    }
    None
}

/// 正文分段（para=服务端 `<p idx>` 索引）双形态：
/// ① HTML strip 源（core_content）：段界 `\n\n`（空 `<p></p>` 的空段滤除后与 idx 对齐）；
/// ② 纯文本源（legacy/batch，单 `\n` 分段且首行=章节标题）：跳过标题行（=10000 段）后按行对齐。
pub(crate) fn split_paras<'a>(content: &'a str, heading: &str) -> Vec<&'a str> {
    if content.contains("\n\n") {
        content.split("\n\n").filter(|s| !s.is_empty()).collect()
    } else {
        let mut it = content.split('\n').filter(|s| !s.is_empty());
        // 标题行=10000 段不占 para。144：首行可能与目录 heading 不同源（实测
        // 首行 `027.一如既往…` 集数标题 vs heading `第1章 狗作者穿书！`，==校验
        // 失败 → fq_paras[0]=标题占位 → cut/轴整体偏 1 行）——补集数标题模式。
        if it
            .clone()
            .next()
            .is_some_and(|l| (!heading.is_empty() && l.trim() == heading.trim()) || is_ep_title(l))
        {
            it.next();
        }
        it.collect()
    }
}

/// 144：集数/章节编号标题行识别（`027.…`、`第12章 …` 之外的 `12.…`/`12、…` 形态）。
fn is_ep_title(line: &str) -> bool {
    let t = line.trim();
    let n = t.chars().take_while(|c| c.is_ascii_digit()).count();
    (1..=4).contains(&n) && matches!(t.chars().nth(n), Some('.' | '．' | '、'))
}

/// time_points → speech 行。10000=标题段跳过（LRC 头已有 [00:00.00] 标题）；
/// end_para_off=inclusive（177 实测：尾标点在 end 位，[start,end) 会漏）。
fn timepoint_to_speech(v: &serde_json::Value, content: &str, heading: &str) -> Option<String> {
    let pts = v.get("data")?.get("time_points")?.as_array()?;
    let paras = split_paras(content, heading);
    let mut out = String::new();
    for p in pts {
        let sp = match p.get("start_para").and_then(|x| x.as_i64()) {
            Some(x) if (0..10000).contains(&x) => x as usize,
            _ => continue, // 10000=标题段 / 缺字段
        };
        let ep = p
            .get("end_para")
            .and_then(|x| x.as_i64())
            .filter(|&x| (0..10000).contains(&x))
            .map(|x| x as usize)
            .unwrap_or(sp);
        let so = p
            .get("start_para_off")
            .and_then(|x| x.as_i64())
            .unwrap_or(0)
            .max(0) as usize;
        let eo = p
            .get("end_para_off")
            .and_then(|x| x.as_i64())
            .unwrap_or(0)
            .max(0) as usize;
        let ms = p.get("start_time").and_then(|x| x.as_u64()).unwrap_or(0);
        let Some(seg) = cut_sentence(&paras, sp, so, ep, eo) else {
            continue;
        };
        if seg.is_empty() {
            continue;
        }
        out.push_str(&format!("[{ms},0]<{ms},{sp},{ep}>{seg}\n"));
    }
    (!out.is_empty()).then_some(out)
}

/// chars 级切句：同段 [so..=eo]（inclusive）；跨段拼接（177 实测 0 跨段，保险）。
fn cut_sentence(paras: &[&str], sp: usize, so: usize, ep: usize, eo: usize) -> Option<String> {
    let p_start = *paras.get(sp)?;
    if sp == ep {
        let chars: Vec<char> = p_start.chars().collect();
        let end = (eo + 1).min(chars.len());
        return (so < end).then(|| chars[so..end].iter().collect());
    }
    let mut s: Vec<char> = p_start.chars().skip(so).collect();
    for mid in sp + 1..ep {
        s.push('\n');
        s.extend(paras.get(mid)?.chars());
    }
    s.push('\n');
    s.extend(paras.get(ep)?.chars().take(eo + 1));
    Some(s.into_iter().collect())
}

/// 听书 speech_text → LRC 文本。行格式 `[4450,0]<4450,0,0>文本`（毫秒时间戳）→ `[mm:ss.xx]文本`。
/// 33a 打底：段 → 句级轴时间区间（TTS 逐段播放的定位基础）。
/// speech 行格式（12g）：`[start,0]<start,sp,ep>text`——覆盖句=sp<=para<=ep；
/// 返回 (首覆盖句 start, 段末=下一非覆盖句 start)；末段无后继 → end=None
/// （上层 fallback 音频总长）。10000 标题段因 sp=10000>para 不参与。
#[allow(dead_code)] // 33a 打底：33b 播放桩接线后移除
/// speech 行尾最大 start ms（`[ms,0]<ms,sp,ep>text`）——真人/原书 tp 末句 end 比例用。
pub(crate) fn speech_last_ms(s: &str) -> Option<u64> {
    s.lines()
        .filter_map(|l| {
            let a = l.find('<')?;
            let inner = &l[a + 1..];
            let b = inner.find('>')?;
            inner[..b].split(',').next()?.parse::<u64>().ok()
        })
        .max()
}

pub(crate) fn para_time_span(speech: &str, para: usize) -> Option<(u64, Option<u64>)> {
    let mut seq: Vec<(u64, usize, usize)> = Vec::new();
    for line in speech.lines() {
        let Some(a) = line.find('<') else { continue };
        let inner = &line[a + 1..];
        let Some(b) = inner.find('>') else { continue };
        let mut it = inner[..b].split(',');
        let (Some(s), Some(sp), Some(ep)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let (Ok(s), Ok(sp), Ok(ep)) = (s.parse::<u64>(), sp.parse::<usize>(), ep.parse::<usize>())
        else {
            continue;
        };
        seq.push((s, sp, ep));
    }
    if seq.is_empty() {
        return None;
    }
    let mut first: Option<u64> = None;
    let mut last_i = 0usize;
    for (i, (s, sp, ep)) in seq.iter().enumerate() {
        if *sp <= para && para <= *ep {
            first.get_or_insert(*s);
            last_i = i;
        }
    }
    first.map(|f| (f, seq.get(last_i + 1).map(|n| n.0)))
}

pub fn speech_to_lrc(ch: &Chapter, speech: &str) -> String {
    let heading = util::chapter_heading(ch);
    let mut out = format!("[ti:{}]\n[ar:fq]\n", heading);
    for line in speech.lines() {
        let t = line.trim();
        let Some(head) = t.strip_prefix('[') else {
            continue;
        };
        let Some((ts, body)) = head.split_once(']') else {
            continue;
        };
        let Some(ms) = ts.split(',').next().and_then(|x| x.parse::<u64>().ok()) else {
            continue;
        };
        let Some(text) = body.find('>').map(|i| &body[i + 1..]) else {
            continue;
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "[{:02}:{:02}.{:02}]{}\n",
            ms / 60_000,
            (ms / 1000) % 60,
            (ms % 1000) / 10,
            text
        ));
    }
    out
}

pub fn write_lrc_file(
    path: &Path,
    ch: &Chapter,
    content: Option<&str>,
    timeline: Option<&str>,
    duration: Option<f64>,
) -> Result<(), String> {
    let lrc_path = path.with_extension("lrc");
    // 听书时间轴优先（真实时间戳），退化到正文估算/标题占位
    let text = match timeline {
        Some(s) => speech_to_lrc(ch, s),
        None => match content {
            Some(c) => gen_lrc_text_full(ch, c, duration),
            None => gen_lrc_text(ch),
        },
    };
    fs::write(&lrc_path, &text).map_err(|e| format!("写入 LRC: {}", e))?;
    if text.lines().count() < 2 {
        return Err("LRC 内容过短".into());
    }
    Ok(())
}

pub fn embed_lrc(
    mp3_path: &Path,
    ch: &Chapter,
    verbose: bool,
    content: Option<&str>,
    timeline: Option<&str>,
    duration: Option<f64>,
) {
    use id3::frame::Lyrics;
    use id3::{Content, Frame, Tag, TagLike};

    let lrc_text = match timeline {
        Some(s) => speech_to_lrc(ch, s),
        None => match content {
            Some(c) => gen_lrc_text_full(ch, c, duration),
            None => gen_lrc_text(ch),
        },
    };
    let mut tag = match Tag::read_from_path(mp3_path) {
        Ok(t) => t,
        Err(_) => Tag::new(),
    };

    tag.add_frame(Frame::with_content(
        "USLT",
        Content::Lyrics(Lyrics {
            lang: "chi".into(),
            description: "lrc".into(),
            text: lrc_text,
        }),
    ));

    if let Err(e) = tag.write_to_path(mp3_path, id3::Version::Id3v24) {
        if verbose {
            crate::util::note(&format!("  [verbose] embed lrc fail: {}", e));
        }
    }
}

fn handle_lrc(
    path: &Path,
    ch: &Chapter,
    mode: &str,
    verbose: bool,
    content: Option<&str>,
    timeline: Option<&str>,
    duration: Option<f64>,
) {
    // MP4/m4a 不能用 ID3 嵌入歌词，embed/both 退化为外置 .lrc，避免写坏容器
    let is_mp3 = path
        .extension()
        .map(|e| e.eq_ignore_ascii_case("mp3"))
        .unwrap_or(false);
    let effective = if is_mp3 {
        mode
    } else {
        match mode {
            "embed" | "both" => "external",
            m => m,
        }
    };
    match effective {
        "external" => {
            if let Err(e) = write_lrc_file(path, ch, content, timeline, duration) {
                crate::util::note(&format!("  {RED}err{RST} LRC: {}", e));
            }
        }
        "embed" => embed_lrc(path, ch, verbose, content, timeline, duration),
        "both" => {
            if let Err(e) = write_lrc_file(path, ch, content, timeline, duration) {
                crate::util::note(&format!("  {RED}err{RST} LRC: {}", e));
            }
            embed_lrc(path, ch, verbose, content, timeline, duration);
        }
        _ => {}
    }
}

// ── TTS conversion ──────────────────────────────────────────

/// 114④ 统一入口：`-` 读标准输入；目录批量；文件；否则当内联文字直接合成。
/// 像路径却不存在（./、/、含 /、.txt/.md 结尾）仍报错，避免打错路径被当文字。
pub fn convert_tts_path(path: &str, output_dir: Option<PathBuf>, p: &TtsParams) {
    if path == "-" {
        let mut text = String::new();
        if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut text) {
            eprintln!("  {RED}err{RST} 读标准输入: {e}");
            return;
        }
        if text.trim().is_empty() {
            eprintln!("  {RED}err{RST} 标准输入为空");
            return;
        }
        convert_tts_inline(&text, output_dir, p);
        return;
    }
    let pt = Path::new(path);
    if pt.is_dir() {
        convert_tts_dir(pt, output_dir, p);
    } else if pt.is_file() {
        convert_tts_file(pt, output_dir, p);
    } else if looks_like_path(path) {
        eprintln!("  {RED}err{RST} 文件不存在: {path}");
    } else {
        convert_tts_inline(path, output_dir, p);
    }
}

/// 路径特征判定（防止打错的路径被当内联文字）。
fn looks_like_path(s: &str) -> bool {
    s.starts_with('.')
        || s.starts_with('/')
        || s.contains('/')
        || s.contains('\\')
        || s.ends_with(".txt")
        || s.ends_with(".md")
}

/// 内联文字/stdin 合成（114④）：写临时 txt → 复用 convert_tts_file → 输出 cwd/tts_{ts}.mp3。
fn convert_tts_inline(text: &str, output_dir: Option<PathBuf>, p: &TtsParams) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("tts_{ts}.txt"));
    if let Err(e) = std::fs::write(&tmp, text) {
        eprintln!("  {RED}err{RST} 写临时文件: {e}");
        return;
    }
    let out = output_dir.or_else(|| std::env::current_dir().ok());
    convert_tts_file(&tmp, out, p);
    let _ = std::fs::remove_file(&tmp);
}

pub fn convert_tts_file(input: &Path, output_dir: Option<PathBuf>, p: &TtsParams) {
    let name = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let out = output_dir.unwrap_or_else(|| input.parent().unwrap_or(Path::new(".")).to_path_buf());
    fs::create_dir_all(&out).expect("创建目录失败");
    let out_path = out.join(format!("{}.mp3", name));
    if out_path.exists() {
        println!("{GREEN}ok{RST} 已存在: {}", out_path.display());
        return;
    }
    let text = match fs::read_to_string(input) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("  {RED}err{RST} 读文件: {}", e);
            return;
        }
    };
    println!("  {} → {}", name, out_path.display());
    if let Err(e) = run_edge_tts(
        &text, &p.voice, &p.rate, &p.volume, &p.pitch, &out_path, p.verbose,
    ) {
        eprintln!("  {RED}err{RST} {}", e);
        return;
    }
    post_process(&out_path, p.abr, p.speed, p.normalize, &p.cmd, p.verbose);
    handle_lrc(
        &out_path,
        &Chapter {
            index: 0,
            title: name.into(),
            item_id: String::new(),
        },
        &p.lrc_mode,
        p.verbose,
        Some(&text),
        None,
        None, // TTS 无番茄时长
    );
}

pub fn convert_tts_dir(input: &Path, output_dir: Option<PathBuf>, params: &TtsParams) {
    let out = output_dir.unwrap_or_else(|| {
        let mut dir = input.to_path_buf();
        dir.push("Audio");
        dir
    });
    fs::create_dir_all(&out).expect("创建目录失败");

    let entries: Vec<_> = match fs::read_dir(input) {
        Ok(d) => d
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.path()
                    .extension()
                    .map(|ext| ext == "txt")
                    .unwrap_or(false)
            })
            .collect(),
        Err(e) => {
            eprintln!("  {RED}err{RST} 读目录: {}", e);
            return;
        }
    };
    if entries.is_empty() {
        println!("  无 .txt 文件");
        return;
    }

    let pb = ProgressBar::new(entries.len() as u64);
    pb.set_style(util::bar_style("magenta/cyan", 1));
    pb.enable_steady_tick(std::time::Duration::from_millis(120));

    // 114④ -j 并发：分块多线程，默认 1 串行、上限 8；ProgressBar 与失败计数线程安全
    let jobs = params.jobs.unwrap_or(1).clamp(1, 8);
    let chunk = entries.len().div_ceil(jobs);
    let failed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::scope(|s| {
        for ch in entries.chunks(chunk.max(1)) {
            let pb = pb.clone();
            let failed = failed.clone();
            let out = out.clone();
            s.spawn(move || {
                for entry in ch {
                    let inp = entry.path();
                    let name = inp
                        .file_stem()
                        .and_then(|x| x.to_str())
                        .unwrap_or("unknown")
                        .to_string();
                    let out_path = out.join(format!("{}.mp3", name));
                    if out_path.exists() {
                        pb.inc(1);
                        continue;
                    }
                    let text = match fs::read_to_string(&inp) {
                        Ok(t) => t,
                        Err(e) => {
                            pb.set_message(format!("✗{}: {}", name, e));
                            failed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            pb.inc(1);
                            continue;
                        }
                    };
                    pb.set_message(name.clone());
                    if let Err(e) = run_edge_tts(
                        &text,
                        &params.voice,
                        &params.rate,
                        &params.volume,
                        &params.pitch,
                        &out_path,
                        params.verbose,
                    ) {
                        pb.set_message(format!("✗{}: {}", name, e));
                        failed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    } else {
                        post_process(
                            &out_path,
                            params.abr,
                            params.speed,
                            params.normalize,
                            &params.cmd,
                            params.verbose,
                        );
                        handle_lrc(
                            &out_path,
                            &Chapter {
                                index: 0,
                                title: name.clone(),
                                item_id: String::new(),
                            },
                            &params.lrc_mode,
                            params.verbose,
                            Some(&text),
                            None,
                            None, // TTS 无番茄时长
                        );
                    }
                    pb.inc(1);
                    thread::sleep(std::time::Duration::from_millis(100));
                }
            });
        }
    });
    pb.finish_and_clear();
    let total = entries.len();
    let failed = failed.load(std::sync::atomic::Ordering::SeqCst);
    println!("  完成 {}/{}", total - failed, total);
    if failed > 0 {
        println!("  失败 {} 文件", failed);
    }
}

fn run_edge_tts(
    text: &str,
    voice: &str,
    rate: &str,
    volume: &str,
    pitch: &str,
    out_path: &Path,
    verbose: bool,
) -> Result<(), String> {
    let r = std::process::Command::new("edge-tts")
        .arg("-t")
        .arg(text)
        .arg("-v")
        .arg(voice)
        .arg("--rate")
        .arg(rate)
        .arg("--volume")
        .arg(volume)
        .arg("--pitch")
        .arg(pitch)
        .arg("--write-media")
        .arg(out_path.to_string_lossy().to_string())
        .output();
    if let Ok(out) = r {
        if out.status.success() {
            let size = fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
            if size > 1000 {
                return Ok(());
            }
        }
        if verbose {
            crate::util::note(&format!(
                "  [verbose] edge-tts: status={}, err={}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        return Err(format!("edge-tts 退出码 {}", out.status));
    }
    Err("找不到 edge-tts 命令".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 136：缓存密文检测——明文/缺失 → false（不误删正常缓存）。
    /// 密文→true 正例由真实下载文件实证（needs_cenc_decrypt 同函数在解密链
    /// 对 sinf=1 真文件返回 true）；手造 stsd/enca box 树过重不入单测。
    #[test]
    fn cache_ciphertext_keeps_plain_and_missing() {
        let dir = std::env::temp_dir().join(format!("fq_cmt_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("b.m4a");
        std::fs::write(&plain, b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom").unwrap();
        assert!(!cache_ciphertext(&plain), "明文应判非密文（防误删）");
        assert!(!cache_ciphertext(&dir.join("missing.m4a")), "不存在→false");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// m1393②：speech 行尾最大 start ms（真人/原书 tp 末句 end 比例）。
    #[test]
    fn speech_last_ms_takes_max_start() {
        let sp = "[100,0]<100,0,0>a\n[5000,0]<5000,3,4>b\n[3000,0]<3000,5,5>c";
        assert_eq!(speech_last_ms(sp), Some(5000));
        assert_eq!(speech_last_ms(""), None);
        assert_eq!(speech_last_ms("garbage"), None);
    }

    /// 134r：真实时长 → 按字数比例铺满；末行时间 ≈ duration、单调递增。
    #[test]
    fn para_time_span_aggregates_sentences() {
        // 33a：段区间=覆盖句首 start ~ 下一非覆盖句 start；末段 end=None
        let speech =
            "[0,0]<0,0,0>甲\n[1000,0]<1000,0,0>乙\n[2000,0]<2000,1,1>丙\n[3000,0]<3000,1,1>丁\n";
        assert_eq!(para_time_span(speech, 0), Some((0, Some(2000))));
        assert_eq!(para_time_span(speech, 1), Some((2000, None)));
        // 空/坏行 → None
        assert_eq!(para_time_span("", 0), None);
        assert_eq!(para_time_span("garbage\n", 0), None);
        // 10000 标题段不参与（sp>para 覆盖条件）
        let t = "[0,0]<0,10000,10000>标题\n[500,0]<500,0,0>正文\n";
        assert_eq!(para_time_span(t, 0), Some((500, None)));
    }

    #[test]
    fn lrc_duration_spans_full_audio() {
        let ch = Chapter {
            index: 1,
            item_id: "x".into(),
            title: "第1章 测".into(),
        };
        let content = "第一行内容字数十个字\n第二行内容字数十个字\n第三行内容字数十个字\n第四行内容字数十个字";
        let lrc = gen_lrc_text_full(&ch, content, Some(100.0));
        let stamps: Vec<f64> = lrc
            .lines()
            .filter_map(|l| l.strip_prefix('['))
            .filter_map(|l| l.split_once(']'))
            .filter_map(|(ts, _)| {
                let (m, rest) = ts.split_once(':')?;
                let m: f64 = m.parse().ok()?;
                let s: f64 = rest.parse().ok()?;
                Some(m * 60.0 + s)
            })
            .collect();
        assert!(stamps.len() >= 5, "heading+4 行: {}", stamps.len());
        assert!(stamps.windows(2).all(|w| w[1] >= w[0]), "单调递增");
        // 末行起点应接近 duration（差一个行距内：4 行等字数 → 行距 ~24s，起点 ≈ 100-24=76）
        let last = *stamps.last().unwrap();
        assert!((70.0..95.0).contains(&last), "末行起点 {last} 应铺近 100s");
    }

    /// 12g：timepoint 切句——10000 标题段跳过、end_para_off=inclusive（尾标点在 end 位）、
    /// 空 <p> 段滤除后 para=<p idx> 对齐（177 实测形态）。
    #[test]
    fn timepoint_cut_inclusive_and_title_skip() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"code":0,"data":{"time_points":[
                {"start_time":0,"end_time":4105,"start_para":10000,"start_para_off":0,"end_para":10000,"end_para_off":14},
                {"start_time":4105,"end_time":5000,"start_para":1,"start_para_off":0,"end_para":1,"end_para_off":4},
                {"start_time":5000,"end_time":6000,"start_para":1,"start_para_off":5,"end_para":1,"end_para_off":9}
            ]}}"#,
        )
        .unwrap();
        // 段0=&（无句覆盖）；连续两个 \n\n=空 <p> 段，滤除后 para1=正文首段
        let content = "&\n\n\n\n考生之间，互相掠夺";
        let out = timepoint_to_speech(&v, content, "").unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "10000 标题段应跳过: {out}");
        assert_eq!(lines[0], "[4105,0]<4105,1,1>考生之间，");
        assert_eq!(lines[1], "[5000,0]<5000,1,1>互相掠夺");
        // 端到端：speech_to_lrc 解析出的时间戳/文本
        let ch = Chapter {
            index: 1,
            item_id: "x".into(),
            title: "第1章 测".into(),
        };
        let lrc = speech_to_lrc(&ch, &out);
        assert!(lrc.contains("[00:04.10]考生之间，"), "lrc={lrc}");
        assert!(lrc.contains("[00:05.00]互相掠夺"), "lrc={lrc}");
    }

    /// 12g：跨段句拼接（177 实测 0 跨段，保险路径）。
    #[test]
    fn timepoint_cut_cross_para() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"code":0,"data":{"time_points":[
                {"start_time":100,"end_time":200,"start_para":1,"start_para_off":2,"end_para":2,"end_para_off":1}
            ]}}"#,
        )
        .unwrap();
        let out = timepoint_to_speech(&v, "标题\n\nAB段一\n\nCD段二", "").unwrap();
        assert_eq!(out, "[100,0]<100,1,2>段一\nCD\n");
    }

    /// 134r：估算版 chars 修正——中文 10 字/行按 4.4 字/s ≈ 2s 行距，
    /// 原 bytes 版（30B/3.5≈8.6s）会超前 3.7 倍。
    #[test]
    fn lrc_estimate_uses_chars_not_bytes() {
        let ch = Chapter {
            index: 1,
            item_id: "x".into(),
            title: "第1章 测".into(),
        };
        let content = "十个字的中文行一个\n十个字的中文行二个\n十个字的中文行三个";
        let lrc = gen_lrc_text_full(&ch, content, None);
        let stamps: Vec<f64> = lrc
            .lines()
            .filter_map(|l| l.strip_prefix('['))
            .filter_map(|l| l.split_once(']'))
            .filter_map(|(ts, _)| {
                let (m, rest) = ts.split_once(':')?;
                Some(m.parse::<f64>().ok()? * 60.0 + rest.parse::<f64>().ok()?)
            })
            .collect();
        // heading=0s，行1=3s、行2≈3+10/4.4≈5.3、行3≈7.5 → 全长 < 12s（bytes 版 > 20s）
        assert!(stamps.len() >= 4);
        assert!(
            stamps[1] >= 3.0 && stamps[1] < 4.0,
            "行1 = 3s: {}",
            stamps[1]
        );
        assert!(
            *stamps.last().unwrap() < 12.0,
            "估算全长 {} 应 < 12s（bytes 版 >20s）",
            stamps.last().unwrap()
        );
    }

    /// 105：mp4a+dOps 混搭 → tag 改 Opus；标准封装/无关文件不动。
    #[test]
    fn patch_opus_sample_entry_fixes_mixed_box() {
        // 混搭：mp4a 后 64B 窗口内有 dOps、无 esds → 替换
        let mut mixed = b"ftypmp4a".to_vec();
        mixed.extend_from_slice(&[0u8; 32]);
        mixed.extend_from_slice(b"dOps");
        mixed.extend_from_slice(&[0u8; 16]);
        assert!(patch_opus_sample_entry(&mut mixed));
        assert_eq!(&mixed[4..8], b"Opus");
        // 幂等：已是 Opus（无 mp4a）→ 不动
        assert!(!patch_opus_sample_entry(&mut mixed));
        // 标准 AAC：mp4a + esds → 不碰
        let mut aac = b"xxxxmp4a".to_vec();
        aac.extend_from_slice(&[0u8; 8]);
        aac.extend_from_slice(b"esds");
        assert!(!patch_opus_sample_entry(&mut aac));
        assert_eq!(&aac[4..8], b"mp4a");
        // mp4a 后窗口内无 dOps → 不动
        let mut other = b"xxxxmp4a".to_vec();
        other.extend_from_slice(&[0u8; 128]);
        assert!(!patch_opus_sample_entry(&mut other));
        assert_eq!(&other[4..8], b"mp4a");
        // 无 mp4a → 不动
        let mut none = b"OggSxxxx".to_vec();
        assert!(!patch_opus_sample_entry(&mut none));
    }
}
