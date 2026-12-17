//! # read — 终端 TUI 连贯阅读
//!
//! UI 布局抄 `bugzmanov/bookokrat`（1292★，ratatui）：普通模式 = 左目录面板 +
//! 右正文 + 底部 3 行帮助栏，焦点面板边框高亮；`z` 进 zen 模式（全屏正文，
//! 藏目录与帮助栏）。进度模型（章 item_id + 行偏移）抄 `rereader`；内容源接
//! fq `fetch_content`。
//!
//! 键位（91 大重设计，m0130）：正文焦点 `j/k/↑↓` 段落光标 · `,`.` 翻 2/3、1/2 页 ·
//! `<>`/`n/p` 切章 · `space` 查看光标处图片 · `d/u/g/G` 行滚 · `Tab` 目录 ·
//! `z` zen · `?` 帮助 · `q` 退出。目录焦点：`j/k` 选择 · `Enter` 跳转 ·
//! `←` 返回上级（146，来源 UI）· `Tab/Esc` 回正文。

use crate::api::{self, Client};
use crate::store::{self, ReadPos};
use crate::types::{Chapter, ChapterRange, Config};
use crate::util::{self, DIM, RED, RST};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::{Frame, Terminal};
use std::io::{IsTerminal, Stdout};

#[allow(dead_code)] // 批C③ ?/h 帮助框将使用
const HELP: &str =
    "j/k 段光标 · ,. 翻页 · <> 章节 · space 看图 · Tab 目录 · z zen · t/Enter 播放 · () 段跳 · [] 倍速 · 9/0 音量 · ? 帮助 · q 退出";
#[allow(dead_code)] // 批C③ 将使用
const HELP_NAV: &str = "j/k 选择 · Enter 跳转 · ← 返回上级 · Tab/Esc 回正文 · q 退出";
/// 左目录面板宽度（132i m0502：随屏宽档位自适应，非定宽；80 列=28 与旧定宽一致）
/// 134d/134e：目录栏宽度=util::nav_width（宽高比缩放）+ ui.nav_width 覆盖（panel 共享进程内读）。
fn nav_w(width: u16) -> u16 {
    let h = crossterm::terminal::size().map(|(_, h)| h).unwrap_or(24);
    crate::util::nav_width(width, h, super::panel::nav_override())
}

/// 段落种类（91）：文本段可高亮，图片段不高亮（space 查看）。
#[derive(PartialEq, Clone, Debug)]
enum ParaKind {
    Text,
    Image(String),
}

/// 段落：行区间 [start, end)，供段落光标导航（91）。
#[derive(PartialEq, Clone, Debug)]
struct Para {
    start: usize,
    end: usize,
    kind: ParaKind,
}

/// 焦点面板（bookokrat FocusedPanel/MainPanel 简化版）。
#[derive(PartialEq, Clone, Copy)]
enum Focus {
    Content,
    Nav,
}

/// TUI 状态。
/// 33b（m1110/m1223）：TTS 播放态——上栏状态、双 cursor 音频侧。
#[derive(Clone)]
pub struct TtsPlay {
    /// 段索引（0-based，与 paras 段对齐）
    pub para: usize,
    /// 总段数
    pub total: usize,
    /// 33b-v：当前句所在正文行号（highlight_lines 橙高亮挂点；定位逻辑=时间轴 para→行）
    pub line: usize,
    /// 段内已播毫秒（暂停时冻结）
    pub pos_ms: u64,
    /// 段总时长毫秒
    pub dur_ms: u64,
    /// 暂停中
    pub paused: bool,
    /// 33b-vi（m1223④⑤）：跟随态——用户无操作时自动翻页跟随；用户操作打断=false
    pub follow: bool,
    /// m1279④：播放倍速（tick 推进 ×speed，与 mpv --start 音频轴同轴）
    pub speed: f64,
}

/// 毫秒→mm:ss（上栏/状态用）。
fn fmt_ms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// 33b-vi：TTS 定时推进（poll 150ms 超时调用）。返回 true=状态变化需重画。
/// - 进度：pos_ms += tick（暂停冻结 m1223③）；
/// - 跟随翻页（m1223④）：follow 且当前行不在视窗 → scroll 移到该行页首。
fn tts_tick(rd: &mut Reader, height: u16) -> bool {
    const TICK: u64 = 150;
    let mut changed = false;
    // 进度推进（暂停冻结 m1223③）
    if let Some(t) = &mut rd.tts {
        if !t.paused {
            // m1279④：倍速下墙钟 t → 音频轴位置 t×speed（mpv --start 同轴）
            t.pos_ms += (TICK as f64 * t.speed) as u64;
            changed = true;
        }
    }
    // 152（m1425）：自动续播——切章 load 后等 prefetch 就绪起播（每 tick 重试，
    // 200 ticks=30s 上限兜底）；用户切走（cur≠目标章）即失效。
    if let Some((n, want)) = rd.tts_auto_next {
        if rd.cur != want {
            rd.tts_auto_next = None;
        } else if rd.tts.is_none() && !rd.loading {
            // 155：等待态推进 braille spinner 相位（bar 每帧取 loading_ticks）
            rd.loading_ticks = rd.loading_ticks.wrapping_add(1);
            match tts_start_segment(rd, 0, 0) {
                Ok(()) => {
                    rd.tts_auto_next = None;
                    rd.msg.clear();
                    changed = true;
                }
                Err(e) => {
                    // prefetch 已失败（tts_err 写入根因）或重试耗尽 → 放弃并提示
                    let prefetched_failed =
                        rd.tts_err.lock().ok().and_then(|g| g.clone()).is_some();
                    if prefetched_failed {
                        rd.tts_auto_next = None;
                        rd.msg = format!("TTS: {}", tts_err_zh(&e.to_string()));
                    } else if n == 0 {
                        // 155：超时（预取迟迟未完成）——占位文案无意义，给明确超时
                        rd.tts_auto_next = None;
                        rd.msg = "TTS 预取超时 · 按 t 重试".into();
                    } else {
                        rd.tts_auto_next = Some((n - 1, want));
                    }
                }
            }
        }
    }
    // 153（m1426）：mpv 自然退出=段播完——末段 dur=u64::MAX tick 永不触发，
    // 原「靠 mpv 退出续段」无监听=152 死代码根因；try_wait 收割到已退出即 finished。
    let mpv_done = rd
        .tts_child
        .as_mut()
        .is_some_and(|c| c.try_wait().ok().flatten().is_some());
    // 33c-ii：段尽→续下一段（mpv 退出或 tick 到时）
    let finished = mpv_done || rd.tts.as_ref().is_some_and(|t| t.pos_ms >= t.dur_ms);
    if finished && rd.tts.is_some() {
        let next = rd.tts.as_ref().map(|t| t.para + 1).unwrap_or(0);
        let total = rd.tts.as_ref().map(|t| t.total).unwrap_or(0);
        if next < total {
            // 139（m1425）：无轴段（省略号行）启动失败 → 逐段跳过，全败才停
            let mut n = next;
            while n < total {
                if tts_start_segment(rd, n, 0).is_ok() {
                    break;
                }
                n += 1;
            }
            if n >= total {
                kill_tts_child(rd);
                rd.tts = None;
            }
        } else if rd.cur + 1 < rd.chs.len() {
            // 152（m1425）：末段播完有下章 → 自动切下章，load+prefetch 就绪后
            // 由上方 tts_auto_next 重试起播段 0（连续听书）
            kill_tts_child(rd);
            rd.tts = None;
            rd.flip_anim = Some((rd.scroll, 1));
            rd.cur += 1;
            rd.scroll = 0;
            rd.cursor = 0;
            rd.paras.clear();
            rd.need_load = true;
            rd.tts_auto_next = Some((200, rd.cur));
        } else {
            kill_tts_child(rd);
            rd.tts = None;
        }
        return true;
    }
    // 跟随翻页：line 不在视窗 → 页首对齐（m1223④）
    if let Some(t) = &rd.tts {
        if t.follow {
            let view = rd.view_h(height) as usize;
            let line = t.line;
            let top = rd.scroll as usize;
            let bot = top + view;
            if line < top || line >= bot {
                // 页首=含该行的页（对齐 GUI 从页首播到页尾再翻页 m1223①）
                let page = line / view.max(1) * view.max(1);
                rd.scroll = page.min(rd.lines.len().saturating_sub(view)) as u16;
                changed = true;
            }
        }
    }
    changed
}

impl TtsPlay {
    /// 上栏后缀（与下栏状态栏对称位）：`▶ 01:23/05:00 段3/106`；暂停=`▷`（m1419 ncm-cli 同款）。
    fn title_suffix(&self) -> String {
        let icon = if self.paused { "▷" } else { "▶" };
        // 末段 dur=None→u64::MAX（mpv 播到尾），显示 ∞ 而非溢出乱值（m1393）
        let dur = if self.dur_ms == u64::MAX {
            "∞".to_string()
        } else {
            fmt_ms(self.dur_ms)
        };
        format!(
            "  {icon} {}/{dur} 段{}/{}",
            fmt_ms(self.pos_ms),
            self.para + 1,
            self.total
        )
    }
}

/// 163⑧：TTS 错误中文化——英文内部术语 → 中文根因 + 下一步动作。
fn tts_err_zh(e: &str) -> String {
    let l = e.to_lowercase();
    if l.contains("no axis") || l.contains("无轴") {
        "该段无音频轴，按 ( 跳过".into()
    } else if l.contains("timeout") || l.contains("超时") {
        "预取超时，按 t 重试".into()
    } else if l.contains("no_this_tone") || l.contains("101019") {
        "该音色无音频，按 [ 换音色".into()
    } else if l.contains("404") || l.contains("not found") || l.contains("不存在") {
        "音频不存在，换章重试".into()
    } else if l.contains("eof") || l.contains("解析") || l.contains("parse") {
        "上游响应异常，按 t 重试".into()
    } else {
        format!("{e}，按 t 重试")
    }
}

/// m1413：TTS bar 内容（**底框 status 进度位**显示——用户设计拍板：
/// 「栏设计直接给你看 └ 书名 ──…── ---- 123/256章 · 1/109行 ---- ┘」，
/// TTS bar 应如下栏 status 同款 dash 靠右嵌框线，非顶框）。
/// 播放中=进度 suffix(+toast)；TTS 类 toast（起播失败/倍速/音量）单独显示；
/// 非 TTS 态=None → status 走原章行进度。
fn tts_bar_content(rd: &Reader) -> Option<(String, String, bool)> {
    // 163⑪：两段式——(进度头, toast 段, 是否错误)。头=进度/spinner（默认色），
    // toast=信息绿/错误红；163⑯错误独立红。播放中进度与 dash 框分色。
    let toast = rd.msg.strip_prefix("TTS: ").unwrap_or(&rd.msg);
    let is_err = !toast.is_empty() && !(toast.starts_with("倍速") || toast.starts_with("音量"));
    let mark = if toast.is_empty() {
        ""
    } else if is_err {
        " ! "
    } else {
        " "
    };
    if let Some(t) = rd.tts.as_ref() {
        let tail = if toast.is_empty() {
            String::new()
        } else {
            format!(" ·{mark}{toast}")
        };
        Some((t.title_suffix(), tail, is_err))
    } else if rd.tts_auto_next.is_some() {
        // 155（m1427）：按 t 后预取等待态——braille spinner 动画（loading_ticks
        // 相位，tts_tick 推进）+ 文案；就绪自动起播。
        const SPIN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        Some((
            format!(
                "{} 预取音频中 · 就绪自动起播",
                SPIN[(rd.loading_ticks as usize) % SPIN.len()]
            ),
            String::new(),
            false,
        ))
    } else if rd.msg.starts_with("TTS") {
        Some((String::new(), format!("{mark}{toast}"), is_err))
    } else {
        None
    }
}

/// m1414：顶框右上角 TTS bar——用户拍板「move it at the right corner, and use
/// the same style characters」：status 同款 ASCII dash `---- … ----` 包围、
/// 靠右贴 ┐（距框线 2 空隙），超宽 marquee 滚动。avail=顶框可用宽（扣章名）。
fn tts_bar_line(rd: &Reader, avail: u16) -> Option<Line<'static>> {
    let (head, tail, is_err) = tts_bar_content(rd)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0) as u64;
    // 预算：body + 10（`---- ` 与 ` ----` 两组 dash4+空格1）+ 两端交接空格 2 = +12；
    // status 同款（fill与进度间、进度贴┘前各 1 空格，用户拍板「dash 和 box 的
    // 交接处…应该有一个空格」）。真机打点曾算 +8 致满格时 bw 超预算盖章名。
    // 143（m1418+m1421+m1423）：TTS bar 独立色——≠status 进度（黄）、≠框色
    // （default border/title=Cyan）、非亮橙；用户拍板固定 #A3BE8C（gruvbox 绿）。
    // 163⑪：进度头默认色（原整行绿无层级）；163⑯错误 toast 独立红 #CC3333。
    const GREEN: ratatui::style::Color = ratatui::style::Color::Rgb(0xA3, 0xBE, 0x8C);
    const ERR: ratatui::style::Color = ratatui::style::Color::Rgb(0xCC, 0x33, 0x33);
    let tail_w = Span::raw(tail.clone()).width() as u16;
    let h = marquee(&head, avail.saturating_sub(12 + tail_w).max(4), now_ms / 60);
    let mut spans = vec![Span::raw(" "), Span::styled("---- ", GREEN)];
    if !head.is_empty() {
        // 进度/spinner 头：默认色（无样式）
        spans.push(Span::raw(h));
    }
    if !tail.is_empty() {
        // toast：信息绿、错误红（163⑯）
        spans.push(Span::styled(tail, if is_err { ERR } else { GREEN }));
    }
    spans.push(Span::styled(" ----", GREEN));
    spans.push(Span::raw(" "));
    Some(Line::from(spans))
}

/// m1413：滚动窗口——文本显示宽 > avail 时按列循环滚动（offset=列相位，
/// 调用方用时间推移），否则原样返回。双份拼接 + " · " 间隔保证循环连续。
fn marquee(text: &str, avail: u16, offset: u64) -> String {
    let tw = Span::raw(text.to_string()).width();
    if tw == 0 || tw as u16 <= avail {
        return text.to_string();
    }
    let period = tw + 3; // " · " 间隔宽
    let off = (offset % period as u64) as usize;
    let full = format!("{text} · {text}");
    let mut out = String::new();
    let (mut skipped, mut acc) = (0usize, 0usize);
    for ch in full.chars() {
        let cw = Span::raw(ch.to_string()).width();
        if skipped + cw <= off {
            skipped += cw;
            continue;
        }
        if acc + cw > avail as usize {
            break;
        }
        out.push(ch);
        acc += cw;
    }
    out
}

/// TTS 预取槽：(speech 行, 音频目标 URL/本地, 真人/原书时长比 ratio)
type TtsSlot = (Option<String>, Option<String>, f64);

struct Reader {
    /// 12f：所属书 id（磁盘缓存分书目录用）
    book_id: String,
    title: String,
    chs: Vec<Chapter>,
    cur: usize,
    /// 当前章原文（宽度变化时 rewrap，免重新请求）
    raw: String,
    lines: Vec<Line<'static>>,
    scroll: u16,
    /// 134l-todo：目录视窗顶章索引（与 sel 解耦——滚轮平移内容、sel 钉屏行）
    toc_offset: u16,
    focus: Focus,
    /// 目录面板选中项
    sel: usize,
    zen: bool,
    need_load: bool,
    msg: String,
    /// 图片聚焦态（77）：放大查看的 url，None=正文
    img_focus: Option<String>,
    /// 图块行区间 (start, end, url)（wrap 时记录，供 i 键聚焦）
    imgs: Vec<(usize, usize, String)>,
    /// 段落列表（91，rebuild_paras 重建）
    paras: Vec<Para>,
    /// 段落光标（paras 索引，91）
    cursor: usize,
    /// 33b：TTS 播放态（None=未播放；音频 cursor 随它走）
    tts: Option<TtsPlay>,
    /// ?/h 帮助框（批C③）
    help_shown: bool,
    /// TUI 主题（84）：预设+覆盖已解析
    theme: crate::theme::ThemeColors,
    /// 帮助框滚动偏移（103F）
    help_scroll: u16,
    /// 正文/zen/help 内边距空格数（103 ui.gutter）
    gutter: u16,
    /// 滚动边缘区百分比（103 ui.scroll_edge）
    scroll_edge: u32,
    /// 页尾空行数（103 ui.tail_blank）
    tail_blank: u16,
    /// 132m⑧ 切章/冷启动加载中——顶框章题追加标记（旧帧先行，reload 覆盖）
    loading: bool,
    /// 132a⑧ 源文件/目录名——书名识别不到时底框回显它（用户拍板 show file name）
    src_file: String,
    /// 过渡动画帧数（103 ui.anim_frames，0=关）
    anim_frames: u16,
    /// m1110：TTS 音频缓存保留天数（0=不清理）
    audio_cache_days: u32,
    /// m1279④：TTS 音色（audio.tone）
    audio_tone: usize,
    /// 158：TTS 音色回退链（audio.tone_fallbacks）——主 tone 缺件（轴/音频）
    /// 时依次回退，与 audio 下载子命令同配置
    audio_tone_fallbacks: Vec<usize>,
    /// 158：本 Reader 内已验证可用的 tone（0=未知）——预取命中后记入，
    /// 后续章预取从它起步（省每章重试主 tone 的慢速降级请求）
    tts_tone_eff: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// 146：来源 crumb target（关键词/@shelf/…/@history）——目录焦点 ← 返回
    /// 时交 main 重放 resolve 重现来源 UI；None=命令行直开无上级
    src: Option<String>,
    /// 146：BackSource 已请求（apply_action 置位并退出 event_loop，run 尾读）
    back_requested: bool,
    /// m1279④：TTS 播放倍速（audio.speed；tick 推进 ×speed，音频轴同 mpv --start）
    audio_speed: f64,
    /// m1406⑥：音量 0..=100（9/0 调整，mpv --volume 启动参数保持）
    /// mpv 播放音量 0-100（≠ config `tts.volume`=Edge 合成语速 "+0%"，同名两义消歧改名）
    mpv_volume: u32,
    /// 跨上章后落章尾（103⑥，reload 完成后消费）
    pending_end: bool,
    /// 加载完成后强制全量重绘（107⑤：跨章帧状态行 cell 残留 → clear 重画）
    full_redraw: bool,
    /// 外部编辑器命令（87：e 挂起 TUI 只读打开当前章，run 启动时解析）
    editor: Option<String>,
    /// 切章预取缓存：item_id → 原始 HTML（111③ 提速：命中零网络，仅留 cur±3）
    chapter_cache: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    /// 33c-ii：TTS 槽（speech 行, 音频 URL）——reload 预取填充、TtsPlayFrom 消费
    tts_slot: std::sync::Arc<std::sync::Mutex<TtsSlot>>,
    /// m1289：预取失败根因（toast 显示，槽空时给出真凶）
    tts_err: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// 竞态防护：prefetch 代数，晚完成的旧章 spawn 不得覆盖新章槽（34章播成33章根因）
    tts_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 33c-ii：当前播放 mpv 子进程（暂停/续段/换章 kill）
    tts_child: Option<std::process::Child>,
    /// 151（m1425）：加载帧计数（⠹ spinner 动画相位，事件泵每 150ms ++）
    loading_ticks: u32,
    /// 152（m1425）：自动续播 (剩余重试 ticks, 目标章)——末段播完切下章后，
    /// load 完成且 prefetch 就绪时从段 0 起播；cur≠目标章（用户切走）自动失效。
    tts_auto_next: Option<(u32, usize)>,
    /// 132a 本地书源：Some=章文本所在本地目录（item_id=文件名），None=网络书
    local: Option<std::path::PathBuf>,
    /// 132a-2 epub：内存章源（item_id="1".."N" 下标），Some 时 reload 免目录免网络
    local_mem: Option<Vec<String>>,
    /// 112① 底框书名样式（ui.status_book_style 复合规格，启动解析一次）
    status_book_style: ratatui::style::Style,
    /// 112③ 水平翻页动画挂起：(旧 scroll, 方向±1)——PageFlip/跨章时记，loop 消费
    flip_anim: Option<(u16, i8)>,
    /// 27③ zen↔normal 挤出过渡挂起：(切换前整帧, 方向 1=进zen/-1=回normal)——
    /// ToggleZen 时经 sink 探针预捕旧帧，loop 消费走整帧水平滑移（翻页同款变速）
    zen_anim: Option<(ratatui::buffer::Buffer, i8)>,
}

/// 按键动作（由 on_key 判定，循环里执行）。
#[derive(Debug)] // 151：测试断言消息 {:?}
enum Action {
    Quit,
    /// 146：返回上级来源 UI（目录焦点 ←）；无 src=提示不退
    BackSource,
    PrevCh,
    NextCh,
    Scroll(i32),
    ToggleFocus,
    ToggleZen,
    /// 目录：跳到选中章
    GotoSel,
    /// 段落光标移动（91）：±1 段，端点钳制；图片段可停留
    CursorMove(i32),
    /// 33c：暂停/继续 TTS 播放（m1172 拍板 p；无播放=无操作）
    TtsToggle,
    /// 33c：从光标选段开始播放；播放中=打断并从新选段重播（m1172 拍板 t/正文Enter）
    TtsPlayFrom,
    /// m1403②：t 播放中=退出 TTS（再按 t 重新打开）
    TtsStop,
    /// m1406⑥：音频上/下一段（( ）；未播放=从光标段开播
    TtsSeek(i32),
    /// m1406⑥：倍速 ±0.25（[ ]）
    SpeedAdj(i32),
    /// m1406⑥：音量 ±5（9 0）
    VolAdj(i32),
    /// 145（m1418）：回到正在听的段所在页（r）——光标/阅读位置与 TTS 进度脱节时一键归位
    TtsGotoPage,
    /// 打开 ?/h 帮助框（批C③）
    Help,
    /// 关闭帮助框（批C③）
    CloseHelp,
    /// 帮助框滚动（103F 超屏）：±行
    HelpScroll(i16),
    /// 外部编辑器只读打开当前章（87）
    OpenEditor,
    /// 整页切换（91）：±1 页，光标段行相对偏移保持（左右平行/上下整屏）
    PageFlip(i32),
    /// 目录：焦点回到正文
    BackContent,
    /// 放大查看图片（77）
    FocusImg(String),
    /// 关闭图片聚焦
    CloseImg,
    /// 聚焦目录并定位当前章
    FocusToc,
    /// 目录选择移动
    SelMove(i32),
}

impl Reader {
    fn new(title: String, chs: Vec<Chapter>) -> Self {
        Reader {
            book_id: String::new(),
            title,
            chs,
            cur: 0,
            raw: String::new(),
            lines: Vec::new(),
            scroll: 0,
            toc_offset: 0,
            focus: Focus::Content,
            sel: 0,
            zen: false,
            need_load: false,
            msg: String::new(),
            img_focus: None,
            imgs: Vec::new(),
            paras: Vec::new(),
            cursor: 0,
            tts: None,
            editor: None,
            chapter_cache: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            tts_slot: std::sync::Arc::new(std::sync::Mutex::new((None, None, 1.0))),
            tts_err: std::sync::Arc::new(std::sync::Mutex::new(None)),
            tts_gen: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            tts_child: None,
            loading_ticks: 0,
            tts_auto_next: None,
            local: None,
            local_mem: None,
            status_book_style: ratatui::style::Style::default(),
            flip_anim: None,
            zen_anim: None,
            help_shown: false,
            theme: crate::theme::resolve("default", &crate::theme::ThemeOverride::default()),
            help_scroll: 0,
            gutter: 1,
            scroll_edge: 25,
            tail_blank: 1,
            loading: false,
            src_file: String::new(),
            anim_frames: 3,
            audio_cache_days: 30,
            audio_tone: 1,
            audio_tone_fallbacks: Vec::new(),
            tts_tone_eff: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            src: None,
            back_requested: false,
            audio_speed: 1.0,
            mpv_volume: 100,
            pending_end: false,
            full_redraw: false,
        }
    }

    /// 正文可用宽度：zen 全屏，普通模式扣掉目录面板与两侧边框。
    /// 正文视窗高（103④⑦）：与渲染区逐像素一致——翻页/滚动/光标跟随共用，
    /// 杜绝 view 散算（-2/-3/-4）与渲染差造成的页边界跳行。
    fn view_h(&self, screen: u16) -> u16 {
        if self.zen {
            // 框 2 + 上 1 + 下 1
            screen.saturating_sub(4).max(1)
        } else {
            // 框 2 + 顶留白 1 + 页尾 tail_blank（107⑨：状态行挪底框，
            // 原「状态 1 + 空行 1」让给正文，只留 1 行呼吸）
            screen.saturating_sub(3 + self.tail_blank).max(1)
        }
    }

    fn content_width(&self, total: u16) -> u16 {
        // 对称边距（103⑩⑬）：框线 2 + 左右各 gutter；normal 另扣目录栏 nav_w（含其框线）
        let pad = 2 + self.gutter * 2;
        if self.zen {
            total.saturating_sub(pad)
        } else {
            total.saturating_sub(nav_w(total) + pad)
        }
    }
}

/// `fq read` 入口：TTY 检查 → 目录/书名 → 恢复进度 → 进入 TUI 循环。
/// 启动模式应用（89）：ui.view_mode 默认视图（zen 启动）。
/// （112④ page_mode 已删：死配置，两模式行为 103步骤7 起完全一致）
fn apply_startup_modes(rd: &mut Reader, cfg: &Config) {
    rd.zen = cfg.ui_view_mode.eq_ignore_ascii_case("zen");
    rd.status_book_style = crate::util::parse_style_spec(&cfg.ui_status_book_style);
}

/// view 标题选择（103⑰）：详情首段可用且非纯数字 → 用详情；否则关键词 hint；再否则 book_id。
/// 搜索进 view 时详情接口偶发失败，hint 来自 search::pick 命中书名，避免框标题退化成数字串。
fn resolve_title(detail: Option<&str>, hint: Option<&str>, id: &str) -> String {
    let d = detail
        .map(|s| s.split('|').next().unwrap_or("").trim())
        .unwrap_or("");
    let usable = !d.is_empty() && !d.chars().all(|c| c.is_ascii_digit());
    if usable {
        return d.to_string();
    }
    let h = hint.map(str::trim).unwrap_or("");
    if !h.is_empty() {
        return h.to_string();
    }
    id.to_string()
}

/// 106 读方向：进度恢复。云端 item_id 定章（权威），同章沿用本地 scroll；
/// 云端无匹配/为空 → 回退本地 item_id+scroll。返回是否采用云端。
/// 134a：按 progress.source 恢复起始位置；返回=是否恢复成功（任一方命中）。
fn apply_progress_restore(
    rd: &mut Reader,
    cloud: Option<&str>,
    local: Option<&store::ReadPos>,
    source: &str,
) -> bool {
    // 134a（m265/m277）：source=progress.source——
    // auto=谁更靠前（领先=章序大）用谁；local=本地优先（仅本地缺失才落云端）；
    // cloud=云端优先（仅云端缺失才落本地）；同章用本地 scroll（更细）。
    let ci0 = cloud.and_then(|it| rd.chs.iter().position(|c| c.item_id == it));
    let li0 = local.and_then(|p| rd.chs.iter().position(|c| c.item_id == p.item_id));
    let pick_local_first = matches!(source, "local");
    let pick_cloud_first = matches!(source, "cloud");
    let (ci, li) = match source {
        // 强制模式：强制方定位成功时压制另一方（失败仍 fallback）
        _ if pick_local_first && li0.is_some() => (None, li0),
        _ if pick_cloud_first && ci0.is_some() => (ci0, None),
        _ => (ci0, li0),
    };
    let _ = pick_local_first; // 语义见上 match
    match (ci, li) {
        (Some(c), Some(l)) if l >= c => {
            // 本地领先或同章 → 本地（带 scroll）
            rd.cur = l;
            rd.scroll = local
                .map(|p| p.scroll.min(u16::MAX as usize) as u16)
                .unwrap_or(0);
            true
        }
        (Some(c), Some(_)) => {
            // 云端领先 → 云端（无章内 scroll）
            rd.cur = c;
            rd.scroll = 0;
            true
        }
        (Some(c), None) => {
            rd.cur = c;
            rd.scroll = 0;
            true
        }
        (None, Some(l)) => {
            rd.cur = l;
            rd.scroll = local
                .map(|p| p.scroll.min(u16::MAX as usize) as u16)
                .unwrap_or(0);
            true
        }
        (None, None) => false,
    }
}

/// 132a（m0401①②+m0413⑨）：本地书源阅读。
/// - 文件 txt → 父目录即书（章=父目录 txt；有 info.list 优先 info.list 章表）
/// - 目录含 info.list → 当书打开
/// - 普通目录 → navui 文件浏览（选中再递归）
/// - epub → read_book 解析进内存章源（132a-2）；进度本地不入 store
pub async fn run_local(path: &std::path::Path, range: Option<&str>, cfg: &Config) {
    if !std::io::stdout().is_terminal() {
        eprintln!("  {RED}err{RST} read 需要交互式终端");
        return;
    }
    let Some((dir, chs, title, start_item, mem)) = local_book(path, cfg) else {
        return;
    };
    // 161⑭：非法范围不再静默当「全部」——显式报错（空 range 视为未指定）
    let r = match range.filter(|s| !s.trim().is_empty()) {
        Some(s) => match ChapterRange::parse(s) {
            Some(r) => Some(r),
            None => {
                eprintln!("  {RED}err{RST} 范围非法: {s}");
                return;
            }
        },
        None => None,
    };
    let chs: Vec<Chapter> = util::filter_by_range(&chs, r.as_ref())
        .into_iter()
        .cloned()
        .collect();
    if chs.is_empty() {
        crate::util::tui_session_release(); // 132l：先还终端，错误打在主屏
        eprintln!("  {RED}err{RST} 空范围");
        return;
    }
    let start = chs
        .iter()
        .position(|c| c.item_id == start_item)
        .unwrap_or(0);
    let mut rd = Reader::new(title, chs);
    rd.local = dir;
    rd.local_mem = mem;
    // 132a⑧：源名兜底（书目录/单文件/epub 文件名），书名识别不到时底框回显
    rd.src_file = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    apply_startup_modes(&mut rd, cfg);
    rd.theme = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
    rd.gutter = cfg.ui_gutter.min(4) as u16;
    rd.scroll_edge = cfg.ui_scroll_edge.clamp(5, 45);
    rd.tail_blank = cfg.ui_tail_blank.min(4) as u16;
    rd.anim_frames = cfg.ui_anim_frames.min(12) as u16;
    rd.audio_cache_days = cfg.audio_cache_days;
    rd.audio_tone = cfg.audio_tone;
    rd.audio_tone_fallbacks = cfg.audio_tone_fallbacks.clone();
    rd.audio_speed = cfg.audio_speed;
    rd.editor = resolve_editor(cfg);
    rd.cur = start;
    rd.sel = start;
    rd.need_load = true;
    let api = Client::from_config(cfg, false);
    if let Err(e) = event_loop(&mut rd, &api).await {
        eprintln!("  {RED}err{RST} {e}");
    }
}

/// 本地路径 → (章文件所在目录, 章列表, 书名, 起始 item_id)。
/// 普通目录进文件浏览循环（选中递归本函数）；Cancel/非终端 → None。
/// 本地书源解析结果：(章文件目录, 章列表, 书名, 起始 item, epub 内存章源)
type LocalBook = (
    Option<std::path::PathBuf>,
    Vec<Chapter>,
    String,
    String,
    Option<Vec<String>>,
);

fn local_book(path: &std::path::Path, cfg: &Config) -> Option<LocalBook> {
    if path.is_dir() {
        // 书目录（info.list）优先——Finder .app 语义（m0401②）
        if let Ok((_, book_title, _fmt, chs0)) = crate::download::read_info_list(path) {
            let chs: Vec<Chapter> = chs0
                .iter()
                .map(|(i, t, f)| Chapter {
                    index: *i,
                    item_id: f.clone(),
                    title: t.clone(),
                })
                .collect();
            let start = chs0.first().map(|c| c.2.clone()).unwrap_or_default();
            let mut title = book_title;
            if title.is_empty() {
                title = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
            return Some((Some(path.to_path_buf()), chs, title, start, None));
        }
        // 普通目录 → 文件浏览
        if !crate::workflow::navui::available() {
            eprintln!("  {RED}err{RST} 目录浏览需要交互式终端");
            return None;
        }
        let th = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
        let ft = crate::workflow::filetree::FileTree::new(path.to_path_buf());
        return match crate::workflow::navui::run(&ft, &[], &th) {
            Some(crate::workflow::navui::Item::Leaf { value, .. }) => {
                local_book(std::path::Path::new(&value), cfg)
            }
            _ => None, // Cancel / 错误
        };
    }
    if !path.is_file() {
        eprintln!("  {RED}err{RST} 路径不存在 {}", path.display());
        return None;
    }
    let ext = crate::workflow::filetree::ext_of(path);
    match ext.as_str() {
        "txt" => {
            let file_name = path.file_name()?.to_string_lossy().into_owned();
            let parent = path.parent()?;
            // 父目录是书（m0413⑨）：info.list 章表优先，否则父目录全部 txt 排序
            if let Ok((_, book_title, _fmt, chs0)) = crate::download::read_info_list(parent) {
                let chs: Vec<Chapter> = chs0
                    .iter()
                    .map(|(i, t, f)| Chapter {
                        index: *i,
                        item_id: f.clone(),
                        title: t.clone(),
                    })
                    .collect();
                let start = chs0
                    .iter()
                    .find(|c| c.2 == file_name)
                    .map(|c| c.2.clone())
                    .unwrap_or_else(|| file_name.clone());
                let mut title = book_title;
                if title.is_empty() {
                    title = parent
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                }
                return Some((Some(parent.to_path_buf()), chs, title, start, None));
            }
            let mut names: Vec<String> = std::fs::read_dir(parent)
                .ok()?
                .flatten()
                .filter(|e| crate::workflow::filetree::ext_of(&e.path()) == "txt")
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            let chs: Vec<Chapter> = names
                .iter()
                .enumerate()
                .map(|(i, n)| Chapter {
                    index: i + 1,
                    item_id: n.clone(),
                    title: n.trim_end_matches(".txt").to_string(),
                })
                .collect();
            let title = parent
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            Some((Some(parent.to_path_buf()), chs, title, file_name, None))
        }
        "epub" => match crate::epub::read_book(path) {
            // 132a-2：zip+OPF/nav 解析 → 内存章源（免解压、免网络）
            Ok(bk) => {
                let mem: Vec<String> = bk.chapters.iter().map(|(_, b)| b.clone()).collect();
                let chs: Vec<Chapter> = bk
                    .chapters
                    .iter()
                    .enumerate()
                    .map(|(i, (t, _))| Chapter {
                        index: i + 1,
                        item_id: (i + 1).to_string(),
                        title: t.clone(),
                    })
                    .collect();
                let title = if bk.title.is_empty() {
                    path.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    bk.title
                };
                Some((None, chs, title, "1".into(), Some(mem)))
            }
            Err(e) => {
                crate::util::tui_session_release(); // 132l：先还终端，错误打在主屏
                eprintln!("  {RED}err{RST} epub 解析失败：{e}");
                None
            }
        },
        _ => {
            crate::util::tui_session_release(); // 132l：先还终端，错误打在主屏
            eprintln!("  {RED}err{RST} 不支持的文件类型 {ext}（支持 txt/epub）");
            None
        }
    }
}

/// 146：read 退出形态——Quit=正常退出（回 shell）；Back=返回上级（main 重放
/// 原始 target 重现 search/navui 来源 UI）。
pub enum ReadExit {
    Quit,
    Back,
}

pub async fn run(
    book_id: &str,
    range: Option<&str>,
    cfg: &Config,
    title_hint: Option<&str>,
    src: Option<String>,
) -> ReadExit {
    if !std::io::stdout().is_terminal() {
        eprintln!("  {RED}err{RST} read 需要交互式终端；可先 download 下载后用其他工具阅读");
        return ReadExit::Quit;
    }
    let api = Client::from_config(cfg, false);
    // 132l：navui 交接的会话仍在 alt screen——给「获取目录…」过渡反馈
    // （progress 被 TUI_ACTIVE 静默），reader 首帧整屏覆盖，无主屏闪现。
    // 27②：不写底行（help 行被 2K 清掉=吃行）——写在预览末行
    // （无 help=预览最后一行内容位、有 help=右框底边，均不占正文行），
    // x=右栏起点，\x1b[K 只清右半行（左框边保）。
    if crate::util::tui_session_held() {
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let x = nav_w(w).saturating_add(2);
        let y = h.saturating_sub(1).max(1);
        eprint!("\x1b[{y};{x}H\x1b[2m  获取目录…\x1b[0m\x1b[K");
        use std::io::Write;
        let _ = std::io::stderr().flush();
    }
    util::progress("获取目录");
    let all = match api.fetch_catalog(book_id).await {
        Ok(c) => c,
        Err(e) => {
            crate::util::tui_session_release(); // 132l：先还终端，错误打在主屏
            util::clear_progress();
            eprintln!("  {RED}err{RST} {}", e);
            return ReadExit::Quit;
        }
    };
    util::clear_progress();
    // 161⑭：非法范围显式报错（同 run_local）
    let r = match range.filter(|s| !s.trim().is_empty()) {
        Some(s) => match ChapterRange::parse(s) {
            Some(r) => Some(r),
            None => {
                crate::util::tui_session_release();
                eprintln!("  {RED}err{RST} 范围非法: {s}");
                return ReadExit::Quit;
            }
        },
        None => None,
    };
    let chs: Vec<Chapter> = util::filter_by_range(&all, r.as_ref())
        .into_iter()
        .cloned()
        .collect();
    if chs.is_empty() {
        crate::util::tui_session_release(); // 132l：先还终端，错误打在主屏
        eprintln!("  {RED}err{RST} 空范围");
        return ReadExit::Quit;
    }
    let title = resolve_title(
        api.fetch_detail(book_id).await.ok().as_deref(),
        title_hint,
        book_id,
    );
    let mut rd = Reader::new(title, chs);
    rd.book_id = book_id.to_string(); // 12f：磁盘缓存分书上下文
    rd.src = src; // 146：来源 crumb（main 重放用）
    apply_startup_modes(&mut rd, cfg);
    rd.theme = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
    rd.gutter = cfg.ui_gutter.min(4) as u16;
    rd.scroll_edge = cfg.ui_scroll_edge.clamp(5, 45);
    rd.tail_blank = cfg.ui_tail_blank.min(4) as u16;
    rd.anim_frames = cfg.ui_anim_frames.min(12) as u16;
    rd.audio_cache_days = cfg.audio_cache_days;
    rd.audio_tone = cfg.audio_tone;
    rd.audio_tone_fallbacks = cfg.audio_tone_fallbacks.clone();
    rd.audio_speed = cfg.audio_speed;
    rd.editor = resolve_editor(cfg);
    // 106 读方向：云端进度优先（item_id 定章权威），失败/未登录静默回退本地
    let local = store::read_get(book_id);
    let cloud = crate::workflow::account::cloud_read_progress(book_id)
        .await
        .map(|(item, _)| item);
    apply_progress_restore(
        &mut rd,
        cloud.as_deref(),
        local.as_ref(),
        &cfg.progress_source,
    );
    rd.sel = rd.cur;
    rd.need_load = true;
    if let Err(e) = event_loop(&mut rd, &api).await {
        eprintln!("  {RED}err{RST} {}", e);
        return ReadExit::Quit;
    }
    let pos = ReadPos {
        item_id: rd
            .chs
            .get(rd.cur)
            .map(|c| c.item_id.clone())
            .unwrap_or_default(),
        scroll: rd.scroll as usize,
    };
    // 106 写方向（113 端点）：退出时上报云端；未登录/失败静默（pos 随后 move 进 read_save）
    crate::workflow::account::report_cloud_progress(book_id, &pos.item_id, rd.cur).await;
    let _ = store::read_save(book_id, pos);
    // 161①：退出路径（q/BackSource/事件循环 Err）统一停 mpv，防孤儿播到段尾
    kill_tts_child(&mut rd);
    // 161⑯：动画期暂存键不得泄漏给下一个 UI（navui 直接消费=跨 UI 串键）
    while crate::util::take_pending_event().is_some() {}
    // 146：BackSource 请求（目录焦点 ←）→ 返回上级；否则正常退出
    if rd.back_requested {
        ReadExit::Back
    } else {
        ReadExit::Quit
    }
}

/// 终端 setup → 事件循环 → teardown（进度由调用方保存）。
async fn event_loop(rd: &mut Reader, api: &Client) -> Result<(), String> {
    // 132l：acquire=复用 navui 交接的会话（无则新建 raw+alt+静默）；结束统一 release。
    // 133c：acquire 前判断是否 navui 交接（会话已持有）——交接冷启动 reader
    // 首帧 diff 只输出非空 cell，navui 旧帧残留=混叠崩坏 → 首帧前 clear。
    let handoff = crate::util::tui_session_held();
    crate::util::tui_session_acquire()?;
    let mut out = std::io::stdout();
    let res = loop_with(rd, api, &mut out, handoff).await;
    crate::util::tui_session_release();
    res
}

// 134k：scroll_animateable/scroll_lerp/input_pending/frame_sleep 已抽 util（共享 navui）

// 翻页/滚动过渡帧循环（103⑮，克制）：anim_frames 帧 × 16ms，末帧落 new；
// 超过 2 屏的大跳（切章、G 等）直接单帧；anim_frames ≤1 由调用方跳过。
// 121（m0164）帧同步输出（DCS ?2026 synchronized output）：终端收完整帧
// 一次应用——消除 ratatui 行序 diff 造成的逐行刷新撕裂；不支持的终端忽略该序列。
// 132m④⑦：深度计数+Begin/End 已抽 util（util::sync_begin → SyncGuard，Drop=End）——
// RAII 防 `?` 提前 return 跳过 End 卡深度；navui 共用。

/// 122① 整屏帧：draw（目录+框+正文一帧画完）包进同步输出对——原子显示。
fn draw_frame(
    term: &mut Terminal<CrosstermBackend<&mut Stdout>>,
    rd: &mut Reader,
) -> Result<(), String> {
    let _sg = crate::util::sync_begin();
    term.draw(|f| draw(f, rd)).map_err(|e| e.to_string())?;
    drop(_sg);
    Ok(())
}

/// 翻页/滚动过渡（103⑮/122② 共享件已抽 util）：帧循环见 animate_scroll。
fn animate_scroll(
    term: &mut Terminal<CrosstermBackend<&mut Stdout>>,
    rd: &mut Reader,
    old: u16,
    new: u16,
    height: u16,
    force: bool,
) -> Result<(), String> {
    let view = rd.view_h(height) as usize;
    if !force && !crate::util::scroll_animateable(old as u64, new as u64, view) {
        return draw_frame(term, rd);
    }
    let frames = rd.anim_frames.max(2);
    for k in 1..frames {
        let frame_start = std::time::Instant::now();
        rd.scroll =
            crate::util::scroll_lerp_ease(old as u64, new as u64, k as u32, frames as u32) as u16;
        draw_frame(term, rd)?;
        crate::util::frame_sleep(frame_start);
        if crate::util::input_pending() {
            break; // 130：有键排队——中断让位，末帧落 new
        }
    }
    rd.scroll = new;
    let _sg = crate::util::sync_begin();
    term.draw(|f| draw(f, rd)).map_err(|e| e.to_string())?;
    drop(_sg);
    Ok(())
}

/// 112③ 正文段（Paragraph）区域——与 draw_zen/draw_content 同几何：
/// zen=全屏框内 body；normal=右栏 para_area（含呼吸行与 tail_blank 收缩）。
fn content_rect(area: Rect, rd: &Reader) -> Rect {
    if rd.zen {
        let block = Block::default().borders(Borders::ALL);
        let inner = block.inner(area);
        Rect {
            x: inner.x.saturating_add(rd.gutter),
            y: inner.y.saturating_add(1),
            width: inner.width.saturating_sub(rd.gutter * 2),
            height: inner.height.saturating_sub(2).max(1),
        }
    } else {
        let (_, area) = crate::workflow::panel::split_h(area); // 134e：共享两栏几何
        let mut inner = area;
        inner.x += 1 + rd.gutter;
        inner.y += 1;
        inner.width = inner.width.saturating_sub(2 + rd.gutter * 2);
        inner.height = inner.height.saturating_sub(2);
        let mut para = inner;
        para.y = inner.y + 1;
        para.height = inner.height.saturating_sub(1).max(1);
        para.height = para.height.saturating_sub(rd.tail_blank).max(1);
        para
    }
}

/// 112③ 水平翻页过渡：内容段旧页移出+新页滑入，框/目录/状态行按新页静止。
/// dir>0 右翻（下一页自右入）；dir<0 左翻（上一页自左入）。16ms/帧，末帧落 new。
/// 128（m0259 变速宽幅）ease-out cubic：起步大步体感快、尾段平滑收敛（少帧也自然）。
/// k∈[1,frames) 中间帧序号；返回列偏移 [0, w-1]。
fn flip_off(w: u16, k: u16, frames: u16) -> u16 {
    let t = k as f32 / frames as f32;
    let u = 1.0 - t;
    let eased = 1.0 - u * u * u; // 128 ease-out cubic（m0259 变速：起步大步、尾段平滑）
    ((w as f32 * eased) as u16).min(w.saturating_sub(1))
}

fn animate_page_flip(
    term: &mut Terminal<CrosstermBackend<&mut Stdout>>,
    rd: &mut Reader,
    old: u16,
    new: u16,
    dir: i8,
) -> Result<(), String> {
    let (tw, th) = crossterm::terminal::size().map_err(|e| e.to_string())?;
    let rect = content_rect(Rect::new(0, 0, tw, th), rd);
    let w = rect.width;
    let frames = rd.anim_frames.max(2);
    if w == 0 {
        rd.scroll = new;
        term.draw(|f| draw(f, rd)).map_err(|e| e.to_string())?;
        return Ok(());
    }
    // 128：预渲染两页整帧（一次性；sink 上画不产生终端输出）——
    // 后续每帧只做「整帧 clone_from 底 + rect 列合成」，
    // 省掉旧实现每帧 draw() 全算（layout/wrap/目录高亮）与重复建快照 ×2。
    let mut probe: Terminal<CrosstermBackend<std::io::Sink>> =
        Terminal::new(CrosstermBackend::new(std::io::sink())).map_err(|e| e.to_string())?;
    rd.scroll = new;
    let mut full_new = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 0, 0));
    probe
        .draw(|f| {
            draw(f, rd);
            full_new = f.buffer_mut().clone();
        })
        .map_err(|e| e.to_string())?;
    rd.scroll = old;
    let mut full_old = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 0, 0));
    probe
        .draw(|f| {
            draw(f, rd);
            full_old = f.buffer_mut().clone();
        })
        .map_err(|e| e.to_string())?;
    rd.scroll = new;
    // 静态底（新页整帧）+ 两页 rect 快照（相对索引）
    let snap_rect = |b: &ratatui::buffer::Buffer| -> Vec<ratatui::buffer::Cell> {
        let mut v = Vec::with_capacity((w as usize) * rect.height as usize);
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                v.push(b[(x, y)].clone());
            }
        }
        v
    };
    let snap_new = snap_rect(&full_new);
    let snap_old = snap_rect(&full_old);
    let idx = |r: u16, y: u16| (y - rect.y) as usize * w as usize + r as usize;
    for k in 1..frames {
        let frame_start = std::time::Instant::now();
        let off = flip_off(w, k, frames);
        let _sg = crate::util::sync_begin();
        term.draw(|f| {
            // 128 层级①数据层：底帧一次 clone_from（静态区与上帧一致 → diff 零输出）
            let buf = f.buffer_mut();
            buf.content.clone_from(&full_new.content);
            // 层级②合成层：仅 rect 列合成写入（免每帧建快照）
            for y in rect.y..rect.bottom() {
                for x in rect.x..rect.right() {
                    let rel = x - rect.x;
                    let src_cell = if dir >= 0 {
                        if rel + off < w {
                            &snap_old[idx(rel + off, y)]
                        } else {
                            &snap_new[idx(rel + off - w, y)]
                        }
                    } else if rel < off {
                        &snap_new[idx(rel + w - off, y)]
                    } else {
                        &snap_old[idx(rel - off, y)]
                    };
                    buf[(x, y)].clone_from(src_cell);
                }
            }
        })
        .map_err(|e| e.to_string())?;
        drop(_sg);
        crate::util::frame_sleep(frame_start);
        if crate::util::input_pending() {
            break; // 130：有键排队——中断让位，末帧落 new
        }
    }
    rd.scroll = new;
    let _sg = crate::util::sync_begin();
    term.draw(|f| draw(f, rd)).map_err(|e| e.to_string())?;
    drop(_sg);
    Ok(())
}

/// 27③ zen↔normal 挤出过渡：整帧水平滑移——进 zen 旧 normal 帧左移出、
/// zen 帧自右滑入（正文向目录侧推、目录挤出）；回 normal 反向。16ms/帧，
/// ease-out cubic 变速与翻页同款（flip_off）。帧尺寸与当前终端不符（切换中
/// resize）→ 直接落终帧，保证兼容。
fn animate_zen(
    term: &mut Terminal<CrosstermBackend<&mut Stdout>>,
    rd: &mut Reader,
    old_buf: ratatui::buffer::Buffer,
    dir: i8,
) -> Result<(), String> {
    let (tw, th) = crossterm::terminal::size().map_err(|e| e.to_string())?;
    let rect = Rect::new(0, 0, tw, th);
    // 终帧（rd 已是切换后状态）
    let mut probe: Terminal<CrosstermBackend<std::io::Sink>> =
        Terminal::new(CrosstermBackend::new(std::io::sink())).map_err(|e| e.to_string())?;
    let mut full_new = ratatui::buffer::Buffer::empty(rect);
    probe
        .draw(|f| {
            draw(f, rd);
            full_new = f.buffer_mut().clone();
        })
        .map_err(|e| e.to_string())?;
    // 旧帧尺寸与当前不符（切换间隙 resize）→ 兼容路径：直接落终帧
    if old_buf.area != rect || full_new.area != rect {
        let _sg = crate::util::sync_begin();
        term.draw(|f| draw(f, rd)).map_err(|e| e.to_string())?;
        drop(_sg);
        return Ok(());
    }
    let frames = rd.anim_frames.max(2);
    let w = tw;
    for k in 1..frames {
        let frame_start = std::time::Instant::now();
        let off = flip_off(w, k, frames);
        let _sg = crate::util::sync_begin();
        term.draw(|f| {
            let buf = f.buffer_mut();
            buf.content.clone_from(&full_new.content);
            for y in 0..th {
                for x in 0..tw {
                    let src = if dir >= 0 {
                        // 进 zen：旧帧左移出、新帧自右入（翻页 dir>=0 同款）
                        if x + off < w {
                            &old_buf[(x + off, y)]
                        } else {
                            &full_new[(x + off - w, y)]
                        }
                    } else if x < off {
                        // 回 normal：新帧自左入、旧帧右移出（翻页 dir<0 同款）
                        &full_new[(x + w - off, y)]
                    } else {
                        &old_buf[(x - off, y)]
                    };
                    buf[(x, y)].clone_from(src);
                }
            }
        })
        .map_err(|e| e.to_string())?;
        drop(_sg);
        crate::util::frame_sleep(frame_start);
        if crate::util::input_pending() {
            break; // 130：有键排队——中断让位，末帧落终态
        }
    }
    let _sg = crate::util::sync_begin();
    term.draw(|f| draw(f, rd)).map_err(|e| e.to_string())?;
    drop(_sg);
    Ok(())
}

/// 同步事件循环：draw → 取事件 → 处理；切章时 block_in_place 加载正文。
async fn loop_with(
    rd: &mut Reader,
    api: &Client,
    out: &mut Stdout,
    handoff: bool,
) -> Result<(), String> {
    // 133c：交接一次性清屏标记（只首轮 need_load；切章保留旧帧+loading=132m⑧）
    let mut do_clear = handoff;
    {
        use std::io::Write;
        let _ = out.flush();
    }
    let mut term = Terminal::new(CrosstermBackend::new(&mut *out)).map_err(|e| e.to_string())?;
    let mut width: u16 = term.size().map(|s| s.width).unwrap_or(80);
    let mut height: u16 = term.size().map(|s| s.height).unwrap_or(24);
    let mut shown: u16 = rd.scroll; // 上次绘制的窗口起点（103⑮ 过渡动画基准）
    let mut gesture = crate::util::GestureAxis::default(); // 134l 拖动方向检测
    let mut h_acc: i32 = 0; // 134l 横滑累计（过半屏宽=翻一页）
    let mut backlog: std::collections::VecDeque<Event> = std::collections::VecDeque::new(); // 134q 合并挤出的异型事件（保序）
    loop {
        if rd.need_load {
            // 124：正文未就绪先画骨架帧（目录+框+底框已就绪、正文区空）——
            // 冷启动 reload 同步下载正文可能数秒~数十秒，避免 alt screen 后
            // 长时间零输出（用户现场：底行空白/卡帧「尤其当冷启动时」）。
            // 132m⑧：loading 标记先亮——无条件先画一帧（冷启动=空正文骨架、
            // 切章=旧正文+顶框「加载中」，取代旧帧静默停留）。
            rd.loading = true;
            if do_clear {
                // 133c：交接首轮——clear 与骨架帧包同一同步段（原子：清 navui 残留+骨架一次显示）
                do_clear = false;
                let _cg = crate::util::sync_begin();
                let _ = term.clear();
                draw_frame(&mut term, rd)?; // 内层 sync 深度合并
                drop(_cg);
            } else {
                draw_frame(&mut term, rd)?;
            }
            // 151（m1425）：加载不卡死——本地源快路径原样；网络段独立 future
            // 与事件泵并发（150ms 一次：安全键+⠹ 重绘），直到内容到达/失败。
            if rd.local.is_some() || rd.local_mem.is_some() {
                reload(rd, api, width).await?;
            } else {
                let cache = rd.chapter_cache.clone();
                let book = rd.book_id.clone();
                let item = rd.chs[rd.cur].item_id.clone();
                let api2 = api.clone();
                let mut fut = std::pin::pin!(fetch_chapter_html(&api2, &book, &item, &cache));
                let res = loop {
                    tokio::select! {
                        r = &mut fut => break r,
                        _ = tokio::time::sleep(std::time::Duration::from_millis(150)) => {
                            rd.loading_ticks = rd.loading_ticks.wrapping_add(1);
                            if loading_pump(rd, height)? {
                                rd.loading = false;
                                rd.need_load = false;
                                return Ok(()); // 加载中 q 退出（loop_with 正常路径）
                            }
                            draw_frame(&mut term, rd)?;
                        }
                    }
                };
                kill_tts_child(rd);
                rd.tts = None;
                prefetch_neighbors(rd, api);
                apply_chapter_res(rd, api, width, res);
            }
            rd.loading = false;
            rd.need_load = false;
            settle_pending(rd, height);
            // 107⑤：内容整章替换 → 强制全量重绘，清掉跨章前状态行残影
            rd.full_redraw = true;
        }
        // 107⑤ 全量重绘先 clear；122① clear 与本帧包进同一同步输出段——
        // 目录+框+正文整屏原子显示，消除切章清屏闪烁（切章=目录高亮也变的整屏帧）。
        let full = std::mem::take(&mut rd.full_redraw);
        let _full_sg = if full {
            let g = crate::util::sync_begin();
            term.clear().map_err(|e| e.to_string())?;
            Some(g)
        } else {
            None
        };
        // 134l-todo：每次渲染前目录视窗兜底（SelMove/点击/GotoSel 后的 offset 同步）
        sync_toc_offset(rd, rd.view_h(height) as usize);
        // 27③ zen↔normal 挤出过渡（整帧水平滑移，翻页同款 ease-out 变速）
        if let Some((old_buf, zdir)) = rd.zen_anim.take() {
            animate_zen(&mut term, rd, old_buf, zdir)?;
        // 112③ 翻页/跨章 → 水平过渡（旧页移出+新页滑入）；滚动 → 103⑮ 垂直小步
        } else if let Some((old, dir)) = rd.flip_anim.take() {
            if rd.anim_frames > 1 && old != rd.scroll {
                animate_page_flip(&mut term, rd, old, rd.scroll, dir)?;
            } else {
                draw_frame(&mut term, rd)?;
            }
        } else if rd.scroll != shown && rd.anim_frames > 1 {
            animate_scroll(&mut term, rd, shown, rd.scroll, height, false)?;
        } else {
            draw_frame(&mut term, rd)?;
        }
        drop(_full_sg);
        shown = rd.scroll;
        let ev = match crate::util::take_pending_event().or_else(|| backlog.pop_front()) {
            Some(e) => e,
            None => {
                // 33b-vi：TTS 播放中——poll 150ms 超时走 tts_tick（进度/跟随翻页），
                // 未播放保持原阻塞 read（无空转）。m1413：TTS 错误 toast 态也
                // 周期重绘（marquee 滚动需要帧驱动；tts_tick 无 TTS 时为无害空转）。
                // 161②：auto_next 等待期 tts=None、msg 已被切章 clear——补条件防阻塞挂死
                if rd.tts.is_some() || rd.msg.starts_with("TTS") || rd.tts_auto_next.is_some() {
                    if event::poll(std::time::Duration::from_millis(150))
                        .map_err(|e| e.to_string())?
                    {
                        event::read().map_err(|e| e.to_string())?
                    } else {
                        tts_tick(rd, height);
                        continue; // 回 loop 顶：scroll 变化走 animate_scroll，未变也无害（draw 幂等）
                    }
                } else {
                    let e0 = event::read().map_err(|e| e.to_string())?;
                    // 134q：同批滚轮合并——正文焦点连续滚轮事件 drain 累计，一次
                    // scroll+draw（原逐事件处理 14ms/个 > 事件 3ms 到达 = 队列积压 2s+，
                    // 用户感知「卡」）。异型事件入 backlog 保序（在被吸滚轮之后）。
                    let scroll_dir = |e: &Event| match e {
                        Event::Mouse(m) => match m.kind {
                            crossterm::event::MouseEventKind::ScrollUp => Some(-3),
                            crossterm::event::MouseEventKind::ScrollDown => Some(3),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(d) = scroll_dir(&e0) {
                        if rd.focus == Focus::Content && !rd.help_shown {
                            let mut acc = d;
                            while event::poll(std::time::Duration::ZERO).unwrap_or(false) {
                                let e = event::read().map_err(|e| e.to_string())?;
                                let d2 = scroll_dir(&e);
                                match d2 {
                                    Some(dd) => acc += dd,
                                    None => {
                                        backlog.push_back(e);
                                        break;
                                    }
                                }
                            }
                            scroll_by_clamp(rd, acc, height);
                            // 149（m1424）：触摸/滚轮滚动后光标跟随视窗（原 134o 钉住）
                            sync_cursor_from_view(rd, height);
                            match backlog.pop_front() {
                                Some(e2) => e2,
                                None => continue,
                            }
                        } else {
                            e0
                        }
                    } else {
                        e0
                    }
                } // 33b：未播放 else 块闭合
            }
        };
        match ev {
            Event::Resize(w, h) => {
                width = w;
                height = h;
                rewrap(rd, rd.content_width(w));
                // 161⑤：行数变少 clamp scroll 防整屏空白+整帧重绘（同 zen 107④）
                let max = rd.lines.len().saturating_sub(rd.view_h(h) as usize);
                rd.scroll = (rd.scroll as usize).min(max) as u16;
                rd.full_redraw = true;
            }
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                let act = on_key(k.code, rd, height);
                if matches!(act, Action::OpenEditor) {
                    open_editor(rd)?;
                    continue;
                }
                if apply_action(act, rd, height) {
                    return Ok(());
                }
            }
            // 134i：鼠标/触摸；134l：滚轮直滚内容、拖动手势竖=平移/横=翻页
            Event::Mouse(m) => {
                use crossterm::event::{MouseButton, MouseEventKind};
                let nav = nav_w(width);
                // 148（m1422）：目录面板 split_h 铺满全高（不截高），内容行=height-2
                // （框内全高）。原 view_h-2 是正文视窗口径（多扣顶留白+尾白 4 行），
                // 致底部数行 tap 命中不到（「无法触摸到当前显示内容的最后几个章节」）。
                let toc_rows = height.saturating_sub(2) as usize;
                let toc_top = rd.toc_offset as usize; // 134l-todo：点击行→章按独立视窗
                                                      // 拖动手势：Down 锚定、Drag 出量、Up 复位
                                                      // 12b：三段式（GUI reader）——Down 只锚定不动作；tap 判定挪到 Up
                                                      //（原 Down 即翻页=想滚动先跳页/动画被打断/难控制的根因）
                if let MouseEventKind::Down(MouseButton::Left) = m.kind {
                    gesture.begin(m.column, m.row);
                    h_acc = 0;
                    continue;
                }
                if let MouseEventKind::Up(MouseButton::Left) = m.kind {
                    let tap = gesture.tap_point(m.column, m.row);
                    gesture.reset();
                    h_acc = 0;
                    let Some((ox, oy)) = tap else { continue }; // 拖动：feed 已处理
                                                                // 合成 Down（按起点坐标）复用原象限逻辑（目录/正文/zen）
                    let synth = crossterm::event::MouseEvent {
                        kind: MouseEventKind::Down(MouseButton::Left),
                        column: ox,
                        row: oy,
                        modifiers: m.modifiers,
                    };
                    if dispatch_mouse(&synth, rd, height, width, nav, toc_top, toc_rows) {
                        return Ok(());
                    }
                    continue;
                }
                if matches!(m.kind, MouseEventKind::Up(_)) {
                    gesture.reset();
                    h_acc = 0;
                    continue;
                }
                if let MouseEventKind::Drag(MouseButton::Left) = m.kind {
                    match gesture.feed(m.column, m.row) {
                        // 竖滑=内容平移（手指下拖 d>0=看上方 → scroll 上移）
                        Some((crate::util::GestureAxisKind::V, d)) => {
                            // 134o：竖滑=纯视窗移动不跨章；149（m1424）光标跟随视窗
                            if rd.help_shown {
                                apply_action(Action::HelpScroll(-d as i16), rd, height);
                            } else if rd.focus == Focus::Nav {
                                // 134l-todo：目录手势=内容平移（同滚轮），sel 钉屏行
                                toc_scroll(rd, -d, rd.view_h(height) as usize);
                            } else {
                                scroll_by_clamp(rd, -d, height); // 正文章内平移
                                                                 // 149（m1424）：竖滑后光标跟随视窗（原 134o 钉住）
                                sync_cursor_from_view(rd, height);
                            }
                        }
                        // 横滑=翻页（左滑=下一页；过半屏宽翻一次并扣减）
                        Some((crate::util::GestureAxisKind::H, d)) => {
                            h_acc += d;
                            // 134n：翻页阈值 半屏→1/4 屏（min 8 列）——移动端 swipe 心智
                            let half = ((width as i32 / 4).max(8)).min(width as i32 / 2).max(1);
                            while h_acc.abs() >= half {
                                let dir = if h_acc > 0 { -1 } else { 1 }; // 右滑=上页、左滑=下页
                                if apply_action(Action::PageFlip(dir), rd, height) {
                                    return Ok(());
                                }
                                // 扣减半屏：dir=1(左滑下页) 消耗负 acc → 加 half；dir=-1(右滑上页) → 减 half
                                h_acc += if dir == 1 { half } else { -half };
                            }
                        }
                        None => {}
                    }
                    continue;
                }
                if dispatch_mouse(&m, rd, height, width, nav, toc_top, toc_rows) {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}

/// 12b：鼠标事件统一派发（原事件循环内联 match 收编，供 Down 拦截与 Up-tap
/// 合成复用同一路径）。返回 true=退出。
fn dispatch_mouse(
    m: &crossterm::event::MouseEvent,
    rd: &mut Reader,
    height: u16,
    width: u16,
    nav: u16,
    toc_top: usize,
    toc_rows: usize,
) -> bool {
    match mouse_read_action(
        m,
        rd.help_shown,
        rd.focus == Focus::Nav,
        rd.zen,
        toc_top,
        toc_rows,
        nav,
        width,
    ) {
        MouseRead::Key(code) => {
            let act = on_key(code, rd, height);
            apply_action(act, rd, height)
        }
        // 134m：越区点击=只聚焦（不叠加跳章/翻页）
        MouseRead::FocusToc => apply_action(Action::FocusToc, rd, height),
        MouseRead::BackContent => apply_action(Action::BackContent, rd, height),
        // 134o：滚轮=章内 clamp 直滚（不走 apply_action 避开切章）；
        // 149（m1424）：滚动后光标跟随视窗（原「钉住原段」拍板推翻）
        MouseRead::Scroll(d) => {
            scroll_by_clamp(rd, d, height);
            sync_cursor_from_view(rd, height);
            false
        }
        // 134l-todo：目录滚轮=内容平移、sel 钉屏行（12c 步长 ±3→±1=逐条）
        MouseRead::TocScroll(d) => {
            let view = rd.view_h(height) as usize;
            toc_scroll(rd, d, view);
            false
        }
        MouseRead::GotoCh(i) => {
            if i < rd.chs.len() {
                rd.sel = i;
                apply_action(Action::GotoSel, rd, height)
            } else {
                false
            }
        }
        MouseRead::None => false,
    }
}

/// 执行按键动作；返回 true 表示退出。
fn apply_action(act: Action, rd: &mut Reader, height: u16) -> bool {
    // 33b-vi（m1223⑤）：用户任何操作打断 TTS 自动跟随翻页（续播/重播=33c 键绑定豁免）
    if rd.tts.is_some() && !matches!(act, Action::Quit) {
        if let Some(t) = &mut rd.tts {
            if t.follow {
                t.follow = false;
            }
        }
    }
    // 161⑧：用户操作打断 auto_next 预取等待（豁免播放/seek=延续意图；Scroll(0)
    // =img_focus 穿透占位非真操作）——否则预取就绪后仍突然自动起播
    if !matches!(
        act,
        Action::TtsPlayFrom | Action::TtsSeek(_) | Action::Scroll(0)
    ) {
        rd.tts_auto_next = None;
    }
    // 161⑫：内容操作清非 TTS 错误 msg（错误常驻顶框误导）；「TTS:」前缀 toast
    // 归 TTS 键管理、等待态 spinner 靠 tts_auto_next 非 msg——均不清
    if !rd.msg.starts_with("TTS") && !matches!(act, Action::Scroll(0)) {
        rd.msg.clear();
    }
    match act {
        Action::Quit => return true,
        Action::BackSource => {
            if rd.src.is_some() {
                rd.back_requested = true;
                return true; // 与 Quit 同路退出 event_loop，run 尾分辨形态
            }
            rd.msg = "无上级（命令行直开，q 退出）".into();
        }
        Action::FocusImg(url) => {
            rd.img_focus = Some(url);
        }
        Action::CloseImg => {
            rd.img_focus = None;
        }
        Action::PrevCh if rd.cur > 0 => {
            rd.flip_anim = Some((rd.scroll, -1)); // 112③ 水平过渡
            rd.cur -= 1;
            rd.scroll = 0;
            rd.cursor = 0;
            rd.paras.clear();
            rd.need_load = true;
            // 107⑥：去前一章落章尾（末页末行），与 ←第一页回翻同语义
            rd.pending_end = true;
        }
        Action::NextCh if rd.cur + 1 < rd.chs.len() => {
            rd.flip_anim = Some((rd.scroll, 1)); // 112③ 水平过渡
            rd.cur += 1;
            rd.scroll = 0;
            rd.cursor = 0;
            rd.paras.clear();
            rd.need_load = true;
        }
        Action::Scroll(d) => {
            scroll_by(rd, d, height);
            // 111①：g/G 章首尾大跳 → 光标同步视窗底/顶段（否则行号滞留旧段
            // 如 G 到章尾仍显 227/244；半页滚动等小 delta 不动光标，保持 91 相对段）
            if d.abs() >= i32::MAX / 4 {
                if d > 0 {
                    rd.cursor = rd
                        .paras
                        .iter()
                        .rposition(|p| p.end > rd.scroll as usize)
                        .unwrap_or(0);
                } else {
                    align_cursor_to_view(rd);
                }
            }
            sync_cursor_from_view(rd, height);
        }
        Action::CursorMove(d) => {
            if !rd.paras.is_empty() {
                let n = rd.paras.len() as i64;
                let next = (rd.cursor as i64 + d as i64).clamp(0, n - 1);
                // 107⑦：首页首段再↑ → 上一章（落章尾）；末页末段再↓ → 下一章（落章首）
                if d < 0 && rd.cursor == 0 && next == 0 && rd.scroll == 0 && rd.cur > 0 {
                    rd.flip_anim = Some((rd.scroll, -1));
                    rd.cur -= 1;
                    rd.cursor = 0;
                    rd.paras.clear();
                    rd.need_load = true;
                    rd.pending_end = true;
                    return false;
                }
                let view = rd.view_h(height) as usize;
                let at_end = rd.scroll as usize + view >= rd.lines.len();
                if d > 0
                    && rd.cursor as i64 == n - 1
                    && next == n - 1
                    && at_end
                    && rd.cur + 1 < rd.chs.len()
                {
                    rd.flip_anim = Some((rd.scroll, 1));
                    rd.cur += 1;
                    rd.scroll = 0;
                    rd.cursor = 0;
                    rd.paras.clear();
                    rd.need_load = true;
                    return false;
                }
                rd.cursor = next as usize;
                ensure_cursor_visible(rd, height);
            }
        }
        Action::PageFlip(d) => {
            // 112③：记旧 scroll+方向，loop 走水平翻页过渡
            rd.flip_anim = Some((rd.scroll, d.signum() as i8));
            let view = rd.view_h(height) as usize;
            let max = rd.lines.len().saturating_sub(view) as i64;
            // 光标段相对视窗顶的行偏移（91：翻页后落大致相同段）
            let rel = rd
                .paras
                .get(rd.cursor)
                .map(|p| p.start as i64 - rd.scroll as i64)
                .unwrap_or(0);
            // ⑥ 页边界跨章：第一页←上章（落章尾）、最后一页→下章（落章首）
            if d < 0 && rd.scroll == 0 && rd.cur > 0 {
                rd.cur -= 1;
                rd.scroll = 0;
                // 107⑤：旧章 paras/cursor 必须清——否则 settle 后光标段
                // start 对新章 lines 计行号出 pos>total（如 21/19行）
                rd.cursor = 0;
                rd.paras.clear();
                rd.pending_end = true;
                rd.need_load = true;
                return false;
            }
            if d > 0 && rd.scroll as i64 >= max && rd.cur + 1 < rd.chs.len() {
                rd.cur += 1;
                rd.scroll = 0;
                rd.cursor = 0;
                rd.paras.clear();
                rd.need_load = true;
                return false;
            }
            let next = (rd.scroll as i64 + d as i64 * view as i64).clamp(0, max);
            rd.scroll = next as u16;
            // 新视窗中包含 rel 行的段 → cursor
            let target = (next + rel).max(0) as usize;
            if let Some(i) = rd
                .paras
                .iter()
                .position(|p| p.start <= target && target < p.end)
            {
                rd.cursor = i;
            } else if !rd.paras.is_empty() {
                // 落在空行/图外 → 最近段
                rd.cursor = rd
                    .paras
                    .iter()
                    .position(|p| p.start > target)
                    .unwrap_or(rd.paras.len() - 1);
            }
        }
        Action::TtsToggle => {
            // 33c：暂停=kill+冻结；继续=从 seg_start+pos 重启（打底：kill 式暂停）
            match rd.tts.as_mut() {
                Some(t) if !t.paused => {
                    kill_tts_child(rd);
                    if let Some(t) = rd.tts.as_mut() {
                        t.paused = true;
                    }
                }
                Some(t) => {
                    let para = t.para;
                    let off = t.pos_ms;
                    let _ = tts_start_segment(rd, para, off);
                }
                None => {}
            }
        }
        Action::TtsPlayFrom => {
            // 33c：从光标段播放；播放中=打断重播（m1223⑤）
            rd.tts_auto_next = None; // 152：用户主动开播，取消自动续播等待
            if let Err(e) = tts_start_segment(rd, rd.cursor, 0) {
                // 155（m1427）：槽空且预取未出根因 → 等待自动起播（盲文 spinner），
                // 不再提示「稍候再按 t」；本地书（无预取）与真失败照旧报错。
                let prefetching = rd.tts_err.lock().ok().and_then(|g| g.clone()).is_none();
                let slot_empty = rd
                    .tts_slot
                    .lock()
                    .map(|g| g.0.is_none() || g.1.is_none())
                    .unwrap_or(false);
                let local_book = rd.local.is_some() || rd.local_mem.is_some();
                if slot_empty && prefetching && !local_book {
                    rd.tts_auto_next = Some((400, rd.cur)); // 60s @150ms
                    rd.msg = "TTS: 预取音频中…".into(); // 触发 150ms tick 路径
                } else {
                    rd.msg = format!("TTS: {}", tts_err_zh(&e.to_string()));
                }
            } else {
                rd.msg.clear();
            }
        }
        Action::TtsStop => {
            // m1403②：退出 TTS（t 再按=重新打开）
            kill_tts_child(rd);
            rd.tts = None;
            // m1411②：退出即清 TTS toast（msg 无 TTL，否则 bar 残留倍速/音量提示）
            if rd.msg.starts_with("TTS") {
                rd.msg.clear();
            }
        }
        Action::TtsSeek(d) => {
            // m1406⑥：音频上/下一段；未播放=从光标段开播
            let base = rd.tts.as_ref().map(|t| t.para).unwrap_or(rd.cursor);
            let last = rd.paras.len().saturating_sub(1) as i64;
            let target = (base as i64 + i64::from(d)).clamp(0, last) as usize;
            if let Err(e) = tts_start_segment(rd, target, 0) {
                rd.msg = format!("TTS: {}", tts_err_zh(&e.to_string()));
            } else {
                rd.msg.clear();
            }
        }
        Action::SpeedAdj(d) => {
            // m1406⑥：倍速 ±0.25（clamp 0.25..4.0）；运行中 IPC 同步 mpv
            let new = (rd.audio_speed + f64::from(d) * 0.25).clamp(0.25, 4.0);
            rd.audio_speed = new;
            if let Some(t) = rd.tts.as_mut() {
                t.speed = new;
            }
            crate::tts::mpv_set_prop("speed", new);
            rd.msg = format!("TTS: 倍速 {new:.2}×");
        }
        Action::VolAdj(d) => {
            // m1406⑥：音量 ±5（clamp 0..=100）；启动参数保持段间，IPC 即时生效
            let new = (i64::from(rd.mpv_volume) + i64::from(d) * 5).clamp(0, 100) as u32;
            rd.mpv_volume = new;
            crate::tts::mpv_set_prop("volume", f64::from(new));
            rd.msg = format!("TTS: 音量 {new}");
        }
        Action::TtsGotoPage => {
            // 145（m1418）：回到正在听的段所在页——段首行按 PageFlip 的 view
            // 步进对齐页首，cursor 同步该段；未播放/段不在本章=无操作。
            if let Some(t) = rd.tts.clone() {
                let view = (rd.view_h(height) as usize).max(1);
                let max = rd.lines.len().saturating_sub(view);
                if let Some(p) = rd.paras.get(t.para) {
                    let page = (p.start / view) * view;
                    rd.scroll = (page.min(max)) as u16;
                    rd.cursor = t.para;
                }
            }
        }
        Action::Help => {
            rd.help_shown = true;
            rd.help_scroll = 0;
        }
        Action::CloseHelp => rd.help_shown = false,
        Action::HelpScroll(d) => {
            if d < 0 {
                rd.help_scroll = rd.help_scroll.saturating_sub(d.unsigned_abs());
            } else {
                rd.help_scroll = rd.help_scroll.saturating_add(d as u16);
            }
        }
        Action::ToggleFocus => {
            rd.focus = match rd.focus {
                Focus::Content => Focus::Nav,
                Focus::Nav => Focus::Content,
            };
            if rd.focus == Focus::Nav {
                rd.sel = rd.cur;
            }
        }
        Action::ToggleZen => {
            // 27③：翻转前经 sink 探针捕当前整帧（旧布局），dir：1=进zen / -1=回normal
            let (tw, th) = crossterm::terminal::size().unwrap_or((80, 24));
            let mut old: Option<ratatui::buffer::Buffer> = None;
            if let Ok(mut probe) = Terminal::new(
                CrosstermBackend::new(std::io::sink()) as CrosstermBackend<std::io::Sink>
            ) {
                let mut buf = ratatui::buffer::Buffer::empty(Rect::new(0, 0, tw, th));
                if probe
                    .draw(|f| {
                        draw(f, rd);
                        buf = f.buffer_mut().clone();
                    })
                    .is_ok()
                {
                    old = Some(buf);
                }
            }
            if let Some(buf) = old {
                rd.zen_anim = Some((buf, if rd.zen { -1 } else { 1 }));
            }
            rd.zen = !rd.zen;
            rd.focus = Focus::Content;
            rewrap(rd, rd.content_width(terminal_width()));
            // 107④：视窗高变化后 clamp scroll+光标，避免末行切入 zen/normal 空白
            let max = rd.lines.len().saturating_sub(rd.view_h(height) as usize);
            rd.scroll = (rd.scroll as usize).min(max) as u16;
            ensure_cursor_visible(rd, height);
        }
        Action::GotoSel => {
            if rd.sel < rd.chs.len() && rd.sel != rd.cur {
                rd.cur = rd.sel;
                rd.scroll = 0;
                rd.cursor = 0;
                rd.paras.clear();
                rd.need_load = true;
            }
            rd.focus = Focus::Content;
        }
        Action::BackContent => rd.focus = Focus::Content,
        Action::FocusToc => {
            rd.sel = rd.cur;
            rd.focus = Focus::Nav;
        }
        Action::SelMove(d) => {
            let n = rd.chs.len() as i64;
            if n == 0 {
                rd.sel = 0; // 160③：空目录 clamp(0,-1) min>max panic
            } else {
                rd.sel = ((rd.sel as i64 + d as i64).clamp(0, n - 1)) as usize;
            }
        }
        // 编辑器在 loop_with 拦截执行（需挂起终端），此处仅兜底
        Action::OpenEditor => {}
        // 带 guard 的臂不满足时落到此（首章 p / 末章 n）
        Action::PrevCh | Action::NextCh => {}
    }
    false
}

/// 当前终端宽度（zen 切换 rewrap 用；失败回退 80）。
fn terminal_width() -> u16 {
    crossterm::terminal::size().map(|(w, _)| w).unwrap_or(80)
}

/// 111③：后台预取相邻章（cur±1 未缓存则 spawn 拉取）+ 只留 cur±3（防无界增长）。
/// 不阻塞当前事件循环；任务在 view 退出（runtime shutdown）时自然取消。
fn prefetch_neighbors(rd: &Reader, api: &Client) {
    if rd.chs.is_empty() {
        return;
    }
    let mut to_fetch: Vec<String> = Vec::new();
    {
        let cur = rd.cur.min(rd.chs.len() - 1);
        // 129（m0146「Allow it cache」）：不裁剪缓存——回翻/跳读后已取章节全部保留，
        // 切章零等待；内存每章 ~20-50KB，翻完全本也仅十 MB 量级。
        let cache = rd.chapter_cache.lock().unwrap();
        // 129：预取深度 ±1 → ±5（130 连翻优化：80-300ms/键连按 5 次全在窗口内
        // 一次就绪；Allow it cache 授权放宽，每章 ~20-50KB）
        for d in [-5i64, -4, -3, -2, -1, 1, 2, 3, 4, 5] {
            let idx = cur as i64 + d;
            if idx < 0 || idx as usize >= rd.chs.len() {
                continue;
            }
            let id = rd.chs[idx as usize].item_id.clone();
            if !cache.contains_key(&id) {
                to_fetch.push(id);
            }
        }
    } // 锁在此释放
    let book_for_fetch = rd.book_id.clone(); // 12f
    for id in to_fetch {
        let api2 = api.clone();
        let slot = rd.chapter_cache.clone();
        let book = book_for_fetch.clone();
        tokio::spawn(async move {
            if let Ok(html) = api2.fetch_content_rich(&book, &id).await {
                if let Ok(mut c) = slot.lock() {
                    c.insert(id, html);
                }
            }
        });
    }
}

/// 33c-ii：预取本章 TTS 槽（speech 行+音频 URL），后台一次填两件。
/// tone 打底=1（TTS 轨）；本地书源不走此（无 timepoint）。
/// m1289② 章标题归一化：去前导序号（`001.`/`001集 `/`第1章 ` 形态）供文字↔真人版映射。
fn norm_ch_title(t: &str) -> String {
    let t = t.trim();
    let t = t.strip_prefix('第').unwrap_or(t); // 第3章 …
    let n = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if n == 0 {
        return t.to_string();
    }
    let after = &t[n..];
    let after = after
        .strip_prefix('.')
        .or_else(|| after.strip_prefix('集'))
        .or_else(|| after.strip_prefix('章'))
        .or_else(|| after.strip_prefix('话'))
        .map(|s| s.trim_start());
    match after {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => t.to_string(),
    }
}

fn tts_prefetch(rd: &Reader, api: &Client, cache_days: u32, tone: usize) {
    let book = rd.book_id.clone();
    let item = rd.chs[rd.cur].item_id.clone();
    let content = rd.raw.clone();
    let heading = crate::util::chapter_heading(&rd.chs[rd.cur]);
    let chapter_title = rd.chs[rd.cur].title.clone();
    let client = api.reqwest_client.clone();
    let api2 = api.clone();
    let my_gen = rd.tts_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let gen = rd.tts_gen.clone();
    let slot = rd.tts_slot.clone();
    if let Ok(mut g) = slot.lock() {
        *g = (None, None, 1.0); // 清旧章数据，防误播
    }
    let slot2 = slot.clone();
    let err = rd.tts_err.clone();
    if let Ok(mut g) = err.lock() {
        *g = None;
    }
    let err2 = err.clone();
    let fb = rd.audio_tone_fallbacks.clone();
    let eff = rd.tts_tone_eff.clone();
    tokio::spawn(async move {
        // m1289② 音源优先级：真人讲书 → AI（edge 兜底后续）。
        // 当前书若为文字版，resolve 关联真人版（book_type=1 按收听量选），章按标题映射同章。
        // m1289② 音源优先级：真人讲书 → AI（edge 兜底后续）。
        // m1393② 轴音频分离：speech 恒用原书轴（与正文 paras 同源，12g 双轨
        // rt2→rt1 自动）；真人只换音频，时间按真人/原书 tp 末句 end 比缩放（ratio）。
        let (mut sbook, mut sitem) = (book.clone(), item.clone());
        // 158（m1430）：tone 候选链——本章验证过的 tone 起步（后续章免重试），
        // 主 tone 其次，再按 audio_tone_fallbacks 回退（与 audio 下载同链）。
        // 每候选需双件齐备（timepoint 轴 + fetch_audio）才可用：轴与音频必须同
        // tone（不同音色语速不同，跨 tone 切轴会段内漂移）；回退 tone 无轴即跳
        // 过其音频（省慢速降级请求）；主/首候选恒取音频（错误现场照旧报根因）。
        let cached = eff.load(std::sync::atomic::Ordering::SeqCst);
        let candidates = crate::audio::tone_candidates(tone, cached, &fb);
        let mut speech = None;
        let mut ra: Result<(String, String), String> = Err("未尝试".into());
        let mut used_tone = candidates[0];
        for (i, t) in candidates.iter().copied().enumerate() {
            let sp =
                crate::audio::fetch_timepoint(&client, &book, &item, t, &content, &heading).await;
            let a = if i == 0 || sp.is_some() {
                api2.fetch_audio(&book, &item, t).await
            } else {
                continue; // 回退 tone 无轴 → 播不了，跳过其音频请求
            };
            let ok = a.is_ok() && sp.is_some();
            if i == 0 || ok {
                speech = sp;
                ra = a;
                used_tone = t;
            }
            if ok {
                if i > 0 {
                    log::warn!("tts tone fallback {tone}→{t} book={book} item={item}");
                }
                eff.store(t, std::sync::atomic::Ordering::SeqCst);
                break;
            }
        }
        let ai_end = speech.as_deref().and_then(crate::audio::speech_last_ms);
        let mut ratio = 1.0f64;
        if let Ok(real) = api2.resolve_audio_book(&book, true, false).await {
            if real != book {
                let mapped = api2.fetch_catalog(&real).await.ok().and_then(|chs| {
                    let want = norm_ch_title(&chapter_title);
                    chs.into_iter().find(|c| norm_ch_title(&c.title) == want)
                });
                if let Some(rc) = mapped {
                    let real_ra = api2.fetch_audio(&real, &rc.item_id, used_tone).await;
                    if real_ra.is_ok() && speech.is_some() {
                        let real_sp = crate::audio::fetch_timepoint(
                            &client,
                            &real,
                            &rc.item_id,
                            used_tone,
                            &content,
                            &heading,
                        )
                        .await;
                        if let (Some(re), Some(ae)) = (
                            real_sp.as_deref().and_then(crate::audio::speech_last_ms),
                            ai_end,
                        ) {
                            if ae > 0 {
                                ratio = re as f64 / ae as f64;
                            }
                        }
                        sbook = real;
                        sitem = rc.item_id.clone();
                        ra = real_ra;
                    }
                }
            }
        }
        // m1279③：fetch_audio 返回 (url, key_hex)，key 非空=CENC 加密流，mpv 直播=泥石流噪声
        // → 必须下载+解密落盘后播本地（m1110 缓存即此路径）；key 空（legacy 未加密）可流式。
        let mut root_cause = String::new();
        let (audio_url, key_hex) = match ra {
            Ok(p) => p,
            Err(e) => {
                root_cause = format!("fetch_audio: {e}");
                (String::new(), String::new())
            }
        };
        if speech.is_none() && root_cause.is_empty() {
            root_cause = "timepoint 无轴(rt1/rt2 全败)".into();
        } else if speech.is_none() {
            root_cause = format!("{root_cause}; timepoint 无轴");
        }
        // 138 取证（m1426）：预取双失败根因入 rust.log（UI marquee 截断看不全）
        if !root_cause.is_empty() {
            log::warn!("tts prefetch fail book={book} item={item}: {root_cause}");
        }
        let url = {
            let u = audio_url.clone();
            let k = key_hex.clone();
            let rc = root_cause.clone(); // move closure 吃外层，先复制
            let book2 = sbook.clone();
            let item2 = sitem.clone();
            let days = cache_days;
            tokio::task::spawn_blocking(move || -> Result<String, String> {
                let dir = crate::config::book_cache_file(&book2, "aud");
                // m1110 按时间清旧：超 cache_days 的缓存删（0=不清理）
                if days > 0 {
                    let cutoff = std::time::SystemTime::now()
                        .checked_sub(std::time::Duration::from_secs(days as u64 * 86_400));
                    if let (Ok(rd), Some(ct)) = (std::fs::read_dir(&dir), cutoff) {
                        for e in rd.flatten() {
                            if e.metadata()
                                .is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t < ct))
                            {
                                let _ = std::fs::remove_file(e.path());
                            }
                        }
                    }
                }
                // 已有非空缓存→直接可播；但密文缓存（历史版本遗留）删掉重拉（136）
                if let Some(hit) = ["m4a", "mp3", "ogg"].iter().find_map(|e| {
                    let p = dir.join(format!("{item2}.{e}"));
                    p.metadata()
                        .is_ok_and(|m| m.len() > 0)
                        .then(|| p.to_string_lossy().into_owned())
                }) {
                    if crate::audio::cache_ciphertext(std::path::Path::new(&hit)) {
                        let _ = std::fs::remove_file(&hit);
                    } else {
                        return Ok(hit);
                    }
                }
                if u.is_empty() {
                    return Err(if rc.is_empty() {
                        "audio url empty".into()
                    } else {
                        rc.clone()
                    });
                }
                let _ = std::fs::create_dir_all(&dir);
                let tmp = dir.join(format!("{item2}.tmp"));
                if let Err(de) = crate::audio::download_file(&u, &tmp, false) {
                    let _ = std::fs::remove_file(&tmp);
                    // 下载失败：未加密可退流式 URL；加密退 URL=噪声→不播
                    return if k.is_empty() {
                        Ok(u)
                    } else {
                        Err(format!("download: {de}"))
                    };
                }
                if !k.is_empty() {
                    // m1279③：CENC 解密；失败=不播（绝不回退加密流）
                    if let Err(ee) = crate::audio::decrypt_audio_file(&tmp, &k) {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(format!("decrypt: {ee}"));
                    }
                }
                let _ = crate::audio::fix_opus_box(&tmp);
                let ext = crate::audio::detect_audio_ext(&tmp);
                let dst = dir.join(format!("{item2}{ext}"));
                let _ = std::fs::rename(&tmp, &dst);
                Ok(dst.to_string_lossy().into_owned())
            })
            .await
            .unwrap_or(Err("spawn failed".into()))
        };
        let (speech, url) = match url {
            Ok(t) => (speech, Some(t)),
            Err(e) => {
                let merged = if root_cause.is_empty() || e == root_cause {
                    e
                } else {
                    format!("{root_cause}; {e}")
                };
                // 161④：gen 检查移进锁内——锁外检查后旧任务仍可能在主线程
                // fetch_add+清槽后写入（旧章覆盖新章窗口）
                if let Ok(mut g) = err2.lock() {
                    if gen.load(std::sync::atomic::Ordering::SeqCst) == my_gen {
                        *g = Some(merged);
                    }
                }
                (speech, None)
            }
        };
        if let Ok(mut g) = slot2.lock() {
            if gen.load(std::sync::atomic::Ordering::SeqCst) == my_gen {
                *g = (speech, url, ratio);
            }
        }
    });
}

/// m1110：TTS 本地缓存优先（prefetch 并行下载落盘后生效）。
fn tts_local_audio(dir: &std::path::Path, item: &str) -> Option<String> {
    for ext in [".m4a", ".mp3", ".ogg"] {
        let p = dir.join(format!("{item}{ext}"));
        if p.metadata().is_ok_and(|m| m.len() > 0) {
            // 136：密文缓存（历史版本遗留未解密）删除并跳过——绝不播杂音
            if crate::audio::cache_ciphertext(&p) {
                let _ = std::fs::remove_file(&p);
                continue;
            }
            return Some(p.to_string_lossy().into());
        }
    }
    None
}

/// 33c：kill mpv 并收割（防僵尸进程）。
fn kill_tts_child(rd: &mut Reader) {
    if let Some(c) = rd.tts_child.as_mut() {
        let _ = c.kill();
        let _ = c.wait();
    }
    rd.tts_child = None;
}
/// 33c-ii：从 para 段 start_off_ms 偏移启动 mpv 段播（TtsPlayFrom=0、暂停继续=已播偏移）。
/// 槽未就绪/无段轴/无 mpv → false。
fn tts_start_segment(rd: &mut Reader, para: usize, start_off_ms: u64) -> Result<(), String> {
    let (speech, url, ratio) = {
        let Ok(g) = rd.tts_slot.lock() else {
            return Err("slot locked".into());
        };
        (g.0.clone(), g.1.clone(), g.2)
    };
    let (Some(speech), Some(url)) = (speech, url) else {
        // m1289：给出根因（fetch_audio/下载/解密/timepoint 无轴），不再一句吞
        let e = rd
            .tts_err
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| "预取音频中…".into());
        return Err(e);
    };
    // m1393② 差1校正：rd.paras[0]=章节标题行，speech sp=0=正文首段——para 与 sp 恒差 1
    // 144：无轴段（`……` 省略行上游不生成句，sp 缺号）→ 自动向后跳到最近有轴段，
    // 不 Err——下沉覆盖全部入口（按 t 起播/[/] 跳段/暂停恢复；续段原有 139 外层
    // 跳过保留）。跳段后 off 归 0（新段无原偏移语义；暂停恢复只发生在有轴段不涉）。
    let orig_para = para;
    let mut q = para;
    let span = loop {
        if let Some(sp) = crate::audio::para_time_span(&speech, q.saturating_sub(1)) {
            break Some((q, sp));
        }
        if q + 1 >= rd.paras.len() {
            break None;
        }
        q += 1;
    };
    let (para, (seg_start, seg_end)) = match span {
        Some(x) => x,
        None => return Err("no axis for para (title/none)".into()),
    };
    let start_off_ms = if para != orig_para { 0 } else { start_off_ms };
    let Some(p) = rd.paras.get(para) else {
        return Err("para oob".into());
    };
    if let Some(c) = rd.tts_child.as_mut() {
        let _ = c.kill();
        let _ = c.wait(); // 收割防僵尸
    }
    // 末段 end=None=播到音频尾（mpv 不传 --end）
    // m1393②：轴=原书时间、音频=真人——按 ratio 缩放（纯真人/回退 AI 时 1.0）
    let scale = |ms: u64| (ms as f64 * ratio).round() as u64;
    let abs_start = scale(seg_start.saturating_add(start_off_ms));
    let seg_end = seg_end.map(scale);
    let abs_start = match seg_end {
        Some(e) => abs_start.min(e),
        None => abs_start,
    };
    // m1110：本地缓存优先（prefetch 并行下载落盘后下次生效），无缓存走 URL 流式
    let target = tts_local_audio(
        &crate::config::book_cache_file(&rd.book_id, "aud"),
        &rd.chs[rd.cur].item_id,
    )
    .unwrap_or(url);
    let args =
        crate::tts::mpv_segment_args(abs_start, seg_end, rd.audio_speed, rd.mpv_volume, &target);
    let Ok(child) = std::process::Command::new("mpv")
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        // 161⑩：spawn 失败清播放态——否则无声但 pos_ms 继续推进假进度到 dur
        rd.tts = None;
        rd.tts_child = None;
        return Err("mpv spawn failed".into());
    };
    rd.tts_child = Some(child);
    rd.tts = Some(TtsPlay {
        speed: rd.audio_speed,
        para,
        total: rd.paras.len(),
        line: p.start,
        pos_ms: start_off_ms,
        dur_ms: match seg_end {
            Some(e) => e.saturating_sub(seg_start),
            None => u64::MAX, // 末段：靠 mpv 退出续段
        },
        paused: false,
        follow: true,
    });
    Ok(())
}
/// 加载当前章：取正文（保留 <img>，107⑩）→ 剴 HTML 留图标记 → 按宽度折行。
/// 151（m1425）：章节网络获取——缓存命中零网络；不借 Reader
/// （供加载期事件泵与网络 future 并发 select，根治「加载中卡死」）。
async fn fetch_chapter_html(
    api: &Client,
    book: &str,
    item: &str,
    cache: &std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
) -> Result<String, String> {
    if let Some(html) = cache.lock().unwrap().get(item).cloned() {
        return Ok(html);
    }
    let r = api.fetch_content_rich(book, item).await;
    if let Ok(html) = &r {
        cache.lock().unwrap().insert(item.to_string(), html.clone());
    }
    r
}

/// 151：把章节获取结果应用到 Reader（同步快：wrap/光标/预取/错误态）。
fn apply_chapter_res(rd: &mut Reader, api: &Client, width: u16, res: Result<String, String>) {
    match res {
        Ok(html) => {
            rd.raw = api::strip_html_imgs(&html);
            let (lines, imgs) = wrap_with_imgs(&rd.book_id, &rd.raw, rd.content_width(width));
            rd.lines = lines;
            rd.imgs = imgs;
            rd.cursor = 0;
            rebuild_paras(rd);
            // 107③：恢复进度/非0 scroll 时光标对齐视窗顶所在段
            //（否则光标滞留段0：首帧无高亮、按键 ensure_cursor_visible 拉回第一页）
            align_cursor_to_view(rd);
            tts_prefetch(rd, api, rd.audio_cache_days, rd.audio_tone);
            rd.msg.clear();
        }
        Err(e) => {
            rd.raw.clear();
            rd.lines = Vec::new();
            rd.imgs.clear();
            rd.paras.clear();
            rd.cursor = 0;
            // 150（m1425）：完整错误（含 url）入 rust.log——UI 框截断
            // （用户现场「error s┐」），复发时 log 可直接取证端点。
            log::warn!(
                "content load failed book={} item={}: {}",
                rd.book_id,
                rd.chs
                    .get(rd.cur)
                    .map(|c| c.item_id.as_str())
                    .unwrap_or("?"),
                e
            );
            rd.msg = format!("加载失败: {e} · <> 换章重试");
            rd.tts_auto_next = None; // 152：加载失败不续播
        }
    }
}

/// 151：加载期放行的动作白名单——退出/视图/TTS 控制安全；
/// 内容依赖动作（翻页/滚动/切章/光标/开播）忽略（正文未就绪）。
fn loading_action_safe(a: &Action) -> bool {
    matches!(
        a,
        Action::Quit
            | Action::Help
            | Action::CloseHelp
            | Action::HelpScroll(_)
            | Action::ToggleZen
            | Action::ToggleFocus
            | Action::FocusToc
            | Action::BackContent
            | Action::TtsStop
            | Action::TtsToggle
            | Action::SpeedAdj(_)
            | Action::VolAdj(_)
    )
}

/// 151：加载期非阻塞事件泵——放行安全键（q 退出返回 true）；
/// 鼠标/resize/内容键忽略（下帧重绘自适应）。
fn loading_pump(rd: &mut Reader, height: u16) -> Result<bool, String> {
    while crossterm::event::poll(std::time::Duration::ZERO).map_err(|e| e.to_string())? {
        let ev = crossterm::event::read().map_err(|e| e.to_string())?;
        if let crossterm::event::Event::Key(k) = ev {
            let act = on_key(k.code, rd, height);
            if loading_action_safe(&act) && apply_action(act, rd, height) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn reload(rd: &mut Reader, api: &Client, width: u16) -> Result<(), String> {
    let item = rd.chs[rd.cur].item_id.clone();
    // 33c-ii：换章即停（kill mpv+清播放态）
    kill_tts_child(rd);
    rd.tts = None;
    // 132a 本地书源：父目录+item 即章文件，直读零网络（不预取）
    if let Some(mem) = rd.local_mem.clone() {
        // 132a-2 epub 内存章源：item_id="1".."N" → 下标
        let idx: usize = item.parse().map_err(|_| format!("坏章号 {item}"))?;
        let text = mem
            .get(idx.checked_sub(1).ok_or("章号 0")?)
            .cloned()
            .ok_or_else(|| format!("章 {item} 越界（共 {} 章）", mem.len()))?;
        rd.raw = text;
        let (lines, imgs) = wrap_with_imgs(&rd.book_id, &rd.raw, rd.content_width(width));
        rd.lines = lines;
        rd.imgs = imgs;
        rd.cursor = 0;
        rebuild_paras(rd);
        align_cursor_to_view(rd);
        rd.msg.clear();
        return Ok(());
    }
    if let Some(dir) = rd.local.clone() {
        let text =
            std::fs::read_to_string(dir.join(&item)).map_err(|e| format!("读 {item}: {e}"))?;
        rd.raw = text;
        let (lines, imgs) = wrap_with_imgs(&rd.book_id, &rd.raw, rd.content_width(width));
        rd.lines = lines;
        rd.imgs = imgs;
        rd.cursor = 0;
        rebuild_paras(rd);
        align_cursor_to_view(rd);
        rd.msg.clear();
        return Ok(());
    }
    // 111③ 提速：缓存命中零网络（预取的相邻章切过去瞬时）；
    // 151：原 block_in_place+block_on 同步阻塞改纯 await（供 select 并发）
    let res = fetch_chapter_html(api, &rd.book_id, &item, &rd.chapter_cache).await;
    prefetch_neighbors(rd, api);
    apply_chapter_res(rd, api, width, res);
    Ok(())
}

/// 正文按显示宽度折行：逐段（\n 分隔）逐字符累加，全角按 2 列计。
fn wrap_text(text: &str, width: u16, gap: usize) -> Vec<Line<'static>> {
    let w = width.max(20) as usize;
    // 34a 段距档位：段间恰好 gap 行空行（gap=1=11 期现行为；收敛算法——
    // 空段只把尾部空行补足到 gap，源多连换行不叠加）。
    let gap = gap.max(1);
    let mut out: Vec<Line> = Vec::new();
    for para in text.split('\n') {
        if para.trim().is_empty() {
            let mut cnt = 0usize;
            for l in out.iter().rev() {
                if l.spans.iter().all(|s| s.content.is_empty()) {
                    cnt += 1;
                } else {
                    break;
                }
            }
            if cnt >= gap {
                continue;
            }
            for _ in cnt..gap {
                out.push(Line::default());
            }
            continue;
        }
        // 段首缩进 2 全角=4 半角（m2994 原 2 半角，107⑧ 用户改；段间空行保持恰好 1 行）
        let para = format!("    {para}");
        let mut cur = String::new();
        let mut cw = 0usize;
        for ch in para.chars() {
            let cwid = Span::raw(ch.to_string()).width();
            if cw + cwid > w && !cur.is_empty() {
                out.push(Line::from(std::mem::take(&mut cur)));
                cw = 0;
            }
            cur.push(ch);
            cw += cwid;
        }
        if !cur.is_empty() {
            out.push(Line::from(cur));
        }
        for _ in 0..gap {
            out.push(Line::default());
        }
    }
    out
}

/// 宽度/zen 变化后按原文重折（不重新请求）。
fn rewrap(rd: &mut Reader, width: u16) {
    let (lines, imgs) = wrap_with_imgs(&rd.book_id, &rd.raw, width);
    rd.lines = lines;
    rd.imgs = imgs;
    rebuild_paras(rd);
}

/// 含图片标记的折行：`{{IMG:url}}` 独占行展开为图片块/占位，其余行走 wrap_text。
fn wrap_with_imgs(
    book_id: &str,
    text: &str,
    width: u16,
) -> (Vec<Line<'static>>, Vec<(usize, usize, String)>) {
    let mut out = Vec::new();
    let mut imgs = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, out: &mut Vec<Line<'static>>| {
        if !buf.is_empty() {
            out.extend(wrap_text(
                buf,
                width,
                crate::workflow::panel::para_gap_override(),
            ));
            buf.clear();
        }
    };
    for line in text.split('\n') {
        if let Some(url) = line
            .strip_prefix("{{IMG:")
            .and_then(|s| s.strip_suffix("}}"))
        {
            flush(&mut buf, &mut out);
            let start = out.len();
            push_img_block(&mut out, book_id, url, width);
            imgs.push((start, out.len(), url.to_string()));
        } else {
            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(line);
        }
    }
    flush(&mut buf, &mut out);
    (out, imgs)
}

/// 图片块：有外部加载器→下载转 ANSI 行；否则/失败→纯文本占位行。
fn push_img_block(out: &mut Vec<Line<'static>>, book_id: &str, url: &str, width: u16) {
    // 35c：档位 ui.img_height（0=默认 IMG_MAX_H）；渲染实际行数按需 push=已流式
    let ov = crate::workflow::panel::img_height_override();
    let h = if ov > 0 {
        ov
    } else {
        crate::imgtool::IMG_MAX_H
    };
    match crate::imgtool::render(book_id, url, width, h) {
        Some(rows) => {
            out.push(Line::default());
            for row in rows {
                out.push(Line::from(row));
            }
            out.push(Line::default());
        }
        None => {
            out.push(Line::from(crate::imgtool::placeholder(url)));
        }
    }
}

/// 滚动：上/下界钳制；滚到底再向下 → 自动进下一章。
/// 由行+图区间重建段落列表（91）。文本段=非空行连续块；图区间独立成段。
fn build_paras(lines: &[Line<'static>], imgs: &[(usize, usize, String)]) -> Vec<Para> {
    let n = lines.len();
    let mut img_at = vec![false; n];
    let mut img_url: Vec<Option<String>> = vec![None; n];
    for (st, en, url) in imgs {
        for i in *st..(*en).min(n) {
            img_at[i] = true;
            img_url[i] = Some(url.clone());
        }
    }
    let blank = |l: &Line<'static>| l.spans.iter().all(|s| s.content.trim().is_empty());
    let mut paras = Vec::new();
    let mut i = 0usize;
    while i < n {
        if img_at[i] {
            let start = i;
            let url = img_url[i].clone().unwrap_or_default();
            while i < n && img_at[i] {
                i += 1;
            }
            paras.push(Para {
                start,
                end: i,
                kind: ParaKind::Image(url),
            });
        } else if !blank(&lines[i]) {
            let start = i;
            while i < n && !img_at[i] && !blank(&lines[i]) {
                i += 1;
            }
            paras.push(Para {
                start,
                end: i,
                kind: ParaKind::Text,
            });
        } else {
            i += 1;
        }
    }
    paras
}

/// 重折/换章后重建段落并保持光标在原行附近（91）。
fn rebuild_paras(rd: &mut Reader) {
    let old_line = rd.paras.get(rd.cursor).map(|p| p.start);
    rd.paras = build_paras(&rd.lines, &rd.imgs);
    if rd.paras.is_empty() {
        rd.cursor = 0;
        return;
    }
    rd.cursor = match old_line {
        Some(l) => rd
            .paras
            .iter()
            .position(|p| p.start >= l)
            .unwrap_or(rd.paras.len() - 1),
        None => 0,
    };
}

/// 光标段保持可见（91）：左右模式出视窗→整页跳（段顶对齐=自动翻页）；
/// 上下模式→1/4 屏平移（段保持在屏内 1/4~3/4 区间，不许超出）。
fn ensure_cursor_visible(rd: &mut Reader, height: u16) {
    let Some(p) = rd.paras.get(rd.cursor) else {
        return;
    };
    // yazi 式边缘滚动（103②）：光标进边缘带（ui.scroll_edge% 屏高）→
    // 内容平移把光标贴回带沿，光标相对屏幕停在带边不动；两种翻页模式统一。
    let view = rd.view_h(height) as usize;
    let edge = (view * rd.scroll_edge as usize / 100).max(1);
    let (top, bot) = (p.start, p.end.max(p.start + 1));
    let scroll = rd.scroll as usize;
    if top < scroll + edge {
        rd.scroll = top.saturating_sub(edge) as u16;
    } else if bot > scroll + view - edge {
        rd.scroll = (bot + edge).saturating_sub(view) as u16;
    }
}

/// 行滚动后光标跟随视窗（仍可见则不动，91）。
fn sync_cursor_from_view(rd: &mut Reader, height: u16) {
    if rd.paras.is_empty() {
        return;
    }
    let view = rd.view_h(height) as usize;
    let lo = rd.scroll as usize;
    let hi = lo + view;
    if let Some(p) = rd.paras.get(rd.cursor) {
        if p.end > lo && p.start < hi {
            return;
        }
    }
    rd.cursor = rd
        .paras
        .iter()
        .position(|p| p.end > lo && p.start < hi)
        .unwrap_or(rd.paras.len() - 1);
}

fn scroll_by(rd: &mut Reader, delta: i32, height: u16) {
    scroll_inner(rd, delta, height, true)
}

/// 134o：章内滚动（wrap=false）——到章首/章尾 clamp 停住，**永不跨章**。
/// 鼠标滚轮/手势竖滑用（切章只走翻页类：PageFlip/横滑/tap/键位 <>）。
fn scroll_by_clamp(rd: &mut Reader, delta: i32, height: u16) {
    // 161③：手动滚动（触摸/滚轮/点击）打断 TTS 跟随——否则 150ms tick 拉回吞滚动；
    // tts_tick 自动翻页不走本函数（直改 scroll），不会自断
    if let Some(t) = rd.tts.as_mut() {
        t.follow = false;
    }
    scroll_inner(rd, delta, height, false)
}

fn scroll_inner(rd: &mut Reader, delta: i32, height: u16, wrap: bool) {
    let view = rd.view_h(height);
    let max = rd.lines.len().saturating_sub(view as usize) as i64;
    let next = (rd.scroll as i64 + delta as i64).clamp(0, max);
    // 仅逐行/半页级滚动到底（含已停在底部）自动进下一章；G 等大跳停在章尾
    // ⑥ 首行↑：上滚到顶且小幅 → 上一章（落章尾）；134o：wrap=false 不跨章
    if wrap && delta < 0 && (-delta) as u16 <= view && next == 0 && rd.cur > 0 {
        rd.flip_anim = Some((rd.scroll, -1)); // 112③
        rd.cur -= 1;
        rd.scroll = 0;
        rd.pending_end = true;
        rd.need_load = true;
        return;
    }
    let small = delta > 0 && delta as i64 <= view as i64;
    if wrap && small && next == max && rd.cur + 1 < rd.chs.len() {
        rd.flip_anim = Some((rd.scroll, 1)); // 112③
        rd.cur += 1;
        rd.scroll = 0;
        rd.need_load = true;
        return;
    }
    rd.scroll = next as u16;
}

/// 103⑥：跨上章挂起 → 加载完落章尾（末页），实现"第一页 ← 上章"连续回翻。
fn settle_pending(rd: &mut Reader, height: u16) {
    if rd.pending_end {
        rd.pending_end = false;
        rd.scroll = rd.lines.len().saturating_sub(rd.view_h(height) as usize) as u16;
        // 111②：光标落**末段**（末行）——用户期望章尾停最后一行，非视窗顶段
        //（107③ 的"视窗顶段"导致 228 行首而非 230 末行；末段与末页 scroll 匹配不跳页）
        rd.cursor = rd.paras.len().saturating_sub(1);
    }
}

/// 107③：光标对齐到视窗顶所在段（恢复进度 / 落章尾后调用；scroll=0 时等价 cursor=0）。
fn align_cursor_to_view(rd: &mut Reader) {
    let s = rd.scroll as usize;
    rd.cursor = rd.paras.iter().position(|p| p.end > s).unwrap_or(0);
}

/// 编辑器命令行拆分（87 纯函数）；vim 系自动插 -R（已有 -R 不重复）。
fn editor_argv(cmd: &str) -> (String, Vec<String>) {
    let mut it = cmd.split_whitespace().map(str::to_string);
    let bin = it.next().unwrap_or_default();
    let mut args: Vec<String> = it.collect();
    let base = bin.rsplit(['/', '\\']).next().unwrap_or("");
    if matches!(base, "vi" | "vim" | "nvim" | "gvim" | "view") && !args.iter().any(|a| a == "-R") {
        args.insert(0, "-R".into());
    }
    (bin, args)
}

/// 编辑器来源优先级（87 纯函数）：config/flag 值 > VISUAL > EDITOR > PATH 探测结果。
fn pick_editor(
    cfg_val: &str,
    visual: Option<&str>,
    editor: Option<&str>,
    probed: Option<&str>,
) -> Option<String> {
    for cand in [
        cfg_val,
        visual.unwrap_or(""),
        editor.unwrap_or(""),
        probed.unwrap_or(""),
    ] {
        if !cand.trim().is_empty() {
            return Some(cand.trim().to_string());
        }
    }
    None
}

/// PATH 探测（87）：按 nvim→vim→micro→leaf→glow 顺序取第一个存在的。
fn probe_editor() -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for bin in ["nvim", "vim", "micro", "leaf", "glow"] {
        if std::env::split_paths(&path).any(|d| d.join(bin).is_file()) {
            return Some(bin.to_string());
        }
    }
    None
}

/// 解析外部编辑器（87；run 启动一次）。
fn resolve_editor(cfg: &Config) -> Option<String> {
    let visual = std::env::var("VISUAL").ok();
    let editor = std::env::var("EDITOR").ok();
    pick_editor(
        &cfg.ui_editor,
        visual.as_deref(),
        editor.as_deref(),
        probe_editor().as_deref(),
    )
}

/// 挂起 TUI → 外部编辑器只读打开当前章 → 恢复（87）。
/// raw/备用屏的进出行用新 stdout 句柄（同 event_loop teardown 先例）。
fn open_editor(rd: &mut Reader) -> Result<(), String> {
    let Some(cmd) = rd.editor.clone() else {
        rd.msg = "未找到编辑器；可用 -e/--editor、config ui.editor 或 EDITOR 指定".into();
        return Ok(());
    };
    let path = std::env::temp_dir().join(format!("fq-chapter-{}.txt", rd.cur));
    std::fs::write(&path, &rd.raw).map_err(|e| format!("写临时文件失败: {e}"))?;
    // 161⑨：挂起期间 tts_tick 停跑但 mpv 继续播→返回后 pos/高亮严重滞后——
    // 进前记位停 mpv，返回按原位重启
    let resume = rd.tts.as_ref().map(|t| (t.para, t.pos_ms));
    if resume.is_some() {
        kill_tts_child(rd);
    }
    let _ = disable_raw_mode();
    let _ = execute!(std::io::stdout(), LeaveAlternateScreen);
    let (bin, args) = editor_argv(&cmd);
    let res = std::process::Command::new(&bin)
        .args(&args)
        .arg(&path)
        .status();
    let _ = enable_raw_mode();
    let _ = execute!(std::io::stdout(), EnterAlternateScreen);
    // 132m⑥：清屏交给 loop 的 full 段（clear+整帧包同一同步段，消段外 clear 闪烁）
    rd.full_redraw = true;
    match res {
        Ok(st) if st.success() => rd.msg = format!("已用 {bin} 打开 {}", path.display()),
        Ok(st) => rd.msg = format!("编辑器退出码 {}", st.code().unwrap_or(-1)),
        Err(e) => rd.msg = format!("启动 {bin} 失败: {e}"),
    }
    // 161⑨：返回重启原段（失败则清播放态报根因，覆盖编辑器 msg 可接受）
    if let Some((para, pos)) = resume {
        if let Err(e) = tts_start_segment(rd, para, pos) {
            rd.tts = None;
            rd.msg = format!("TTS: {}", tts_err_zh(&e.to_string()));
        }
    }
    Ok(())
}

/// 按键 → 动作（按焦点分发；键位习惯同 baca/epubreader-cli：j/k、n/p、g/G、Tab）。
/// 134i：鼠标/触摸 → 读动作（纯函数，供测试）。
/// Scroll=k/j（焦点/帮助语义由 on_key 接管）；目录区点击=跳章；正文左/右击=半页上下。
/// help 开时点击=关帮助（Esc 语义）。
pub(crate) enum MouseRead {
    Key(KeyCode),
    GotoCh(usize),
    /// 134l：滚轮直滚正文（±行，绕过光标键代理）
    Scroll(i32),
    /// 134l-todo：滚轮平移目录内容（sel 钉屏行）
    TocScroll(i32),
    /// 134m：点击越区=只聚焦（不叠加内容操作）
    FocusToc,
    BackContent,
    None,
}

#[allow(clippy::too_many_arguments)] // 134p：四象限+zen+tap 显式参数优于 ctx struct（单点映射函数）
pub(crate) fn mouse_read_action(
    m: &crossterm::event::MouseEvent,
    help_shown: bool,
    nav_focus: bool,
    zen: bool,
    toc_top: usize,
    toc_rows: usize,
    nav_w: u16,
    width: u16,
) -> MouseRead {
    use crossterm::event::{MouseButton, MouseEventKind};
    if help_shown {
        return match m.kind {
            MouseEventKind::ScrollUp => MouseRead::Key(KeyCode::Char('k')),
            MouseEventKind::ScrollDown => MouseRead::Key(KeyCode::Char('j')),
            MouseEventKind::Down(_) => MouseRead::Key(KeyCode::Esc), // 点击关帮助
            _ => MouseRead::None,
        };
    }
    match m.kind {
        // 134l：滚轮直滚内容——正文=Scroll(±3行)；134l-todo：目录=独立视窗平移
        // 12c：目录步长 ±3→±1（条目无间隔，逐条滚动=品红条逐个指向下一条）
        MouseEventKind::ScrollUp => {
            if nav_focus {
                MouseRead::TocScroll(-1)
            } else {
                MouseRead::Scroll(-3)
            }
        }
        MouseEventKind::ScrollDown => {
            if nav_focus {
                MouseRead::TocScroll(1)
            } else {
                MouseRead::Scroll(3)
            }
        }
        // 134m 焦点门禁 + 134p tap 翻页：正文/zen 点击=移动端阅读器二分翻页
        MouseEventKind::Down(MouseButton::Left) => {
            if zen {
                // 134p：zen 单栏全屏二分 tap——左半=上一页、右半=下一页
                return if m.column < width / 2 {
                    MouseRead::Key(KeyCode::Left)
                } else {
                    MouseRead::Key(KeyCode::Right)
                };
            }
            if m.column < nav_w {
                let row = m.row as usize;
                let in_rows = row >= 1 && row - 1 < toc_rows;
                if nav_focus {
                    // 已聚焦：点行=跳章、框外忽略
                    if in_rows {
                        MouseRead::GotoCh(toc_top + row - 1)
                    } else {
                        MouseRead::None
                    }
                } else {
                    // 未聚焦：任何目录区点击=只聚焦，不跳章
                    MouseRead::FocusToc
                }
            } else if nav_focus {
                MouseRead::BackContent // 已在目录：点正文=只聚焦回正文
            } else {
                // 134p：正文 tap 二分（移动端阅读器）——左半=上一页、右半=下一页
                //（PageFlip 整页；半页翻保留给键盘 ./,）
                let mid = nav_w + (width - nav_w) / 2;
                if m.column < mid {
                    MouseRead::Key(KeyCode::Left)
                } else {
                    MouseRead::Key(KeyCode::Right)
                }
            }
        }
        MouseEventKind::Down(MouseButton::Right) => MouseRead::Key(KeyCode::PageUp), // 正文：半页上
        _ => MouseRead::None,
    }
}

fn on_key(code: KeyCode, rd: &Reader, height: u16) -> Action {
    // 帮助框开着：Esc/q/?/h 关闭；k/j/↑↓/PgUp/PgDn 滚动（103F），其余不穿透
    if rd.help_shown {
        return match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Char('h') => {
                Action::CloseHelp
            }
            KeyCode::Up | KeyCode::Char('k') => Action::HelpScroll(-1),
            KeyCode::Down | KeyCode::Char('j') => Action::HelpScroll(1),
            KeyCode::PageUp => Action::HelpScroll(-10),
            KeyCode::PageDown => Action::HelpScroll(10),
            _ => Action::Scroll(0),
        };
    }
    // 全局键（两种焦点都响应）
    match code {
        KeyCode::Char('?') | KeyCode::Char('h') => return Action::Help,
        // 163①：图片聚焦 ESC——底行提示「i/q/ESC 返回正文」但 Esc 原无实现
        KeyCode::Esc => {
            if rd.img_focus.is_some() {
                return Action::CloseImg;
            }
        }
        KeyCode::Char('q') => {
            if rd.img_focus.is_some() {
                return Action::CloseImg;
            }
            return Action::Quit;
        }
        // 161⑥：图片聚焦态屏蔽 TTS 键——否则在图片画面上起播/跳段无反馈
        KeyCode::Char('t')
        | KeyCode::Char('(')
        | KeyCode::Char(')')
        | KeyCode::Char('[')
        | KeyCode::Char(']')
        | KeyCode::Enter
            if rd.img_focus.is_some() =>
        {
            return Action::Scroll(0);
        }
        KeyCode::Char('z') => return Action::ToggleZen,
        KeyCode::Char('e') => return Action::OpenEditor,
        KeyCode::Tab => return Action::ToggleFocus,
        KeyCode::Char('i') => {
            if rd.img_focus.is_some() {
                return Action::CloseImg;
            }
            // 视窗内第一张图放大（77：查看位置太少 → 聚焦态）
            let view = rd.view_h(height) as usize;
            let lo = rd.scroll as usize;
            let hi = lo + view;
            if let Some((_, _, url)) = rd.imgs.iter().find(|(s, e, _)| *e > lo && *s < hi) {
                return Action::FocusImg(url.clone());
            }
            return Action::Scroll(0); // 无视窗内图：无操作
        }
        _ => {}
    }
    match rd.focus {
        Focus::Content => {
            let view = rd.view_h(height) as i32;
            let half = (view / 2).max(1);
            let two_third = (view * 2 / 3).max(1);
            match code {
                KeyCode::Esc => Action::FocusToc,
                // 段落光标（91）：j/k/↑↓ 移动选中段
                KeyCode::Char('j') | KeyCode::Down => Action::CursorMove(1),
                KeyCode::Char('k') | KeyCode::Up => Action::CursorMove(-1),
                // 翻页：`.` 半页下、`,` 2/3 页上；方向键左右整页（91/90）
                KeyCode::Char('.') | KeyCode::PageDown => Action::Scroll(half),
                KeyCode::Char(',') | KeyCode::PageUp => Action::Scroll(-two_third),
                KeyCode::Right => Action::PageFlip(1),
                KeyCode::Left => Action::PageFlip(-1),
                KeyCode::Char('d') => Action::Scroll(half),
                KeyCode::Char('u') => Action::Scroll(-half),
                KeyCode::Char('g') | KeyCode::Home => Action::Scroll(-(i32::MAX / 2)),
                KeyCode::Char('G') | KeyCode::End => Action::Scroll(i32::MAX / 2),
                // 切章（91）：<> 各司其职（m1178 去 n/p 冗余别名）
                KeyCode::Char('>') => Action::NextCh,
                KeyCode::Char('<') => Action::PrevCh,
                // 33c TTS 键位（m1172-m1178 定稿）：Enter 选段播放、p 暂停、T 目录
                // m1279：播放中 space=暂停/继续（播放器惯例；非播放=原滚动）
                // m1403②：t 播放中=退出 TTS（再按重新打开）；未播放 t=开播
                KeyCode::Char(' ') if rd.tts.is_some() => Action::TtsToggle,
                KeyCode::Char('t') if rd.tts.is_some() => Action::TtsStop,
                KeyCode::Char('t') | KeyCode::Enter => Action::TtsPlayFrom,
                KeyCode::Char('p') => Action::TtsToggle,
                KeyCode::Char('T') => Action::FocusToc,
                // 145：回到正在听的 page（未播放=无操作）
                KeyCode::Char('r') => Action::TtsGotoPage,
                // m1406⑥：段跳 ()、倍速 []、音量 9/0
                KeyCode::Char('(') => Action::TtsSeek(-1),
                KeyCode::Char(')') => Action::TtsSeek(1),
                KeyCode::Char('[') => Action::SpeedAdj(-1),
                KeyCode::Char(']') => Action::SpeedAdj(1),
                KeyCode::Char('9') => Action::VolAdj(-1),
                KeyCode::Char('0') => Action::VolAdj(1),
                _ => Action::Scroll(0),
            }
        }
        Focus::Nav => match code {
            KeyCode::Char('j') | KeyCode::Down => Action::SelMove(1),
            KeyCode::Char('k') | KeyCode::Up => Action::SelMove(-1),
            KeyCode::Char('g') => Action::SelMove(-(i32::MAX / 2)),
            KeyCode::Char('G') => Action::SelMove(i32::MAX / 2),
            KeyCode::Enter => Action::GotoSel,
            KeyCode::Esc => Action::BackContent,
            // 146：目录焦点 ← 返回来源（Nav 分支 ← 原空闲；正文 ←=翻页不动）
            KeyCode::Left => Action::BackSource,
            KeyCode::Char('>') | KeyCode::Char('n') => Action::NextCh,
            KeyCode::Char('<') | KeyCode::Char('p') => Action::PrevCh,
            _ => Action::SelMove(0),
        },
    }
}

/// 渲染主入口：zen 全屏 / 普通分栏（bookokrat draw 同构）。
fn draw(f: &mut Frame, rd: &Reader) {
    if rd.help_shown {
        draw_help_box(f, rd);
        return;
    }
    if let Some(url) = &rd.img_focus {
        draw_img_focus(f, &rd.book_id, url, &rd.theme);
        return;
    }
    if rd.zen {
        draw_zen(f, rd);
    } else {
        draw_normal(f, rd);
    }
}

/// 图片聚焦态（77）：全屏放大单图，顶=url、底=返回提示；加载失败→占位行。
fn draw_img_focus(f: &mut Frame, book_id: &str, url: &str, theme: &crate::theme::ThemeColors) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(f.area());
    f.render_widget(
        Paragraph::new(format!(" 图片 · {}", url))
            .style(util::fg_t(theme.status).add_modifier(ratatui::style::Modifier::BOLD)),
        chunks[0],
    );
    let inner_w = chunks[1].width.saturating_sub(2);
    let inner_h = chunks[1].height.saturating_sub(2);
    let block = Block::default().borders(Borders::ALL).title(" 放大 ");
    if let Some(rows) = crate::imgtool::render(book_id, url, inner_w, inner_h) {
        let lines: Vec<Line> = rows.into_iter().map(Line::from).collect();
        f.render_widget(Paragraph::new(lines), block.inner(chunks[1]));
    } else {
        f.render_widget(
            Paragraph::new(crate::imgtool::placeholder(url)),
            block.inner(chunks[1]),
        );
    }
    f.render_widget(block, chunks[1]);
    f.render_widget(
        Paragraph::new(" i/q/ESC 返回正文 · 图片由 timg/chafa/viu/catimg 渲染（未装则占位）")
            .style(util::fg(DIM)),
        chunks[2],
    );
}

/// 普通模式：上=分栏（左目录+右正文），下=3 行帮助栏。
fn draw_normal(f: &mut Frame, rd: &Reader) {
    // 85：非 zen 去底部 3 行帮助栏，两栏铺满（132i 目录宽随屏宽分档）
    let (left, right) = crate::workflow::panel::split_h(f.area()); // 134e：共享两栏几何
    draw_toc(f, rd, left);
    draw_content(f, rd, right);
}

/// zen 模式：全屏四边框（m2998）——title=章题（107⑨：书名挪底框状态行）、
/// 底框=`{书名} ---- 进度 ----`；正文四边留隔（上 1 行、下 1 行、左靠段首缩进、右 2 格）。
fn draw_zen(f: &mut Frame, rd: &Reader) {
    let area = f.area();
    let ch_title = rd
        .chs
        .get(rd.cur)
        .map(|c| c.title.clone())
        .unwrap_or_default();
    let ch_title = if rd.loading {
        // 151（m1425）：⠹ spinner 动画（loading_ticks 相位，事件泵推进）
        const SPIN: [char; 4] = ['⠋', '⠙', '⠹', '⠸'];
        format!(
            "{ch_title}  {}加载中…",
            SPIN[(rd.loading_ticks as usize) % SPIN.len()]
        )
    } else {
        ch_title
    };
    // m1403①：TTS 状态挪上边框内浮动栏（title 回原样）；toast 仅非 TTS 时进 title
    // （TTS 态 msg 并入浮动段——防 title+suffix 超宽截断）
    let ch_title = if rd.msg.is_empty() || rd.tts.is_some() || rd.msg.starts_with("TTS") {
        ch_title
    } else {
        format!("{ch_title}  ⚠ {}", rd.msg)
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(util::fg_t(rd.theme.border).add_modifier(ratatui::style::Modifier::BOLD))
        .title(Span::styled(
            format!(" {} ", ch_title),
            util::rev(rd.theme.title),
        ))
        .title_bottom(frame_status_line(rd, area.width.saturating_sub(2)));
    let inner = block.inner(area);
    // 上 1 行、下 1 行；宽 = 内宽 - 2（右留 2，与 content_width zen 一致）
    let body = Rect {
        x: inner.x.saturating_add(rd.gutter),
        y: inner.y.saturating_add(1),
        width: inner.width.saturating_sub(rd.gutter * 2),
        height: inner.height.saturating_sub(2).max(1),
    };
    f.render_widget(
        Paragraph::new(highlight_lines(rd)).scroll((rd.scroll, 0)),
        body,
    );
    f.render_widget(block, area);
    // m1414：顶框右上角 TTS bar（---- 风格，avail 扣章名防撞）
    if let Some(bar) = tts_bar_line(
        rd,
        // 6 = 框线2 + title前后空格2 + 间隙2（panel_block title 渲染为 ` {t} `）
        area.width
            .saturating_sub(6 + Span::raw(ch_title.clone()).width() as u16),
    ) {
        // 141（m1418）：焦点不在正文时顶框 TTS bar 与底框 status 同步变暗
        let bar = if rd.focus == Focus::Content {
            bar
        } else {
            dim_line(bar)
        };
        let bw = bar.width() as u16;
        // 右端交接空格贴 ┐ 前（bar 尾空格=right()-2、┐=right()-1）
        let x = area.right().saturating_sub(1 + bw);
        f.render_widget(
            Paragraph::new(bar),
            Rect {
                x,
                y: area.top(),
                width: bw,
                height: 1,
            },
        );
    }
}

/// 行号语义（107②→111①）：光标段**末行**/总行——读到哪=段末；
/// 章末末段（228..230）显示 230/230 不再卡 228（m0525①）。
fn read_pos(rd: &Reader) -> (usize, usize) {
    // 120（m0162）：段间空行是渲染插入的，不计入行号——只数非空内容行。
    // prefix[i] = lines[..i] 中非空行数；段末行（exclusive end）前的内容行数即其行号。
    let blank = |l: &Line<'static>| l.spans.iter().all(|s| s.content.trim().is_empty());
    let mut prefix = Vec::with_capacity(rd.lines.len() + 1);
    let mut acc = 0usize;
    for l in &rd.lines {
        prefix.push(acc);
        if !blank(l) {
            acc += 1;
        }
    }
    prefix.push(acc);
    let total = acc;
    let pos = rd
        .paras
        .get(rd.cursor)
        .map(|p| {
            // 光标=末段 → total（读完末段=到底 → n/n 满）
            if rd.cursor + 1 == rd.paras.len() {
                total
            } else {
                prefix[p.end.min(prefix.len() - 1)]
            }
        })
        .unwrap_or(rd.scroll as usize + 1)
        .min(total.max(1));
    (pos, total)
}

/// 底框状态行（107⑨/109）：返回 (书名, ─填充, 进度)——左书名右进度、中间填充，
/// 总显示宽 ≤ width；宽度不足逐级砍（先砍行进度、再章进度，书名超长截断）。
fn frame_status_fit(rd: &Reader, width: u16) -> (String, String, String) {
    // 147（m1420）：段数优先——paras 与 TTS/阅读段光标同源；无段（行模式等）回退行号
    let (pos, total) = if rd.paras.is_empty() {
        read_pos(rd)
    } else {
        (rd.cursor + 1, rd.paras.len())
    };
    let ch_n = rd.cur + 1;
    let ch_t = rd.chs.len();
    let mut book = rd.title.trim().to_string();
    // 132a⑧（m0409，m0685 拍板 show file name）：识别不到书名 →
    // 回显源文件/目录名；连源名都没有（理论极端）才退 `---------` 占位。
    if book.is_empty() {
        book = if rd.src_file.is_empty() {
            "---------".into()
        } else {
            rd.src_file.clone()
        };
    }
    let w = |s: &str| Span::raw(s.to_string()).width() as u16;
    let wb = w(&book);
    // 115⑥ 按信息重要度降级（m0138+m0144）：1 压 fill/dash（P0 书名全保，dash 4→0）
    // → 2 删段号+·（P1={n}/{t}章，保留 dash 与空格，dash 再 4→0）→ 3 截书名
    // → 4 删书名；底线 = `{n}/{t}章`。固定 4 空格 = 左1 + 书名右1 + 填充右1 + 尾1。
    // 147（m1420）：进度位行数改段数。
    let progs = [
        format!("{ch_n}/{ch_t}章 · {pos}/{total}段"),
        format!("{ch_n}/{ch_t}章"),
    ];
    // pass A：书名全保 × P0→P1 × dash 4→0
    for prog in &progs {
        let wp = w(prog);
        for dash in [4u16, 3u16, 2u16, 1u16, 0u16] {
            let status_w = dash * 2 + 2 + wp;
            let avail = i32::from(width) - 4 - i32::from(status_w);
            if avail > i32::from(wb) {
                let fill = avail as u16 - wb;
                let dashes = "-".repeat(dash as usize);
                return (
                    book.clone(),
                    fill_dots(fill as usize),
                    format!("{dashes} {prog} {dashes}"),
                );
            }
        }
    }
    // pass B：截书名（P1；进此阶段=P1 全保已 miss，dash 从 0 起回加保排版）
    let prog = &progs[1];
    let wp = w(prog);
    for dash in [0u16, 1u16, 2u16, 3u16, 4u16] {
        let status_w = dash * 2 + 2 + wp;
        let avail = i32::from(width) - 4 - i32::from(status_w);
        if avail < 2 {
            continue;
        }
        let avail = avail as u16;
        let b = truncate_width(&book, (avail - 1) as usize);
        if w(&b) >= 1 {
            let fill = avail - w(&b);
            let dashes = "-".repeat(dash as usize);
            return (
                b,
                fill_dots(fill as usize),
                format!("{dashes} {prog} {dashes}"),
            );
        }
    }
    // pass C：删书名（最后牺牲，m0138「最后删去书名只保留章节的显示」）
    for dash in [0u16, 1u16, 2u16, 3u16, 4u16] {
        let status_w = dash * 2 + 2 + wp;
        let avail = i32::from(width) - 4 - i32::from(status_w);
        if avail >= 1 {
            let dashes = "-".repeat(dash as usize);
            return (
                String::new(),
                fill_dots(avail as usize),
                format!("{dashes} {prog} {dashes}"),
            );
        }
    }
    // 极窄底线：只留章节级并截到 width
    (
        String::new(),
        String::new(),
        truncate_width(prog, width as usize),
    )
}

/// 112② 填充串：1 格紧挨时用 `·` 分隔（比单格 ─ 更像分隔符），≥2 格用 ─。
fn fill_dots(fill: usize) -> String {
    if fill <= 1 {
        "·".to_string()
    } else {
        "─".repeat(fill)
    }
}

/// 按显示宽截断（CJK=2 格），不切半字符；放不下返回空串。
fn truncate_width(s: &str, max_w: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let cw = Span::raw(ch.to_string()).width();
        if used + cw > max_w {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

/// 底框状态行（109）：左书名（亮蓝——用户 m0443 初提蓝色、避开 title 青/selected 品红/status 黄）
/// + 中─填充（border）+ 右进度（status）。
fn frame_status_line(rd: &Reader, width: u16) -> Line<'static> {
    // 163⑪：行尾常驻 `?`（帮助入口可见性）——fit 预算扣 2 列
    let (b, fill, p) = frame_status_fit(rd, width.saturating_sub(2));
    Line::from(vec![
        // m1411：书名两旁空格并入高亮块（与上框 ` {章名} ` 结构对齐，空格也有色）
        Span::styled(format!(" {b} "), rd.status_book_style), // 115④ config 高亮（默认高亮块）
        Span::styled(fill, util::fg_t(rd.theme.border)),
        Span::raw(" "),                               // 填充与进度间 1 空格
        Span::styled(p, util::fg_t(rd.theme.status)), // 115③ `---- 进度 ----` v0.41.0 样式挪右
        Span::raw(" "),                               // 115⑥① 进度右 1 空格（贴 ┘ 前）
        Span::styled("?", util::fg_t(ratatui::style::Color::DarkGray)), // 163⑪ ? 常驻
    ])
}

/// 左目录面板：边框按焦点高亮，当前章高亮，选中反白。
/// 目录视窗起点（103⑯）：sel 进下带（屏位 ≥ view-edge）→ 平移贴带沿；上带贴顶 start=0。
/// 134l-todo：目录内容平移（滚轮/手势）——offset 动、sel 钉屏行（同移），clamp 全局。
fn toc_scroll(rd: &mut Reader, d: i32, view: usize) {
    let n = rd.chs.len();
    if n == 0 || view == 0 {
        return;
    }
    let max = n.saturating_sub(view);
    let new_off = (rd.toc_offset as i64 + d as i64).clamp(0, max as i64) as u16;
    let delta = new_off as i64 - rd.toc_offset as i64;
    rd.toc_offset = new_off;
    // sel 钉屏行：同量平移（内容动、选择停在原屏行）
    rd.sel = ((rd.sel as i64 + delta).clamp(0, n as i64 - 1)) as usize;
}

/// 134l-todo：sel 变化后的 offset 兜底同步（边缘带语义 = 原 toc_start 纯计算的
/// 增量化：只在 sel 越出屏行 [0, bottom-1] 才调 offset，屏内则保持用户滚到的位置）。
fn sync_toc_offset(rd: &mut Reader, view: usize) {
    if view == 0 {
        rd.toc_offset = 0;
        return;
    }
    let n = rd.chs.len();
    let max = n.saturating_sub(view);
    if rd.toc_offset as usize > max {
        rd.toc_offset = max as u16;
    }
    if n == 0 {
        rd.toc_offset = 0;
        return;
    }
    let edge = (view * rd.scroll_edge as usize / 100).max(1);
    let bottom = view.saturating_sub(edge).max(1);
    let row = rd.sel as i64 - rd.toc_offset as i64;
    if row > bottom as i64 - 1 {
        // sel 跌出下边缘带 → 上滚（等价原 toc_start：offset = sel-(bottom-1)）
        rd.toc_offset = (rd.sel + 1).saturating_sub(bottom) as u16;
    } else if row < 0 {
        // sel 跌出顶部 → 下拉到顶行
        rd.toc_offset = rd.sel as u16;
    }
    // 章数变化后 sel/offset 兜底
    if rd.sel >= n {
        rd.sel = n - 1;
    }
    let max2 = n.saturating_sub(view);
    if rd.toc_offset as usize > max2 {
        rd.toc_offset = max2 as u16;
    }
}

fn draw_toc(f: &mut Frame, rd: &Reader, area: Rect) {
    let focused = rd.focus == Focus::Nav;
    // 134e：焦点二态框走共享 panel 层（与 navui 同款字节工艺）
    let block = super::panel::panel_block("目录", focused, &rd.theme);
    let inner_h = area.height.saturating_sub(2) as usize;
    // 134l-todo：视窗 = 独立 offset 状态（事件循环 draw 前 sync_toc_offset 兜底）
    let start = rd.toc_offset as usize;
    let lines: Vec<Line> = rd
        .chs
        .iter()
        .enumerate()
        .skip(start)
        .take(inner_h.max(1))
        .map(|(i, c)| {
            // 83：选中行恒有箭头——cur=▶（阅读位）、sel≠cur=▸（选择箭头）
            let mark = if i == rd.cur {
                "▶ "
            } else if i == rd.sel {
                "▸ "
            } else {
                "  "
            };
            let title = format!("{}{}", mark, c.title);
            // 134e：行三态走共享 toc_line（选中反选/阅读位青/普通 content 或 DIM）
            let state = if i == rd.sel {
                super::panel::RowState::Selected
            } else if i == rd.cur {
                super::panel::RowState::Current
            } else {
                super::panel::RowState::Normal
            };
            let base = if focused {
                util::fg_t(rd.theme.content)
            } else {
                util::fg(DIM)
            };
            super::panel::toc_line(&title, state, base, &rd.theme)
        })
        .collect();
    f.render_widget(Paragraph::new(lines).block(block), area);
}

/// 132p：逐 span 叠 DIM（底框状态行降权——整体变暗但保留各 span 色相/高亮）。
fn dim_line(mut l: Line<'static>) -> Line<'static> {
    for s in &mut l.spans {
        // 141（m1418）：反白高亮块（书名）叠 DIM 在多数终端视觉不变——
        // 焦点不在正文时去反白改纯 DIM，与正文 body 全 DIM 同步真变暗。
        if s.style
            .add_modifier
            .contains(ratatui::style::Modifier::REVERSED)
        {
            s.style = ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::DIM);
        } else {
            s.style = s.style.add_modifier(ratatui::style::Modifier::DIM);
        }
    }
    l
}

/// 右正文面板：边框按焦点高亮，顶行书名·章节·进度。
fn draw_content(f: &mut Frame, rd: &Reader, area: Rect) {
    let focused = rd.focus == Focus::Content;
    // 134e：焦点二态框走共享 panel 层
    // 107⑨：框标题=章题（书名挪底框状态行）；状态行进底框，原顶行位置渲染正文
    let ch_title = rd
        .chs
        .get(rd.cur)
        .map(|c| c.title.clone())
        .unwrap_or_default();
    // 132m⑧：加载中标记（顶框章题尾，dim 色阶下仍可辨）
    let ch_title = if rd.loading {
        // 151（m1425）：⠹ spinner 动画（loading_ticks 相位，事件泵推进）
        const SPIN: [char; 4] = ['⠋', '⠙', '⠹', '⠸'];
        format!(
            "{ch_title}  {}加载中…",
            SPIN[(rd.loading_ticks as usize) % SPIN.len()]
        )
    } else {
        ch_title
    };
    // 132p：底框状态行随焦点降权——非焦点（Tab 在目录）时整行叠 DIM，
    // 与正文 body_style 全 DIM 同步变暗；焦点回正文恢复原色（书名高亮/进度色保留）
    let status_line = {
        let l = frame_status_line(rd, area.width.saturating_sub(2));
        if focused {
            l
        } else {
            dim_line(l)
        }
    };
    // m1403①：TTS 状态挪上边框内浮动栏；msg 仅非 TTS 时进 title（TTS 态进浮动段）
    let ch_title = if rd.msg.is_empty() || rd.tts.is_some() || rd.msg.starts_with("TTS") {
        ch_title
    } else {
        format!("{ch_title}  ⚠ {}", rd.msg)
    };
    let block = super::panel::panel_block(&ch_title, focused, &rd.theme).title_bottom(status_line);
    // 非焦点面板整体降权（正文行全 DIM），切换时色阶反转即时可见
    let body_style = if focused {
        util::fg_t(rd.theme.content)
    } else {
        util::fg(DIM)
    };
    let inner = {
        let mut r = area;
        r.x += 1 + rd.gutter;
        r.y += 1;
        r.width = r.width.saturating_sub(2 + rd.gutter * 2);
        r.height = r.height.saturating_sub(2);
        r
    };
    // 正文：顶行状态已挪底框（107⑨），原位置渲染正文；顶框下留 1 行呼吸，
    // 页尾空行走 ui.tail_blank（103⑪：末行距下框 N 行）
    let mut para_area = inner;
    para_area.y = inner.y + 1;
    para_area.height = inner.height.saturating_sub(1).max(1);
    para_area.height = para_area.height.saturating_sub(rd.tail_blank).max(1);
    f.render_widget(
        Paragraph::new(highlight_lines(rd))
            .style(body_style)
            .scroll((rd.scroll, 0)),
        para_area,
    );
    f.render_widget(block, area);
    // m1414：顶框右上角 TTS bar（---- 风格，avail 扣章名防撞）
    if let Some(bar) = tts_bar_line(
        rd,
        // 6 = 框线2 + title前后空格2 + 间隙2（panel_block title 渲染为 ` {t} `）
        area.width
            .saturating_sub(6 + Span::raw(ch_title.clone()).width() as u16),
    ) {
        // 141（m1418）：焦点不在正文时顶框 TTS bar 与底框 status 同步变暗
        let bar = if rd.focus == Focus::Content {
            bar
        } else {
            dim_line(bar)
        };
        let bw = bar.width() as u16;
        // 右端交接空格贴 ┐ 前（bar 尾空格=right()-2、┐=right()-1）
        let x = area.right().saturating_sub(1 + bw);
        f.render_widget(
            Paragraph::new(bar),
            Rect {
                x,
                y: area.top(),
                width: bw,
                height: 1,
            },
        );
    }
}

/// ?/h 全屏帮助框（批C③，m0137）：一个大框叙述 UI；键位明细只在
/// README/help.txt，此处不列 ?/h 键位（Esc 返回提示保留）。
fn draw_help_box(f: &mut Frame, rd: &Reader) {
    let theme = &rd.theme;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(util::fg_t(theme.border).add_modifier(ratatui::style::Modifier::BOLD))
        .title(Span::styled(" --Help-- ", util::rev(theme.title)));
    let inner = block.inner(f.area());
    let body = Rect {
        x: inner.x.saturating_add(rd.gutter),
        y: inner.y.saturating_add(1),
        width: inner.width.saturating_sub(rd.gutter * 2),
        height: inner.height.saturating_sub(2).max(1),
    };
    let t = |s: &str| Span::styled(s.to_string(), util::fg_t(theme.content));
    let head = |s: &str| Span::styled(s.to_string(), util::fg_t(theme.title));
    let lines = vec![
        Line::from(vec![t("阅读视图 · view")]),
        Line::from(vec![t("  连贯阅读一章内容：左侧目录面板，右侧正文面板。")]),
        Line::from(vec![t(
            "  正文按段落排布——段首缩进两格，段与段之间恰好空一行。",
        )]),
        Line::from(vec![t(
            "  上下移动会选中一个段落并整段高亮；图片段不高亮。",
        )]),
        Line::default(),
        Line::from(vec![head("翻页")]),
        Line::from(vec![t(
            "  ←→ 平行翻页（光标落同相对段）；, . 半页滚动；滚到屏底自动翻页。",
        )]),
        Line::default(),
        Line::from(vec![head("zen 模式")]),
        Line::from(vec![t(
            "  z 切换全屏四边框：标题为章节名，底框显示章节与段进度，",
        )]),
        Line::from(vec![t("  正文与四边框保持一行/一格距离。")]),
        Line::default(),
        Line::from(vec![head("进度与图片")]),
        Line::from(vec![t("  退出时自动记忆阅读位置，下次进入回到原处。")]),
        Line::from(vec![t("  光标停在图片段时可放大查看。")]),
        Line::from(vec![t("TTS 听书")]),
        Line::from(vec![t(
            "  按 t 预取并播放当前章语音；播放中 space 暂停、t 停止。",
        )]),
        Line::from(vec![t(
            "  ( ) 跳段、[ ] 调速、9 0 调音量；预取未就绪时自动起播。",
        )]),
        Line::default(),
        Line::from(vec![t("完整快捷键见 ~/.config/fq/help.txt")]),
        Line::from(vec![t("<Esc>/? 关闭返回；k/j/↑↓ 翻动")]),
    ];
    // 103F：超一屏可滚动，偏移钳在总行数-屏高内
    let max = lines.len().saturating_sub(body.height as usize) as u16;
    let off = rd.help_scroll.min(max);
    f.render_widget(Paragraph::new(lines).scroll((off, 0)), body);
    f.render_widget(block, f.area());
}

/// 段落光标高亮（91）：文本段整段换背景色（不同色）；图片段不高亮。
/// 33b（m1223⑥）：音频 cursor 高亮色=橙系（GUI 番茄橙淡化：亮橙字+暗橙底）。
// m1279①：原 255,165,0 偏黄（终端降级更黄）→提高红分量向番茄橙
const TTS_FG: ratatui::style::Color = ratatui::style::Color::Rgb(255, 110, 20);
const TTS_BG: ratatui::style::Color = ratatui::style::Color::Rgb(75, 30, 0);

fn highlight_lines(rd: &Reader) -> Vec<Line<'static>> {
    let mut lines = rd.lines.clone();
    // 用户 cursor 段=灰底（91 段高亮）
    if let Some(p) = rd.paras.get(rd.cursor) {
        if p.kind == ParaKind::Text {
            for l in lines
                .iter_mut()
                .skip(p.start)
                .take(p.end.saturating_sub(p.start))
            {
                *l = l.clone().style(util::bg(DIM));
            }
        }
    }
    // 33b：TTS cursor 所在行的段=橙高亮；与用户段重合时覆盖（音频色优先 m1223⑥）
    if let Some(t) = &rd.tts {
        let para_of_line = rd
            .paras
            .iter()
            .position(|p| t.line >= p.start && t.line < p.end && p.kind == ParaKind::Text);
        if let Some(pi) = para_of_line {
            let p = &rd.paras[pi];
            for l in lines
                .iter_mut()
                .skip(p.start)
                .take(p.end.saturating_sub(p.start))
            {
                *l = l
                    .clone()
                    .style(ratatui::style::Style::default().bg(TTS_BG).fg(TTS_FG));
            }
        }
    }
    lines
}

// draw_helpbar 已删（85 非 zen 去帮助栏）；HELP/HELP_NAV 供批C③ ?/h 帮助框使用。

#[cfg(test)]
mod tests {
    use crate::util::{scroll_animateable, scroll_lerp_ease};
    /// 103⑥：页边界/首行末行四触发跨章。
    #[test]
    fn chapter_boundary_triggers() {
        let chs = vec![
            Chapter {
                index: 1,
                item_id: "a".into(),
                title: "一".into(),
            },
            Chapter {
                index: 2,
                item_id: "b".into(),
                title: "二".into(),
            },
        ];
        let mut rd = Reader::new("b".into(), chs);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rd.zen = true;
        let h = 24u16;
        let view = rd.view_h(h);
        // 最后一页 → 下章（scroll=0）
        rd.scroll = 100 - view;
        apply_action(Action::PageFlip(1), &mut rd, h);
        assert_eq!(rd.cur, 1, "最后一页→下章");
        assert_eq!(rd.scroll, 0);
        assert!(rd.need_load);
        // 第一页 ← 上章（pending_end → settle 落章尾）
        rd.need_load = false;
        rd.cur = 1;
        rd.scroll = 0;
        apply_action(Action::PageFlip(-1), &mut rd, h);
        assert_eq!(rd.cur, 0, "第一页←上章");
        assert!(rd.pending_end);
        rd.lines = (0..80).map(|i| Line::from(format!("M{i}"))).collect();
        settle_pending(&mut rd, h);
        assert_eq!(rd.scroll as usize, 80 - view as usize, "落章尾末页");
        assert!(!rd.pending_end);
        // 首行↑ 触发上章
        rd.cur = 1;
        rd.scroll = 0;
        rd.pending_end = false;
        rd.need_load = false;
        scroll_by(&mut rd, -1, h);
        assert_eq!(rd.cur, 0, "首行↑上章");
        assert!(rd.pending_end);
        settle_pending(&mut rd, h);
        // 末行↓：滚到本章底自动下章（small）
        rd.cur = 0;
        rd.scroll = 0;
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        scroll_by(&mut rd, i32::MAX / 2, h); // 到底
        scroll_by(&mut rd, 1, h); // small 到底 → 下章
        assert_eq!(rd.cur, 1, "末行↓下章");
        assert!(rd.need_load);
        // 107⑤：PageFlip(-1) 首页跨章必须清 paras/cursor（防 pos>total 如 21/19行）
        rd.cur = 1;
        rd.scroll = 0;
        rd.need_load = false;
        rd.lines = (0..30).map(|i| Line::from(format!("N{i}"))).collect();
        rebuild_paras(&mut rd);
        rd.cursor = 5;
        apply_action(Action::PageFlip(-1), &mut rd, h);
        assert_eq!(rd.cur, 0, "首页 Left→上章");
        assert!(rd.paras.is_empty(), "跨章应清旧章 paras");
        assert_eq!(rd.cursor, 0, "跨章应清 cursor");
        assert!(rd.pending_end, "PageFlip(-1) 跨章挂 pending_end");
    }

    /// 107⑥⑦：PrevCh 落章尾；CursorMove 首段↑ / 末段↓边界跨章。
    #[test]
    fn prevch_and_cursor_boundary() {
        let chs = vec![
            Chapter {
                index: 1,
                item_id: "a".into(),
                title: "一".into(),
            },
            Chapter {
                index: 2,
                item_id: "b".into(),
                title: "二".into(),
            },
        ];
        let mut rd = Reader::new("b".into(), chs);
        rd.zen = true;
        let h = 24u16;
        let view = rd.view_h(h) as usize;
        // ⑥ PrevCh（<）→ 上章且挂 pending_end（settle 落章尾）
        rd.cur = 1;
        rd.scroll = 0;
        apply_action(Action::PrevCh, &mut rd, h);
        assert_eq!(rd.cur, 0, "PrevCh→上章");
        assert!(rd.pending_end, "PrevCh 应挂 pending_end 落章尾");
        rd.lines = (0..80).map(|i| Line::from(format!("M{i}"))).collect();
        settle_pending(&mut rd, h);
        assert_eq!(rd.scroll as usize, 80 - view, "settle 落章尾末页");
        // ⑦ 首页首段再 ↑ → 上章（落章尾）
        rd.cur = 1;
        rd.scroll = 0;
        rd.pending_end = false;
        rd.need_load = false;
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        rd.cursor = 0;
        apply_action(Action::CursorMove(-1), &mut rd, h);
        assert_eq!(rd.cur, 0, "首段↑→上章");
        assert!(rd.pending_end, "首段↑挂 pending_end");
        // ⑦ 末页末段再 ↓ → 下章（落章首）
        rd.cur = 0;
        rd.scroll = 0;
        rd.pending_end = false;
        rd.need_load = false;
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        rd.cursor = rd.paras.len() - 1;
        rd.scroll = (100 - view) as u16;
        apply_action(Action::CursorMove(1), &mut rd, h);
        assert_eq!(rd.cur, 1, "末段↓→下章");
        assert!(rd.need_load);
    }

    /// 107②③④：行号跟光标段；恢复对齐视窗顶段（按键不跳页）；zen 切换 clamp。
    #[test]
    fn line_cursor_restore_zen_clamp() {
        let chs = vec![
            Chapter {
                index: 1,
                item_id: "a".into(),
                title: "一".into(),
            },
            Chapter {
                index: 2,
                item_id: "b".into(),
                title: "二".into(),
            },
        ];
        let mut rd = Reader::new("t".into(), chs);
        // 50 段×(1 行+空行)=100 行，段 i 起始行 2i
        rd.lines = (0..50)
            .flat_map(|i| [Line::from(format!("L{i}")), Line::default()])
            .collect();
        rebuild_paras(&mut rd);
        assert_eq!(rd.paras.len(), 50);
        // ② 行号：光标=末段 → 50/50 满（120：段间空行不计数，只数 50 内容行），scroll 仍 0
        rd.scroll = 0;
        rd.cursor = rd.paras.len() - 1;
        let s = fs_text(&rd, 80);
        assert!(
            s.contains("50/50"),
            "末段行号应 50/50 满（空行不计），got {s}"
        );
        let z = fs_text(&rd, 80);
        assert!(z.contains("50/50"), "底框状态同语义，got {z}");
        // ③ 恢复 scroll 后 align：光标对齐视窗顶段，按键 ↓ 不跳回第一页
        rd.scroll = 50;
        align_cursor_to_view(&mut rd);
        assert!(rd.paras[rd.cursor].end > 50, "光标段应覆盖视窗顶");
        apply_action(Action::CursorMove(1), &mut rd, 24);
        assert!(rd.scroll > 0, "按键不应跳回第一页，scroll={}", rd.scroll);
        // ④ 切 zen：normal(tail_blank=1) view=20 → max=80；构造越界 scroll=90 → clamp ≤80
        rd.zen = false;
        rd.tail_blank = 1;
        rd.cursor = 0;
        rd.scroll = 90;
        apply_action(Action::ToggleZen, &mut rd, 24);
        assert!(
            (rd.scroll as usize) <= 100 - rd.view_h(24) as usize,
            "切 zen 应 clamp scroll，got {}",
            rd.scroll
        );
    }

    /// 103 步骤4 + 107⑨：view_h 与渲染区一致（zen=屏-4；normal=屏-3-tail，状态挪底框）。
    #[test]
    fn view_h_matches_render() {
        let mut rd = Reader::new("t".into(), vec![]);
        rd.zen = true;
        assert_eq!(rd.view_h(24), 20);
        rd.zen = false;
        rd.tail_blank = 1;
        assert_eq!(rd.view_h(24), 20);
        rd.tail_blank = 0;
        assert_eq!(rd.view_h(24), 21);
        assert_eq!(rd.view_h(1), 1); // 不下溢
    }

    /// 103 步骤4：PageFlip 整页步长=视窗高（页边界不跳行）。
    #[test]
    fn page_flip_steps_by_view() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "t".into(),
        }];
        let mut rd = Reader::new("b".into(), chs);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rd.zen = true;
        let h = 24u16;
        let view = rd.view_h(h) as usize;
        apply_action(Action::PageFlip(1), &mut rd, h);
        assert_eq!(rd.scroll as usize, view, "正翻一步=视窗高");
        apply_action(Action::PageFlip(-1), &mut rd, h);
        assert_eq!(rd.scroll, 0);
        // 末页 clamp 不越界
        apply_action(Action::PageFlip(99), &mut rd, h);
        assert_eq!(rd.scroll as usize, 100 - view);
    }

    #[test]
    fn nav_w_scales_with_screen() {
        // 134d：改测纯函数 util::nav_width（nav_w 另含终端尺寸与 override，环境相关）
        // 12l 黄金分割 base=宽×0.382（+宽高比修正保留）
        use crate::util::nav_width;
        assert_eq!(nav_width(48, 40, 0), 23, "窄屏竖高 18×1.3≈23");
        assert_eq!(nav_width(80, 24, 0), 31, "标准比例 80×0.382≈31");
        assert_eq!(nav_width(120, 40, 0), 46, "120 列标准比例 46");
        assert_eq!(nav_width(200, 30, 0), 53, "宽扁 76×0.7≈53");
        assert!(
            nav_width(48, 40, 0) < nav_width(80, 24, 0),
            "单调（同比例）"
        );
        assert_eq!(nav_width(80, 24, 30), 30, "override 固定");
    }

    /// 103 步骤2：content_width 对称吃 gutter（框线 2 + 左右各 g；normal 另扣 nav_w 目录栏）。
    #[test]
    fn content_width_gutter_pad() {
        let mut rd = Reader::new("t".into(), vec![]);
        rd.gutter = 1;
        rd.zen = false;
        assert_eq!(rd.content_width(80), 80 - (nav_w(80) + 4));
        rd.zen = true;
        assert_eq!(rd.content_width(80), 80 - 4);
        rd.gutter = 2;
        assert_eq!(rd.content_width(80), 80 - 6);
    }

    use super::*;

    /// 测试辅助：三段拼回单串（沿用旧 contains 断言语义）。
    fn fs_text(rd: &Reader, w: u16) -> String {
        let (b, f, p) = frame_status_fit(rd, w);
        format!("{b}{f}{p}")
    }
    use crossterm::event::KeyCode;

    #[test]
    fn wrap_with_imgs_marker_and_text() {
        // 无工具环境（CI）：图片行→占位；普通行照常折行
        let raw = "前文\n{{IMG:/rel/x.png}}\n后文";
        let (lines, imgs) = wrap_with_imgs("b1", raw, 40);
        let joined: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("[图片: /rel/x.png]"), "got: {joined:?}");
        assert!(
            joined.contains("前文") && joined.contains("后文"),
            "got: {joined:?}"
        );
        // 图块区间记录（77：供 i 键聚焦）
        assert_eq!(imgs.len(), 1, "got: {imgs:?}");
        let (s, e, url) = &imgs[0];
        assert_eq!(url, "/rel/x.png");
        assert!(*s < *e && *e <= lines.len());
        assert_eq!(lines[*s].to_string(), "[图片: /rel/x.png]");
        // 无标记时与 wrap_text 行数一致
        let (a, ia) = wrap_with_imgs("b1", "甲乙丙\n丁戊", 40);
        let b = wrap_text("甲乙丙\n丁戊", 40, 1);
        assert_eq!(a.len(), b.len());
        assert!(ia.is_empty());
    }

    /// 34a：para_gap=3 段间恰 3 空行（收敛：4 连换行不叠加）。
    #[test]
    fn wrap_para_gap_three() {
        let l3 = wrap_text("段A\n\n\n\n段B", 40, 3);
        // 段A(1行)+3空行+段B(1行)+3尾空行=8
        assert_eq!(l3.len(), 8);
        let l1 = wrap_text("段A\n\n段B", 40, 1);
        assert_eq!(l1.len(), 4);
        // 段内多行不受 gap 影响：段A 2 行(宽10) + 3 空 + 段B
        let l2 = wrap_text("一二三四五六七八九十甲乙\n\n段B", 10, 3);
        assert_eq!(l2.len(), 2 + 3 + 1 + 3);
    }

    #[test]
    fn img_focus_key_and_draw() {
        let mut rd = Reader::new("书名".into(), Vec::new());
        rd.raw = "前文\n{{IMG:/rel/x.png}}\n后文".to_string();
        let (lines, imgs) = wrap_with_imgs(&rd.book_id, &rd.raw, 60);
        rd.lines = lines;
        rd.imgs = imgs;
        rd.scroll = 0;
        rd.focus = Focus::Content;
        // i → 聚焦第一张图
        let act = on_key(KeyCode::Char('i'), &rd, 24);
        let Action::FocusImg(url) = act else {
            panic!("expected FocusImg")
        };
        assert_eq!(url, "/rel/x.png");
        // 聚焦态 q → 返回正文而非退出
        rd.img_focus = Some(url);
        assert!(matches!(
            on_key(KeyCode::Char('q'), &rd, 24),
            Action::CloseImg
        ));
        assert!(matches!(
            on_key(KeyCode::Char('i'), &rd, 24),
            Action::CloseImg
        ));
        // 应用后 img_focus 生效
        let quit = apply_action(Action::FocusImg("/rel/x.png".into()), &mut rd, 24);
        assert!(!quit);
        assert_eq!(rd.img_focus.as_deref(), Some("/rel/x.png"));
        // 聚焦态全屏渲染（TestBackend）
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                if let Some(u) = rd.img_focus.clone() {
                    draw_img_focus(f, &rd.book_id, &u, &rd.theme);
                }
            })
            .unwrap();
        let content = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol().to_string())
            .collect::<String>();
        let content = content.replace(' ', "");
        assert!(
            content.contains("放大"),
            "聚焦面板标题缺失: got {content:?}"
        );
        assert!(
            content.contains("图片") || content.contains("返回"),
            "got {content:?}"
        );
        // 关闭
        apply_action(Action::CloseImg, &mut rd, 24);
        assert!(rd.img_focus.is_none());
    }

    #[test]
    fn wrap_chinese_by_width() {
        // 宽度下限 20：宽 10 被抬到 20 列；段首缩进 4 半角 → 4+8*2=20 列
        let lines = wrap_text("一二三四五六七八九十", 10, 1);
        assert_eq!(lines[0].to_string(), "    一二三四五六七八");
        assert_eq!(lines[1].to_string(), "九十");
        // 真实宽 24：首行 4 缩进+10 字=24；续行 12 字；30 字 = 10+12+8 + 段尾空行
        let lines = wrap_text(&"一".repeat(30), 24, 1);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].to_string(), format!("    {}", "一".repeat(10)));
        assert_eq!(lines[1].to_string(), "一".repeat(12));
        assert_eq!(lines[2].to_string(), "一".repeat(8));
        assert_eq!(lines[3].to_string(), "");
    }

    /// 11：strip_html 对番茄空 `<p></p>` 产 4 连换行 → 段间只保留恰好 1 空行。
    #[test]
    fn wrap_merges_consecutive_blank_lines() {
        // 4 连换行：段间恰 1 空行（末段段尾空行是设计）
        let lines = wrap_text("段A\n\n\n\n段B", 40, 1);
        assert_eq!(lines.len(), 4, "段A+1空行+段B+段尾: {:?}", lines);
        assert_eq!(lines[0].to_string(), "    段A");
        assert_eq!(lines[1].to_string(), "");
        assert_eq!(lines[2].to_string(), "    段B");
        assert_eq!(lines[3].to_string(), "");
        // 单空行段间保持 1 行
        let lines = wrap_text("段A\n\n段B", 40, 1);
        assert_eq!(lines.len(), 4);
        // 段尾多空行合并为 1（页尾 tail_blank 由渲染另加）
        let lines = wrap_text("段A\n\n\n", 40, 1);
        assert_eq!(lines.len(), 2, "段A+1空行: {:?}", lines);
        // 2 空段（3 连换行）也收口
        let lines = wrap_text("段A\n\n\n段B", 40, 1);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[1].to_string(), "");
    }

    /// 83：目录选中行恒显选择箭头 + 章题头部完整（m0085-1）。
    #[test]
    fn startup_modes_from_config() {
        let mut rd = Reader::new("t".into(), Vec::new());
        let mut cfg = Config::default();
        apply_startup_modes(&mut rd, &cfg);
        assert!(!rd.zen, "默认 normal 不应 zen");
        cfg.ui_view_mode = "zen".into();
        apply_startup_modes(&mut rd, &cfg);
        assert!(rd.zen, "zen 启动");
    }

    #[test]
    fn toc_selected_row_shows_arrow_and_full_title() {
        use ratatui::{backend::TestBackend, Terminal};
        let chs = vec![
            Chapter {
                index: 1,
                item_id: "a".into(),
                title: "第171章 前章标题".into(),
            },
            Chapter {
                index: 2,
                item_id: "b".into(),
                title: "第172章 编外也是编".into(),
            },
            Chapter {
                index: 3,
                item_id: "c".into(),
                title: "第173章 很长很长的章题后面还有更多".into(),
            },
        ];
        let mut rd = Reader::new("书".into(), chs);
        rd.focus = Focus::Nav;
        let area = ratatui::layout::Rect {
            x: 0,
            y: 0,
            width: 28,
            height: 10,
        };
        // sel≠cur：选中行带 ▸ 箭头 + 章题头完整
        rd.sel = 1;
        rd.cur = 0;
        let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
        term.draw(|f| draw_toc(f, &rd, area)).unwrap();
        let buf = term.backend().buffer().clone();
        // 取 inner（去左右边框），全角归一化去空格
        let row: String = (1..27u16)
            .map(|x| buf[(x, 2u16)].symbol().to_string())
            .collect();
        let row: String = row.chars().filter(|c| *c != ' ').collect();
        assert!(row.starts_with('▸'), "选中行缺选择箭头: {row:?}");
        assert!(
            row.contains("第172章编外也是编"),
            "选中行章题不完整: {row:?}"
        );
        // sel==cur：▶ 箭头保留
        rd.sel = 2;
        rd.cur = 2;
        let mut term2 = Terminal::new(TestBackend::new(80, 12)).unwrap();
        term2.draw(|f| draw_toc(f, &rd, area)).unwrap();
        let buf2 = term2.backend().buffer().clone();
        let row2: String = (1..27u16)
            .map(|x| buf2[(x, 3u16)].symbol().to_string())
            .collect();
        let row2: String = row2.chars().filter(|c| *c != ' ').collect();
        assert!(row2.starts_with('▶'), "sel==cur 应显 ▶: {row2:?}");
        assert!(row2.contains("第173章"), "章题头缺失: {row2:?}");
    }

    /// 分栏面板标题与焦点切换渲染（m2816 视觉打磨回归）。
    #[test]
    fn draw_normal_renders_panel_titles() {
        use ratatui::{backend::TestBackend, Terminal};
        let chs = vec![
            Chapter {
                index: 1,
                item_id: "a".into(),
                title: "一".into(),
            },
            Chapter {
                index: 2,
                item_id: "b".into(),
                title: "二".into(),
            },
        ];
        let mut rd = Reader::new("书名".into(), chs);
        rd.lines = wrap_text("正文测试内容", 40, 1);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        fn grab(term: &mut Terminal<TestBackend>, rd: &Reader) -> String {
            term.draw(|f| draw(f, rd)).unwrap();
            // TestBackend 全角字占双 cell（字+空格），归一化去空格再断言
            term.backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
                .chars()
                .filter(|c| *c != ' ')
                .collect()
        }
        // 焦点在正文：两面板标题都在
        let t1 = grab(&mut term, &rd);
        assert!(t1.contains("目录"), "缺目录标题: {t1:?}");
        assert!(t1.contains("正文"), "缺正文标题: {t1:?}");
        // 焦点切目录：标题保持（差分渲染下整 buffer 仍含）
        rd.focus = Focus::Nav;
        let t2 = grab(&mut term, &rd);
        assert!(t2.contains("目录") && t2.contains("正文"));
        // zen 模式藏面板
        rd.zen = true;
        let t3 = grab(&mut term, &rd);
        assert!(!t3.contains("目录"), "zen 不应有目录面板");
    }

    /// 107⑨：底框状态宽度自适应——每级总宽 ≤ 给定宽，绝不卡半截。
    /// 112③ 接线：PageFlip/PrevCh/NextCh 置 flip_anim（loop 消费走水平过渡）
    #[test]
    fn page_flip_sets_flip_anim() {
        let chs = vec![
            Chapter {
                index: 1,
                item_id: "a".into(),
                title: "一".into(),
            },
            Chapter {
                index: 2,
                item_id: "b".into(),
                title: "二".into(),
            },
        ];
        let mut rd = Reader::new("t".into(), chs);
        rd.lines = (0..40).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        rd.scroll = 0;
        rd.flip_anim = None;
        apply_action(Action::PageFlip(1), &mut rd, 20);
        assert_eq!(rd.flip_anim, Some((0, 1)), "右翻应记方向+1");
        rd.flip_anim = None;
        apply_action(Action::PageFlip(-1), &mut rd, 20);
        assert_eq!(rd.flip_anim.map(|(_, d)| d), Some(-1), "左翻应记方向-1");
        rd.flip_anim = None;
        apply_action(Action::NextCh, &mut rd, 20);
        assert_eq!(rd.flip_anim.map(|(_, d)| d), Some(1), "NextCh 方向+1");
        assert!(rd.need_load);
        rd.need_load = false;
        rd.flip_anim = None;
        apply_action(Action::PrevCh, &mut rd, 20);
        assert_eq!(rd.flip_anim.map(|(_, d)| d), Some(-1), "PrevCh 方向-1");
        rd.flip_anim = None;
        rd.scroll = 0;
        apply_action(Action::Scroll(5), &mut rd, 20);
        assert!(rd.flip_anim.is_none(), "滚动不应触发翻页动画");
    }

    #[test]
    fn flip_off_easeout_decel() {
        // 128（m0259 ease-out）：首帧推进大、逐帧递减、末帧收敛（体感快而稳）
        let (w, frames) = (100u16, 8u16);
        let offs: Vec<u16> = (1..frames).map(|k| flip_off(w, k, frames)).collect();
        // 匀速值对照：首帧大步（ease-out 快于匀速）
        let linear1 = w / frames; // 匀速首帧（k=1）
        assert!(
            offs[0] as i32 > linear1 as i32,
            "首帧应快于匀速（体感快）: {} vs {}",
            offs[0],
            linear1
        );
        // 相邻推进量：首大尾小递减（起步大步、尾段平滑收敛）
        let d: Vec<i32> = offs
            .windows(2)
            .map(|w2| i32::from(w2[1]) - i32::from(w2[0]))
            .collect();
        assert!(d.iter().all(|&v| v > 0), "每帧仍推进: {d:?}");
        assert!(
            d.windows(2).all(|w2| w2[0] >= w2[1]),
            "推进量递减（ease-out 减速）: {d:?}"
        );
        assert!(offs.iter().all(|&o| o < w), "不越界: {offs:?}");
    }

    #[test]
    fn line_pos_excludes_render_blank_lines() {
        // 120（m0162）：段间空行为渲染插入——行号只数非空内容行，
        // 下移一段跨过空行行号 +1 而非 +2。
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("t".into(), chs);
        rd.lines = vec![
            Line::from("内容A"),
            Line::default(), // 段间空行（渲染插入）
            Line::from("内容B"),
            Line::default(),
            Line::from("内容C"),
            Line::default(), // 文末尾空行
        ];
        rebuild_paras(&mut rd);
        assert_eq!(rd.paras.len(), 3, "3 内容段");
        // total = 3（空行不计）
        rd.cursor = 0;
        assert_eq!(read_pos(&rd), (1, 3), "段0 → 内容行 1/3");
        rd.cursor = 1;
        assert_eq!(read_pos(&rd), (2, 3), "段1 → 跨空行只 +1 → 2/3");
        rd.cursor = 2;
        assert_eq!(read_pos(&rd), (3, 3), "末段 → 3/3 满");
    }

    /// m1413① marquee：短文本原样；超宽截到 avail 内；滚动相位不同窗口不同。
    #[test]
    fn marquee_scrolls_and_clips() {
        assert_eq!(marquee("短", 20, 0), "短", "短文本原样");
        // 非周期文本（纯重复文本对相位不敏感：相位差为周期倍数时窗口相同）
        let long: String = (0..20).map(|i| format!("第{i}段错误详情")).collect();
        let w0 = marquee(&long, 30, 0);
        assert!(
            Span::raw(w0.clone()).width() <= 30,
            "窗口应限宽 ≤30，实得 {} 列: {w0}",
            Span::raw(w0.clone()).width()
        );
        let w1 = marquee(&long, 30, 40);
        assert_ne!(w0, w1, "不同相位窗口应不同（滚动）");
        // 循环连续：窗口应取自原文（非截断尾）
        let head: String = w0.chars().take(4).collect();
        assert!(long.contains(&head), "窗口应来自原文: {head}");
    }

    /// m1413② 底框进度位换 TTS bar：TTS toast → p 段含 dash+⚠，非 TTS 走原进度。
    #[test]
    fn frame_status_line_tts_bar_replaces_progress() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("测试书名".into(), chs);
        rd.lines = (0..10).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        // 非 TTS：原进度
        let plain = frame_status_line(&rd, 60);
        assert!(!plain.spans[3].content.contains("⚠"), "非 TTS 不应有 bar");
        // m1414：TTS 时 status 仍是章行进度（bar 挪顶框右上角，不占底框）
        rd.msg = "TTS: 倍速 1.25×".into();
        let st = frame_status_line(&rd, 60);
        assert!(
            !st.spans[3].content.contains("⚠"),
            "status 不应含 bar: {}",
            st.spans[3].content
        );
        assert!(st.spans[0].content.contains("测试书名"), "书名保留");
        // 顶框右上角 bar：status 同款 ---- 包围 + toast（去 TTS: 前缀）
        let bar = tts_bar_line(&rd, 40).expect("TTS 态应有顶框 bar");
        // 163⑪ 两段式：交接空格 + ---- + toast 段 + ---- + 交接空格（本场景
        // 无进度头 head 空 → 5 span；有进度头 6 span）
        let t: String = bar.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(bar.spans.len(), 5, "bar 应 5 span（两段式无进度头）");
        assert!(
            t.starts_with(" ---- ") && t.ends_with(" ---- "),
            "bar 应 ---- 包围且两端交接空格: {t:?}"
        );
        assert!(
            t.contains("倍速 1.25×") && !t.contains("\u{26a0}"),
            "倍速 toast 无图标(m1418): {t}"
        );
        // 非 TTS：无 bar
        rd.msg.clear();
        assert!(tts_bar_line(&rd, 40).is_none(), "非 TTS 无 bar");
    }

    #[test]

    fn frame_status_line_padding_and_style() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("测试书名".into(), chs);
        rd.lines = (0..10).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        rd.status_book_style = crate::util::parse_style_spec("#5f87ff,reverse");
        let line = frame_status_line(&rd, 60);
        let first = line.spans.first().expect("应有首 span");
        // m1411：书名两旁空格并入高亮块（与上框 ` {章名} ` 对齐）
        assert_eq!(
            first.content.as_ref(),
            " 测试书名 ",
            "m1411 书名块含两旁空格"
        );
        assert_eq!(
            first.style.bg,
            Some(ratatui::style::Color::Rgb(0x5f, 0x87, 0xff)),
            "书名块应高亮（bg）"
        );
        // ③ 进度带 ---- 装饰、⑥① 尾 1 空格、163⑪ 行尾 ?（结构 5→6 span）
        assert_eq!(line.spans.len(), 6, "m1411 结构应 6 span（含 ? 常驻）");
        assert_eq!(
            line.spans[4].content.as_ref(),
            " ",
            "115⑥① 进度右 1 空格（贴 ┘ 前）"
        );
        assert_eq!(line.spans[5].content.as_ref(), "?", "163⑪ 行尾 ? 常驻");
        let p = line.spans[3].content.as_ref();
        assert!(
            p.starts_with("---- ") && p.ends_with(" ----"),
            "进度应 ---- 装饰: {p}"
        );
        assert!(
            p.contains("1/1章") && p.contains("段"),
            "进度含章段(m1420): {p}"
        );
    }

    /// 115①⑤：行字优先保住 + dash 4→0 逐级收紧且 dash=0 仍留空格。
    #[test]
    fn frame_status_row_and_dash_shrink() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        // 超长书名逼迫压缩
        let mut rd = Reader::new("书".repeat(60), chs);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        // ① 115⑥ 重要度链：超长书名 60 宽 → 先删行号（P1）保书名（截书名在删行号之后）
        let (b, fill, p) = frame_status_fit(&rd, 60);
        assert!(p.contains("1/1章"), "60 宽保章节: {p}");
        assert!(!p.contains("段"), "段号先于书名牺牲（m0138 链）: {p}");
        assert!(!b.is_empty(), "60 宽书名保留: {b:?}");
        assert!(!fill.is_empty(), "填充不应为空");
        // ② 宽度递减：每档渲染总宽不超 width（1+书名+1+fill+1+p+1 ≤ w）
        let wcalc = |s: &str| Span::raw(s.to_string()).width() as u16;
        for w in [60u16, 52, 46, 42, 40, 38, 36, 34, 32] {
            let (b, fill, p) = frame_status_fit(&rd, w);
            let total = 4 + wcalc(&b) + wcalc(&fill) + wcalc(&p);
            assert!(total <= w, "w={w} 总宽 {total} 溢出: {b:?}|{fill}|{p}");
        }
        // ⑤ dash=0 仍保留空格（prog 两侧各 1）
        let (_, _, p0) = frame_status_fit(&rd, 32);
        let trimmed = p0.trim();
        assert!(
            p0.starts_with(' ') && p0.ends_with(' '),
            "dash=0 仍留空格: {p0:?}"
        );
        assert!(
            !trimmed.starts_with('-') && !trimmed.ends_with('-'),
            "无 dash 残留: {p0:?}"
        );
        // ① 115⑥ 链：30 宽 → 删行号后截书名（行号先于书名牺牲）
        let (b, fill, p) = frame_status_fit(&rd, 30);
        assert!(p.contains("1/1章") && !p.contains("段"), "30 宽删段号: {p}");
        assert!(!b.is_empty(), "30 宽保留书名（截）: {b:?}");
        assert!(!fill.is_empty(), "30 宽 fill 应在: {p}");
        // 极窄：书名最后牺牲（只留章节显示，m0138）
        let (b8, _, p8) = frame_status_fit(&rd, 10);
        assert!(b8.is_empty(), "10 宽应删书名: {b8:?} {p8}");
        assert!(p8.contains("1/1章"), "10 宽保章节: {p8}");
    }

    #[test]
    fn dim_line_adds_dim_modifier() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("测试书名".into(), chs);
        rd.lines = (0..3).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        let l = frame_status_line(&rd, 60);
        let d = dim_line(l);
        assert!(d.spans.len() >= 5, "132p 结构不丢 span: {}", d.spans.len());
        for (i, s) in d.spans.iter().enumerate() {
            assert!(
                s.style.add_modifier.contains(ratatui::style::Modifier::DIM),
                "span{i} 应叠 DIM"
            );
        }
        // 焦点色不被覆盖：书名高亮 bg 仍在
        let book = d
            .spans
            .iter()
            .find(|s| !s.content.to_string().trim().is_empty() && s.content.as_ref() != " ")
            .expect("有书名 span");
        let _ = book;
    }

    #[test]
    fn frame_status_empty_title_dashes() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new(String::new(), chs);
        rd.lines = (0..5).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        let (book, _, p) = frame_status_fit(&rd, 60);
        assert_eq!(book, "---------", "132a⑧ 无源名才 dash 占位");
        assert!(p.contains("1/1章"), "进度不受影响: {p}");
        // m0685 拍板 show file name：有源名回显文件名
        rd.src_file = "我爱学习.txt".into();
        let (book2, _, _) = frame_status_fit(&rd, 60);
        assert_eq!(book2, "我爱学习.txt", "132a⑧ 空书名回显文件名");
    }

    #[test]
    fn frame_status_fit_never_truncates() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一个非常长的章节标题用来测试压缩".into(),
        }];
        let mut rd = Reader::new("超长书名测试用例：某某某小说的完整标题".into(), chs);
        rd.lines = (0..50)
            .map(|i| Line::from(format!("第{i}行内容")))
            .collect();
        rebuild_paras(&mut rd); // 147：段数进度需 paras
                                // 各宽度档：输出显示宽 ≤ 宽度
        for w in [0u16, 5, 10, 16, 24, 40, 80, 200] {
            let s = fs_text(&rd, w);
            let got = Span::raw(s.as_str()).width() as u16;
            assert!(got <= w, "width={w} 时输出宽 {got} 超限: {s:?}");
        }
        // 极宽 → 全量：左书名 + ─填充 + 右进度（109 左右分栏）
        let full = fs_text(&rd, 200);
        assert!(full.contains("超长书名"), "全量应含书名: {full}");
        assert!(full.contains("1/1章"), "全量应含章进度: {full}");
        assert!(full.contains("1/1段"), "全量应含段进度(m1420): {full}");
        assert!(full.contains('─'), "全量应含─填充: {full}");
        // 中宽 → 书名截断（尾部截掉）仍含章进度
        let mid = fs_text(&rd, 30);
        let mw = Span::raw(mid.as_str()).width() as u16;
        assert!(mw <= 30, "30 宽仍不超: {mw} {mid:?}");
        assert!(!mid.contains("完整标题"), "30 宽应截书名尾: {mid}");
        assert!(mid.contains('章'), "30 宽应保留章进度: {mid}");
        // 极窄 → 极简章进度，不 panic 不超宽
        let tiny = fs_text(&rd, 3);
        let tw = Span::raw(tiny.as_str()).width();
        assert!(tw <= 3, "极窄仍不超: {tw} {tiny:?}");
    }

    /// 107⑨：框标题=章题（书名挪底框）、状态行进底框、顶行位置渲染正文。
    #[test]
    fn frame_layout_title_and_status() {
        use ratatui::{backend::TestBackend, Terminal};
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "第一章试炼".into(),
        }];
        let mut rd = Reader::new("超长书名甲乙丙".into(), chs);
        rd.lines = (0..50).map(|i| Line::from(format!("正文{i:02}"))).collect();
        rebuild_paras(&mut rd);
        rd.focus = Focus::Content;
        let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
        // TestBackend 全角字占双 cell（字+空格），归一化去空格再断言
        let grab = |term: &mut Terminal<TestBackend>, y: u16| -> String {
            let buf = term.backend().buffer();
            let s: String = (0..60u16).map(|x| buf[(x, y)].symbol()).collect();
            s.replace(' ', "")
        };
        term.draw(|f| draw_content(f, &rd, f.area())).unwrap();
        // 顶行框标题=章题，不含书名
        let top = grab(&mut term, 0);
        assert!(top.contains("第一章试炼"), "框标题应=章题: {top:?}");
        assert!(!top.contains("超长书名"), "框标题不应含书名: {top:?}");
        // 行1=呼吸空行（无状态行）；正文从行2起
        assert!(
            !grab(&mut term, 1).contains("章"),
            "顶行状态应挪走: {:?}",
            grab(&mut term, 1)
        );
        assert!(
            grab(&mut term, 2).contains("正文00"),
            "正文应从行2起: {:?}",
            grab(&mut term, 2)
        );
        // 底行状态含书名 + 章进度
        let bot = grab(&mut term, 15);
        assert!(bot.contains("超长书名甲乙丙"), "底框应含书名: {bot:?}");
        assert!(bot.contains("1/1章"), "底框应含章进度: {bot:?}");
        // zen：标题=章题去书名，书名进底框
        rd.zen = true;
        term.draw(|f| draw_zen(f, &rd)).unwrap();
        let ztop = grab(&mut term, 0);
        let zbot = grab(&mut term, 15);
        assert!(ztop.contains("第一章试炼"), "zen 标题应=章题: {ztop:?}");
        assert!(!ztop.contains("超长书名"), "zen 标题不应含书名: {ztop:?}");
        assert!(
            zbot.contains("超长书名甲乙丙"),
            "zen 底框应含书名: {zbot:?}"
        );
    }

    #[test]
    fn key_bindings_content() {
        let rd = Reader::new("t".into(), vec![]);
        let h = 24;
        assert!(matches!(on_key(KeyCode::Char('q'), &rd, h), Action::Quit));
        // 91 新键位：j/k/↑↓ = 段落光标
        assert!(matches!(
            on_key(KeyCode::Char('j'), &rd, h),
            Action::CursorMove(1)
        ));
        assert!(matches!(
            on_key(KeyCode::Char('k'), &rd, h),
            Action::CursorMove(-1)
        ));
        assert!(matches!(
            on_key(KeyCode::Down, &rd, h),
            Action::CursorMove(1)
        ));
        assert!(matches!(
            on_key(KeyCode::Up, &rd, h),
            Action::CursorMove(-1)
        ));
        // <> 切章各司其职（m1178 去 n/p 冗余：n 空、p=TtsToggle）
        assert!(matches!(on_key(KeyCode::Char('>'), &rd, h), Action::NextCh));
        assert!(matches!(on_key(KeyCode::Char('<'), &rd, h), Action::PrevCh));
        assert!(matches!(
            on_key(KeyCode::Char('n'), &rd, h),
            Action::Scroll(0)
        ));
        assert!(matches!(
            on_key(KeyCode::Char('p'), &rd, h),
            Action::TtsToggle
        ));
        // ,. 翻 2/3、1/2 页；左右整页
        assert!(matches!(on_key(KeyCode::Char(','), &rd, h), Action::Scroll(d) if d < 0));
        assert!(matches!(on_key(KeyCode::Char('.'), &rd, h), Action::Scroll(d) if d > 0));
        assert!(matches!(
            on_key(KeyCode::Left, &rd, h),
            Action::PageFlip(-1)
        ));
        assert!(matches!(
            on_key(KeyCode::Right, &rd, h),
            Action::PageFlip(1)
        ));
        // 33c 键位（m1172-m1178）：t/Enter=选段播放、p=暂停、T=目录；space 放大已移除
        assert!(matches!(
            on_key(KeyCode::Char('t'), &rd, h),
            Action::TtsPlayFrom
        ));
        assert!(matches!(
            on_key(KeyCode::Enter, &rd, h),
            Action::TtsPlayFrom
        ));
        assert!(matches!(
            on_key(KeyCode::Char('p'), &rd, h),
            Action::TtsToggle
        ));
        assert!(matches!(
            on_key(KeyCode::Char('T'), &rd, h),
            Action::FocusToc
        ));
        // m1178 一键一职：n/p 不再是切章别名
        assert!(matches!(
            on_key(KeyCode::Char('n'), &rd, h),
            Action::Scroll(0)
        ));
        assert!(matches!(
            on_key(KeyCode::Char(' '), &rd, h),
            Action::Scroll(0)
        ));
        assert!(matches!(
            on_key(KeyCode::Char('z'), &rd, h),
            Action::ToggleZen
        ));
        assert!(matches!(on_key(KeyCode::Tab, &rd, h), Action::ToggleFocus));
        assert!(matches!(on_key(KeyCode::Esc, &rd, h), Action::FocusToc));
        // m1403②⑥：t 未播放=开播、播放中=退出；Enter 开播/重播；() 段跳、[] 倍速、9/0 音量
        assert!(matches!(
            on_key(KeyCode::Char('t'), &rd, h),
            Action::TtsPlayFrom
        ));
        assert!(matches!(
            on_key(KeyCode::Char('('), &rd, h),
            Action::TtsSeek(-1)
        ));
        assert!(matches!(
            on_key(KeyCode::Char(')'), &rd, h),
            Action::TtsSeek(1)
        ));
        assert!(matches!(
            on_key(KeyCode::Char('['), &rd, h),
            Action::SpeedAdj(-1)
        ));
        assert!(matches!(
            on_key(KeyCode::Char(']'), &rd, h),
            Action::SpeedAdj(1)
        ));
        assert!(matches!(
            on_key(KeyCode::Char('9'), &rd, h),
            Action::VolAdj(-1)
        ));
        // 145：r=回到正在听的段所在页
        assert!(matches!(
            on_key(KeyCode::Char('r'), &rd, h),
            Action::TtsGotoPage
        ));
        assert!(matches!(
            on_key(KeyCode::Char('0'), &rd, h),
            Action::VolAdj(1)
        ));
        // 播放中 t=退出 TTS
        let mut rd2 = Reader::new("t".into(), vec![]);
        rd2.tts = Some(TtsPlay {
            speed: 1.0,
            para: 0,
            total: 1,
            line: 0,
            pos_ms: 0,
            dur_ms: 1000,
            paused: false,
            follow: true,
        });
        assert!(matches!(
            on_key(KeyCode::Char('t'), &rd2, h),
            Action::TtsStop
        ));
        assert!(matches!(
            on_key(KeyCode::Enter, &rd2, h),
            Action::TtsPlayFrom
        ));
    }

    /// 91：段落切分——文本段按空行分，图区间独立成段。
    #[test]
    fn paras_split_text_and_image() {
        let lines = vec![
            Line::from("段一行"),
            Line::from("段一行续"),
            Line::default(), // 空行分隔
            Line::from("段二行"),
            Line::default(),
            Line::from("[图占位]"), // 图块行
            Line::default(),
            Line::from("段三行"),
        ];
        let imgs = vec![(5, 6, "http://x/y.png".to_string())];
        let paras = build_paras(&lines, &imgs);
        assert_eq!(paras.len(), 4, "文本三段+图一段: {:?}", paras);
        assert_eq!(
            paras[0],
            (Para {
                start: 0,
                end: 2,
                kind: ParaKind::Text
            })
        );
        assert_eq!(paras[1].start, 3);
        assert!(matches!(paras[2].kind, ParaKind::Image(ref u) if u == "http://x/y.png"));
        assert_eq!(paras[2].start, 5);
        assert_eq!(paras[3].start, 7);
    }

    /// 91：space 光标在图段才聚焦；文本段无操作。
    /// 91 批B：PageFlip 整页切换且光标段行相对偏移保持。
    #[test]
    fn page_flip_keeps_cursor_offset() {
        let mut rd = Reader::new("t".into(), vec![]);
        // 40 行，每 10 行一段（插空行分段）
        let mut lines = Vec::new();
        for seg in 0..4 {
            for i in 0..10 {
                lines.push(Line::from(format!("s{seg}l{i}")));
            }
            lines.push(Line::default());
        }
        rd.lines = lines;
        rebuild_paras(&mut rd);
        assert_eq!(rd.paras.len(), 4);
        let h = 24;
        let view = rd.view_h(h); // 103④：整页=渲染视窗（normal=24-4-1=19）
        rd.cursor = 1; // start=11，scroll=0 → rel=11
        apply_action(Action::PageFlip(1), &mut rd, h);
        assert_eq!(rd.scroll, view, "整页=view_h");
        // target = 19+11 = 30 → 段界 s0:0-9, s1:11-20, s2:22-31 → 落 s2
        assert_eq!(rd.cursor, 2, "target=30 落 s2 段: {:?}", rd.paras);
        // 回翻：rel=22-19=3 → target=3 落 s0
        apply_action(Action::PageFlip(-1), &mut rd, h);
        assert_eq!(rd.scroll, 0);
        assert_eq!(rd.cursor, 0, "rel=3 回到 s0");
    }

    /// 91 批B：左右模式光标出视窗→段顶对齐（自动翻页）；上下模式 1/4 平移不许超出。
    #[test]
    fn ensure_cursor_edge_scroll() {
        let mut rd = Reader::new("t".into(), vec![]);
        let mut lines = Vec::new();
        for seg in 0..10 {
            for i in 0..10 {
                lines.push(Line::from(format!("s{seg}l{i}")));
            }
            lines.push(Line::default());
        }
        rd.lines = lines;
        rebuild_paras(&mut rd);
        let h = 24;
        let view = rd.view_h(h) as usize; // 103④：19
        let q = view * rd.scroll_edge as usize / 100; // 25% → 4
                                                      // --- 屏外段（原 RightLeft 跳页）→ 边缘滚动贴底带 ---
        rd.scroll = 0;
        rd.cursor = 3; // start=33, bot=43 > view-q → 下移
        ensure_cursor_visible(&mut rd, h);
        assert_eq!(
            rd.scroll as usize,
            43 + q - view,
            "屏外段 bot+edge-view 贴底带"
        );
        // --- 光标进下边缘带 → 平移 ---
        rd.scroll = 0;
        rd.cursor = 1; // start=11, bot=21；bot(21) > view-q(15)
        ensure_cursor_visible(&mut rd, h);
        assert_eq!(rd.scroll as usize, 21 + q - view, "bot+edge-view");
        // 段在屏内边缘带上 → 上移
        rd.scroll = 20;
        rd.cursor = 1; // top=11 < 20+4 → scroll = 11-4
        ensure_cursor_visible(&mut rd, h);
        assert_eq!(rd.scroll as usize, 11 - q, "top-edge 平移");
        // 不越界：首段
        rd.scroll = 10;
        rd.cursor = 0;
        ensure_cursor_visible(&mut rd, h);
        assert_eq!(rd.scroll, 0, "top-edge 钳 0");
        // --- scroll_edge 配置生效：带宽随比例变 ---
        rd.scroll_edge = 40; // edge = view*40/100
        let e40 = view * 40 / 100;
        rd.scroll = 20;
        rd.cursor = 1; // top=11 < 20+e40 → 11-e40
        ensure_cursor_visible(&mut rd, h);
        assert_eq!(rd.scroll as usize, 11 - e40, "scroll_edge=40 吃配置");
    }

    /// 91 光标移动钳制端点且保持可见。
    #[test]
    fn cursor_move_clamps_and_visible() {
        let mut rd = Reader::new("t".into(), vec![]);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        // 单行连续非空 → 全部一行一段？空行无 → 1 段
        assert_eq!(rd.paras.len(), 1);
        apply_action(Action::CursorMove(5), &mut rd, 24);
        assert_eq!(rd.cursor, 0, "只有一段，钳制在 0");
        apply_action(Action::CursorMove(-5), &mut rd, 24);
        assert_eq!(rd.cursor, 0);

        // 多段：插入空行
        rd.lines.insert(50, Line::default());
        rebuild_paras(&mut rd);
        assert_eq!(rd.paras.len(), 2);
        apply_action(Action::CursorMove(1), &mut rd, 24);
        assert_eq!(rd.cursor, 1);
        // 第二段 start=51 远超视窗 → ensure 拉回 scroll
        assert!(rd.scroll >= 51 - 24, "scroll={}", rd.scroll);
        apply_action(Action::CursorMove(-1), &mut rd, 24);
        assert_eq!(rd.cursor, 0);
    }

    #[test]
    fn key_bindings_nav() {
        let mut rd = Reader::new(
            "t".into(),
            vec![
                Chapter {
                    index: 1,
                    item_id: "a".into(),
                    title: "一".into(),
                },
                Chapter {
                    index: 2,
                    item_id: "b".into(),
                    title: "二".into(),
                },
            ],
        );
        rd.focus = Focus::Nav;
        let h = 24;
        assert!(matches!(
            on_key(KeyCode::Char('j'), &rd, h),
            Action::SelMove(1)
        ));
        assert!(matches!(on_key(KeyCode::Enter, &rd, h), Action::GotoSel));
        assert!(matches!(on_key(KeyCode::Esc, &rd, h), Action::BackContent));
        // 全局键在 Nav 下同样生效
        assert!(matches!(on_key(KeyCode::Char('q'), &rd, h), Action::Quit));
        assert!(matches!(
            on_key(KeyCode::Char('z'), &rd, h),
            Action::ToggleZen
        ));
    }

    #[test]
    fn scroll_clamps_and_auto_next_chapter() {
        let mut rd = Reader::new(
            "t".into(),
            vec![
                Chapter {
                    index: 1,
                    item_id: "a".into(),
                    title: "一".into(),
                },
                Chapter {
                    index: 2,
                    item_id: "b".into(),
                    title: "二".into(),
                },
            ],
        );
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        scroll_by(&mut rd, -5, 10);
        assert_eq!(rd.scroll, 0, "上界钳制");
        scroll_by(&mut rd, i32::MAX / 2, 10);
        // 103④：下界=lines-view_h（h=10 → view=10-4-1=5 → 95）
        assert_eq!(rd.scroll as usize, 100 - rd.view_h(10) as usize, "下界钳制");
        scroll_by(&mut rd, 1, 10);
        assert_eq!(rd.cur, 1, "滚到底自动下一章");
        assert_eq!(rd.scroll, 0);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        scroll_by(&mut rd, i32::MAX / 2, 10);
        scroll_by(&mut rd, 1, 10);
        assert_eq!(rd.cur, 1, "末章不越界");
    }

    #[test]
    fn scroll_clamp_never_crosses_chapter() {
        // 134o：滚轮/手势 clamp 版——章首/章尾停住不跨章；wrap 版（键盘）照旧
        let mut rd = Reader::new(
            "t".into(),
            vec![
                Chapter {
                    index: 1,
                    item_id: "a".into(),
                    title: "一".into(),
                },
                Chapter {
                    index: 2,
                    item_id: "b".into(),
                    title: "二".into(),
                },
            ],
        );
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        let max = 100 - rd.view_h(10) as usize;
        // 滚到章尾：停住不进下一章
        scroll_by_clamp(&mut rd, i32::MAX / 2, 10);
        assert_eq!(rd.scroll as usize, max, "底 clamp");
        scroll_by_clamp(&mut rd, 1, 10);
        assert_eq!(rd.cur, 0, "到尾不跨章");
        assert_eq!(rd.scroll as usize, max, "仍贴底");
        // 滚回章首：停住不回上一章（cur 已 0 无上章，验证 scroll 停 0 + 光标不动）
        rd.cursor = 7;
        scroll_by_clamp(&mut rd, -(i32::MAX / 2), 10);
        assert_eq!(rd.scroll, 0, "顶 clamp");
        scroll_by_clamp(&mut rd, -1, 10);
        assert_eq!(rd.cur, 0, "到首不跨章");
        assert_eq!(rd.cursor, 7, "滚轮不动光标（钉住原段）");
        // 对照：wrap 版滚到底再 +1 → 照旧跨章
        scroll_by(&mut rd, i32::MAX / 2, 10);
        scroll_by(&mut rd, 1, 10);
        assert_eq!(rd.cur, 1, "wrap 键盘版照旧跨章");
    }

    /// 149（m1424）：触摸/滚轮滚动后光标跟随视窗——滞留视窗外的 cursor
    /// 经 scroll_by_clamp + sync_cursor_from_view 后落视窗内首段。
    #[test]
    fn touch_scroll_cursor_follows_view() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("书".into(), chs);
        // 50 段 × (内容行 + 空行) = 100 行；段 i 首行 = 2i
        rd.lines = (0..50)
            .flat_map(|i| vec![Line::from(format!("L{i}")), Line::default()])
            .collect();
        rebuild_paras(&mut rd);
        let h = 20u16;
        let view = rd.view_h(h) as usize;
        // cursor 滞留段 0（行 0..2），视窗在行 60 处（触摸滚动前的旧状态）
        rd.scroll = 60;
        rd.cursor = 0;
        scroll_by_clamp(&mut rd, 3, h); // 触摸竖滑/滚轮路径
        sync_cursor_from_view(&mut rd, h); // 调用点 149 加的跟随
        let lo = rd.scroll as usize;
        let hi = lo + view;
        let p = &rd.paras[rd.cursor];
        assert!(
            p.end > lo && p.start < hi,
            "cursor 段应在视窗内: scroll={lo} para={} [{},{})",
            rd.cursor,
            p.start,
            p.end
        );
        // 光标段仍在视窗内 → 保持不跳（sync 早退语义）：+1 行后段 end 仍 > lo
        let keep = rd.cursor;
        scroll_by_clamp(&mut rd, 1, h);
        sync_cursor_from_view(&mut rd, h);
        assert_eq!(rd.cursor, keep, "视窗内光标保持");
        // 滚出视窗（段 end ≤ lo）→ 跟随移到视窗首段
        scroll_by_clamp(&mut rd, 10, h);
        sync_cursor_from_view(&mut rd, h);
        let lo = rd.scroll as usize;
        let p = &rd.paras[rd.cursor];
        assert!(p.end > lo, "滚出后 cursor 段必须在新视窗内: lo={lo}");
    }

    #[test]
    fn toc_offset_independent_viewport() {
        // 134l-todo：目录独立视窗——滚轮平移内容+sel 钉屏行；sel 屏内不动 offset；边缘带兼容
        let mk_rd = || {
            Reader::new(
                "t".into(),
                (0..50)
                    .map(|i| Chapter {
                        index: i + 1,
                        item_id: format!("c{i}"),
                        title: format!("第{i}章"),
                    })
                    .collect(),
            )
        };
        // 滚轮平移：offset 动、sel 同移（钉屏行 = sel-offset 不变）
        let mut rd = mk_rd();
        toc_scroll(&mut rd, 5, 20);
        assert_eq!(rd.toc_offset, 5, "offset 平移");
        assert_eq!(rd.sel, 5, "sel 钉屏行同移");
        assert_eq!(rd.sel as i64 - rd.toc_offset as i64, 0, "屏行不变");
        // 深滚到近尾：clamp
        toc_scroll(&mut rd, i32::MAX / 2, 20);
        assert_eq!(rd.toc_offset as usize, 50 - 20, "尾 clamp");
        assert_eq!(rd.sel, 30, "sel 跟到屏行 0（5+25）");
        // 边缘带 sync（原 toc_start 语义）：sel=15 view=20 edge=25 → offset=1
        let mut rd = mk_rd();
        rd.sel = 15;
        sync_toc_offset(&mut rd, 20);
        assert_eq!(rd.toc_offset, 1, "下边缘带上滚");
        sync_toc_offset(&mut rd, 20);
        assert_eq!(rd.toc_offset, 1, "幂等（已在带内不动）");
        // 屏内保持：滚轮滚到 offset=10 后 sel 在屏内，k 动 sel 不重置 offset
        let mut rd = mk_rd();
        toc_scroll(&mut rd, 10, 20);
        rd.sel = 12; // 屏行 2，带内
        sync_toc_offset(&mut rd, 20);
        assert_eq!(rd.toc_offset, 10, "屏内不重置（保留用户滚动位置）");
        rd.sel = 2; // k 到顶部跌出 → 下拉
        sync_toc_offset(&mut rd, 20);
        assert_eq!(rd.toc_offset, 2, "跌顶下拉到 sel");
        // n=0 防护
        let mut rd = Reader::new("t".into(), vec![]);
        toc_scroll(&mut rd, 5, 20);
        sync_toc_offset(&mut rd, 20);
        assert_eq!(rd.toc_offset, 0);
    }

    #[test]
    fn focus_toggle_and_zen() {
        let mut rd = Reader::new(
            "t".into(),
            vec![
                Chapter {
                    index: 1,
                    item_id: "a".into(),
                    title: "一".into(),
                },
                Chapter {
                    index: 2,
                    item_id: "b".into(),
                    title: "二".into(),
                },
            ],
        );
        rd.cur = 1;
        assert!(!apply_action(Action::ToggleFocus, &mut rd, 24));
        assert!(rd.focus == Focus::Nav);
        assert_eq!(rd.sel, 1, "进目录定位当前章");
        assert!(!apply_action(Action::ToggleFocus, &mut rd, 24));
        assert!(rd.focus == Focus::Content);
        assert!(!apply_action(Action::ToggleZen, &mut rd, 24));
        assert!(rd.zen);
        // 目录跳转：sel=0 → cur=0
        rd.focus = Focus::Nav;
        rd.sel = 0;
        apply_action(Action::GotoSel, &mut rd, 24);
        assert_eq!(rd.cur, 0);
        assert!(rd.need_load, "跳章需重载");
        assert!(rd.focus == Focus::Content, "跳转后回正文");
        // Quit 返回 true
        assert!(apply_action(Action::Quit, &mut rd, 24));
    }

    #[test]
    fn restore_position_by_item_id() {
        let chs = [Chapter {
            index: 1,
            item_id: "x".into(),
            title: "一".into(),
        }];
        assert!(chs.iter().position(|c| c.item_id == "missing").is_none());
        assert_eq!(chs.iter().position(|c| c.item_id == "x"), Some(0));
    }

    /// 103F+⑫：帮助框超屏滚动、键位、底部提示提亮与段首缩进。
    #[test]
    fn help_scroll_and_indent() {
        use ratatui::backend::TestBackend;
        let mut rd = Reader::new("t".into(), vec![]);
        rd.help_shown = true;
        // 键位 → 滚动动作
        assert!(matches!(
            on_key(KeyCode::Char('j'), &rd, 24),
            Action::HelpScroll(1)
        ));
        assert!(matches!(
            on_key(KeyCode::Up, &rd, 24),
            Action::HelpScroll(-1)
        ));
        assert!(matches!(
            on_key(KeyCode::PageDown, &rd, 24),
            Action::HelpScroll(10)
        ));
        // 关闭键仍有效
        assert!(matches!(on_key(KeyCode::Esc, &rd, 24), Action::CloseHelp));
        // apply 累加与负向饱和
        apply_action(Action::HelpScroll(3), &mut rd, 24);
        apply_action(Action::HelpScroll(-5), &mut rd, 24);
        assert_eq!(rd.help_scroll, 0, "负向饱和到 0");
        // 矮屏 60x14：未滚到底部提示在屏外，超量偏移被钳到底可见
        let w = 60usize;
        let draw_buf = |rd: &Reader| -> Vec<String> {
            let backend = TestBackend::new(60, 14);
            let mut t = ratatui::Terminal::new(backend).unwrap();
            t.draw(|f| draw_help_box(f, rd)).unwrap();
            t.backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol().to_string())
                .collect()
        };
        let row_of = |buf: &[String], needle: &str| -> Option<usize> {
            (0..buf.len() / w).find(|&r| {
                buf[r * w..(r + 1) * w]
                    .concat()
                    .replace(' ', "")
                    .contains(needle)
            })
        };
        rd.help_scroll = 0;
        let top = draw_buf(&rd);
        assert_eq!(row_of(&top, "关闭返回"), None, "未滚动底部提示在屏外");
        // ⑫③ 段首缩进两格（未滚状态正文行在屏内）
        let r0 = row_of(&top, "正文按段落").expect("正文行在屏内");
        let line0 = top[r0 * w..(r0 + 1) * w].concat();
        let col0 = line0.find('正').unwrap();
        assert!(col0 >= 2, "段首缩进两格，实际列 {col0}");
        rd.help_scroll = 99; // 超量由 draw 钳到 max
        let bot = draw_buf(&rd);
        assert!(row_of(&bot, "关闭返回").is_some(), "滚到底底部提示可见");
    }

    /// 134p：单测快捷调用（zen=false、width=80）；zen/tap 新语义直调原函数。
    fn mra(
        m: &crossterm::event::MouseEvent,
        help: bool,
        nav_focus: bool,
        toc_top: usize,
        toc_rows: usize,
        nav_w: u16,
    ) -> MouseRead {
        mouse_read_action(m, help, nav_focus, false, toc_top, toc_rows, nav_w, 80)
    }

    #[test]
    fn mouse_read_action_mapping() {
        // 134i：滚动=k/j、目录点击=跳章、正文左/右击=半页、help 点击=关
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let mk = |kind, x, y| MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        // 134l：正文滚轮=直滚内容（k/j 仅目录焦点）
        assert!(matches!(
            mra(
                &mk(MouseEventKind::ScrollUp, 50, 5),
                false,
                false,
                0,
                20,
                28
            ),
            MouseRead::Scroll(-3)
        ));
        assert!(matches!(
            mra(
                &mk(MouseEventKind::ScrollDown, 50, 5),
                false,
                false,
                0,
                20,
                28
            ),
            MouseRead::Scroll(3)
        ));
        // 目录焦点滚轮=独立视窗平移（134l-todo）
        assert!(matches!(
            mra(
                &mk(MouseEventKind::ScrollDown, 50, 5),
                false,
                true,
                0,
                20,
                28
            ),
            MouseRead::TocScroll(1)
        ));
        assert!(matches!(
            mra(&mk(MouseEventKind::ScrollUp, 50, 5), false, true, 0, 20, 28),
            MouseRead::TocScroll(-1)
        ));
        // 134m 四象限：未聚焦点目录=只聚焦；已聚焦点行=跳章；目录焦点点正文=只聚焦回；正文点正文=半页
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 5, 3),
                false,
                false,
                10,
                20,
                28
            ),
            MouseRead::FocusToc
        ));
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 5, 3),
                false,
                true,
                10,
                20,
                28
            ),
            MouseRead::GotoCh(12)
        ));
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 40, 5),
                false,
                true,
                10,
                20,
                28
            ),
            MouseRead::BackContent
        ));
        // 134p：正文 tap 左半(40<54)=上一页
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 40, 5),
                false,
                false,
                10,
                20,
                28
            ),
            MouseRead::Key(KeyCode::Left)
        ));
        // 134p：正文 tap 右半(60≥54)=下一页
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 60, 5),
                false,
                false,
                0,
                20,
                28
            ),
            MouseRead::Key(KeyCode::Right)
        ));
        // 134p：zen 全屏二分——x=20<40=上页、x=50≥40=下页（直调原函数带 zen）
        assert!(matches!(
            mouse_read_action(
                &mk(MouseEventKind::Down(MouseButton::Left), 20, 5),
                false,
                false,
                true,
                0,
                20,
                28,
                80
            ),
            MouseRead::Key(KeyCode::Left)
        ));
        assert!(matches!(
            mouse_read_action(
                &mk(MouseEventKind::Down(MouseButton::Left), 50, 5),
                false,
                false,
                true,
                0,
                20,
                28,
                80
            ),
            MouseRead::Key(KeyCode::Right)
        ));
        // 正文右击 → 半页上
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Right), 40, 5),
                false,
                false,
                0,
                20,
                28
            ),
            MouseRead::Key(KeyCode::PageUp)
        ));
        // help 开：点击=关帮助
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 40, 5),
                true,
                false,
                0,
                20,
                28
            ),
            MouseRead::Key(KeyCode::Esc)
        ));
        // 134m：框外行未聚焦点=聚焦目录；已聚焦点框外=忽略
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 5, 0),
                false,
                false,
                0,
                20,
                28
            ),
            MouseRead::FocusToc
        ));
        assert!(matches!(
            mra(
                &mk(MouseEventKind::Down(MouseButton::Left), 5, 0),
                false,
                true,
                0,
                20,
                28
            ),
            MouseRead::None
        ));
    }

    /// 全屏渲染后从正文列提取本测试的行号（"行NN"），供页边界行集断言。
    fn screen_row_ids(rd: &Reader) -> Vec<u32> {
        use ratatui::backend::TestBackend;
        let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
        term.draw(|f| draw(f, rd)).unwrap();
        let buf = term.backend().buffer().clone();
        let mut out = Vec::new();
        // 134e：扫描列与 draw 同源——split_h 左栏宽（80×16 ratio=5 触发宽扁缩窄，不再固定 29）
        let nav = crate::util::nav_width(80, 16, super::super::panel::nav_override());
        for y in 0..16u16 {
            let row: String = ((nav + 1)..79u16)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect();
            let row: String = row.chars().filter(|c| !c.is_whitespace()).collect();
            if let Some(pos) = row.find('行') {
                let rest = &row[pos + '行'.len_utf8()..];
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if digits.len() == 2 {
                    if let Ok(n) = digits.parse::<u32>() {
                        out.push(n);
                    }
                }
            }
        }
        out
    }

    #[test]
    fn page_boundary_row_set() {
        // 103④：翻页交界行集连续——两页之间不许跳行/重复
        let chs = vec![Chapter {
            index: 1,
            item_id: "1".into(),
            title: "第1章".into(),
        }];
        let mut rd = Reader::new("t".into(), chs);
        rd.lines = (0..50).map(|i| Line::from(format!("行{i:02}"))).collect();
        rd.need_load = false;
        let h = 16u16; // view = 16-3-tail(1) = 12（107⑨ 状态挪底框）
        let view = rd.view_h(h);
        let page1 = screen_row_ids(&rd);
        assert_eq!(*page1.first().unwrap(), 0, "第一页应从行00起");
        let last1 = *page1.last().unwrap();
        assert_eq!(
            last1,
            view as u32 - 1,
            "第一页末=行{last1}（view={view} 行），实际 {last1}"
        );
        apply_action(Action::PageFlip(1), &mut rd, h);
        assert_eq!(rd.scroll, view, "翻页步长=view");
        let page2 = screen_row_ids(&rd);
        assert_eq!(
            *page2.first().unwrap(),
            view as u32,
            "第二页首应紧接行{view}（不跳行）"
        );
        let expect_end = (*page1.last().unwrap() + view as u32).min(49);
        assert_eq!(*page2.last().unwrap(), expect_end, "第二页满 view 行");
        // 回翻交界：再翻回第一页，行集回到 0..view-1
        apply_action(Action::PageFlip(-1), &mut rd, h);
        assert_eq!(rd.scroll, 0);
        let back = screen_row_ids(&rd);
        assert_eq!(*back.last().unwrap(), view as u32 - 1, "回翻第一页末行不丢");
    }

    #[test]
    fn scroll_animate_and_lerp() {
        // 小步（翻页/滚动）→ 滑动；大跳（切章）→ 瞬切
        assert!(scroll_animateable(10, 30, 20)); // 半屏
        assert!(scroll_animateable(0, 40, 20)); // 恰 2 屏
        assert!(!scroll_animateable(0, 41, 20)); // 超 2 屏
        assert!(!scroll_animateable(900, 0, 20)); // 跨章大跳
                                                  // 插值（12n ease-out cubic）：端点精确、中段领先线性
        assert_eq!(scroll_lerp_ease(10, 30, 0, 3), 10);
        assert_eq!(scroll_lerp_ease(10, 30, 3, 3), 30);
        assert_eq!(scroll_lerp_ease(10, 30, 1, 3), 24); // ease: 10+20×19/27≈24.07→24
        assert_eq!(scroll_lerp_ease(30, 10, 1, 3), 16); // 反向对称：30-14.07≈15.93→16
        assert_eq!(scroll_lerp_ease(0, u64::MAX, 4, 4), u64::MAX);
        // frames=0 防除零 → 视作 1（k=0 落 old）
        assert_eq!(scroll_lerp_ease(0, 9, 0, 0), 0);
    }

    #[test]
    fn resolve_title_fallback() {
        // 详情可用（非纯数字）→ 详情优先
        assert_eq!(
            resolve_title(Some("十日终焉|作者"), Some("别的"), "123"),
            "十日终焉"
        );
        // 详情失败 → 关键词 hint 兜底（搜索进 view 的书名保障）
        assert_eq!(
            resolve_title(None, Some("雪中悍刀行"), "7185478854738185271"),
            "雪中悍刀行"
        );
        // 详情返回纯数字串（脏数据）→ hint
        assert_eq!(
            resolve_title(Some("123456"), Some("夜的命名术"), "999"),
            "夜的命名术"
        );
        // 都没有 → book_id
        assert_eq!(
            resolve_title(None, None, "7185478854738185271"),
            "7185478854738185271"
        );
        assert_eq!(resolve_title(Some("  "), Some("  "), "42"), "42");
    }

    /// 87：e 键、编辑器命令行拆分与来源优先级。
    #[test]
    fn editor_key_argv_and_priority() {
        let rd = Reader::new("t".into(), vec![]);
        assert!(matches!(
            on_key(KeyCode::Char('e'), &rd, 24),
            Action::OpenEditor
        ));
        // vim 系自动插 -R；已有 -R 不重复；非 vim 系不加
        let (b, a) = editor_argv("nvim");
        assert_eq!(b, "nvim");
        assert_eq!(a, vec!["-R"]);
        let (b, a) = editor_argv("vim -u NONE");
        assert_eq!(b, "vim");
        assert_eq!(a, vec!["-R", "-u", "NONE"]);
        let (_, a) = editor_argv("nvim -R");
        assert_eq!(a, vec!["-R"]);
        let (b, a) = editor_argv("micro");
        assert_eq!(b, "micro");
        assert!(a.is_empty());
        let (_, a) = editor_argv("glow");
        assert!(a.is_empty());
        // 优先级：config/flag > VISUAL > EDITOR > 探测；全空 → None
        assert_eq!(
            pick_editor("nvim", Some("vim"), Some("micro"), Some("glow")).as_deref(),
            Some("nvim")
        );
        assert_eq!(
            pick_editor("", Some("vim"), Some("micro"), Some("glow")).as_deref(),
            Some("vim")
        );
        assert_eq!(
            pick_editor("", None, Some("micro"), Some("glow")).as_deref(),
            Some("micro")
        );
        assert_eq!(
            pick_editor("", None, None, Some("glow")).as_deref(),
            Some("glow")
        );
        assert_eq!(pick_editor("", None, None, None), None);
        assert_eq!(pick_editor("  ", Some(" "), None, None), None);
    }

    #[test]
    fn progress_restore_priority() {
        // 106 读方向：云端 item_id 定章权威、同章沿用本地 scroll、云端失配/无 → 回退本地
        let mk = |rd: &mut Reader| {
            rd.cur = 0;
            rd.scroll = 0;
        };
        let chs = || {
            vec![
                Chapter {
                    index: 1,
                    item_id: "a".into(),
                    title: "第1章".into(),
                },
                Chapter {
                    index: 2,
                    item_id: "b".into(),
                    title: "第2章".into(),
                },
                Chapter {
                    index: 3,
                    item_id: "c".into(),
                    title: "第3章".into(),
                },
            ]
        };
        let local = ReadPos {
            item_id: "a".into(),
            scroll: 7,
        };
        // 云端同章 → 定章 + 本地 scroll 沿用
        let mut rd = Reader::new("t".into(), chs());
        assert!(apply_progress_restore(
            &mut rd,
            Some("a"),
            Some(&local),
            "auto"
        ));
        assert_eq!((rd.cur, rd.scroll), (0, 7), "同章用本地 scroll");
        // 云端异章 → 换章 + scroll=0（本地 scroll 属别章）
        let mut rd = Reader::new("t".into(), chs());
        assert!(apply_progress_restore(
            &mut rd,
            Some("c"),
            Some(&local),
            "auto"
        ));
        assert_eq!((rd.cur, rd.scroll), (2, 0), "异章 scroll 归零");
        // 云端 item 不在目录 → 回退本地
        let mut rd = Reader::new("t".into(), chs());
        assert!(apply_progress_restore(
            &mut rd,
            Some("zzz"),
            Some(&local),
            "auto"
        ));
        assert_eq!((rd.cur, rd.scroll), (0, 7), "云端失配回退本地");
        // 云端无（未登录/失败）→ 回退本地
        let mut rd = Reader::new("t".into(), chs());
        assert!(apply_progress_restore(&mut rd, None, Some(&local), "auto"));
        assert_eq!((rd.cur, rd.scroll), (0, 7), "云端缺省回退本地");
        // 134a 强制模式：local=本地压制云端（本地 a落第1章带 scroll）
        let mut rd = Reader::new("t".into(), chs());
        assert!(apply_progress_restore(
            &mut rd,
            Some("c"),
            Some(&local),
            "local"
        ));
        assert_eq!((rd.cur, rd.scroll), (0, 7), "local 模式本地优先");
        // cloud=云端压制本地（云端 c 落第3章）
        let mut rd = Reader::new("t".into(), chs());
        assert!(apply_progress_restore(
            &mut rd,
            Some("c"),
            Some(&local),
            "cloud"
        ));
        assert_eq!((rd.cur, rd.scroll), (2, 0), "cloud 模式云端优先");
        // auto 靠前=领先：云端 c(2) 比本地 a(0) 领先 → 云端
        let mut rd = Reader::new("t".into(), chs());
        assert!(apply_progress_restore(
            &mut rd,
            Some("c"),
            Some(&local),
            "auto"
        ));
        assert_eq!(rd.cur, 2, "auto 取靠前（领先）");
        // 双无 → 保持初始
        let mut rd = Reader::new("t".into(), chs());
        mk(&mut rd);
        assert!(!apply_progress_restore(&mut rd, None, None, "auto"));
        assert_eq!((rd.cur, rd.scroll), (0, 0));
    }

    /// 111①②：章末行号=光标段末行（228..230 → 230/230 不再卡段首）；
    /// settle 落章尾时光标=末段（末行），非视窗顶段。
    #[test]
    fn chapter_end_pos_and_settle_cursor() {
        let chs = vec![
            Chapter {
                index: 1,
                item_id: "a".into(),
                title: "一".into(),
            },
            Chapter {
                index: 2,
                item_id: "b".into(),
                title: "二".into(),
            },
        ];
        let mut rd = Reader::new("a".into(), chs);
        // 21 行 = 20 内容 + 文末尾空行（不入段，末段 end=20）
        rd.lines = (0..21).map(|i| Line::from(format!("L{i}"))).collect();
        rd.paras = vec![
            Para {
                start: 0,
                end: 10,
                kind: ParaKind::Text,
            },
            Para {
                start: 10,
                end: 20,
                kind: ParaKind::Text,
            },
        ];
        // ① 行号：段0 → 段末 10；末段 → total（21/21 含尾空行满格）
        rd.cursor = 0;
        assert_eq!(read_pos(&rd), (10, 21), "段0 应显段末行 10");
        rd.cursor = 1;
        assert_eq!(read_pos(&rd), (21, 21), "章末末段应 21/21 满（含尾空行）");
        // ② settle 落章尾：光标=末段（非视窗顶段）
        rd.cur = 1;
        rd.scroll = 0;
        rd.pending_end = true;
        settle_pending(&mut rd, 24);
        assert_eq!(rd.cursor, 1, "settle 后光标应落末段（末行）");
        assert_eq!(
            rd.scroll as usize,
            21 - rd.view_h(24) as usize,
            "落章尾末页"
        );
        // 末段 → 行号 21/21 满
        assert_eq!(read_pos(&rd), (21, 21));
        // ③ g/G 章首尾大跳：光标同步视窗底/顶段（G 后行号不再滞留旧段）
        rd.cursor = 0;
        rd.scroll = 0;
        apply_action(Action::Scroll(i32::MAX / 2), &mut rd, 24); // G 章尾
        assert_eq!(rd.cursor, 1, "G 光标应落末段");
        assert_eq!(read_pos(&rd), (21, 21), "G 后行号 21/21 满");
        apply_action(Action::Scroll(-(i32::MAX / 2)), &mut rd, 24); // g 章首
        assert_eq!(rd.cursor, 0, "g 光标应落首段");
        // 半页滚动不强制动光标（91 相对段语义保持——大跳判定不误伤）
        rd.cursor = 0;
        rd.scroll = 0;
        apply_action(Action::Scroll(5), &mut rd, 24);
        assert_eq!(rd.cursor, 0, "小滚动不移光标");
    }
}

#[cfg(test)]
mod tts_title_tests {
    use super::*;

    /// m1110：TTS 本地缓存优先——空目录/空文件不认、按 m4a>mp3>ogg 优先。
    #[test]
    fn tts_local_audio_cache_lookup() {
        let d = std::env::temp_dir().join(format!("fq-ttsla-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert!(tts_local_audio(&d, "i1").is_none());
        std::fs::write(d.join("i1.m4a"), b"").unwrap(); // 空文件不认
        assert!(tts_local_audio(&d, "i1").is_none());
        std::fs::write(d.join("i1.mp3"), b"x").unwrap();
        std::fs::write(d.join("i1.ogg"), b"y").unwrap();
        let hit = tts_local_audio(&d, "i1").unwrap();
        assert!(hit.ends_with("i1.mp3"), "m4a 空应跳到 mp3: {hit}");
        std::fs::write(d.join("i1.m4a"), b"z").unwrap();
        assert!(tts_local_audio(&d, "i1").unwrap().ends_with("i1.m4a"));
        assert!(tts_local_audio(&d, "i2").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// m1279②④：播放中 space=暂停；倍速 tick 推进 ×speed。
    #[test]
    fn tts_space_pause_and_speed_tick() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("b".into(), chs);
        // 非播放 space=原滚动
        assert!(matches!(
            on_key(KeyCode::Char(' '), &rd, 24),
            Action::Scroll(0)
        ));
        rd.tts = Some(TtsPlay {
            speed: 2.0,
            para: 0,
            total: 10,
            line: 0,
            pos_ms: 0,
            dur_ms: 10_000,
            paused: false,
            follow: true,
        });
        // 播放中 space=TtsToggle（m1279②）
        assert!(matches!(
            on_key(KeyCode::Char(' '), &rd, 24),
            Action::TtsToggle
        ));
        // 倍速 2.0：一次 tick pos += 150×2=300（m1279④）
        tts_tick(&mut rd, 24);
        assert_eq!(rd.tts.as_ref().unwrap().pos_ms, 300);
    }

    /// m1289② 章标题归一化：文字版 001. ↔ 真人版 001集 互配。
    #[test]
    fn norm_ch_title_strips_serial_prefix() {
        assert_eq!(norm_ch_title("001.啊，我干的？"), "啊，我干的？");
        assert_eq!(norm_ch_title("001集 啊，我干的？"), "啊，我干的？");
        assert_eq!(norm_ch_title("第3章 白吃白喝"), "白吃白喝");
        assert_eq!(norm_ch_title("啊，我干的？"), "啊，我干的？"); // 无序号原样
        assert_eq!(norm_ch_title("3号特工"), "3号特工"); // 数字无分隔=非序号
    }

    /// 145（m1418）：r → TTS 段首对齐页首、cursor 同步；未播放=无操作。
    #[test]
    fn tts_goto_page_aligns_scroll() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("书".into(), chs);
        // 50 段 × (内容行 + 空行) = 100 行；段 i 首行 = 2i
        rd.lines = (0..50)
            .flat_map(|i| vec![Line::from(format!("L{i}")), Line::default()])
            .collect();
        rebuild_paras(&mut rd);
        assert_eq!(rd.paras.len(), 50, "空行分段");
        let h = 20u16;
        let view = rd.view_h(h) as usize;
        // 模拟：读到 60 行处，TTS 播到第 40 段（段首行 = 80）
        rd.scroll = 60;
        rd.cursor = 40;
        rd.tts = Some(TtsPlay {
            speed: 1.0,
            para: 40,
            total: 50,
            line: 0,
            pos_ms: 0,
            dur_ms: 1_000,
            paused: false,
            follow: false,
        });
        apply_action(Action::TtsGotoPage, &mut rd, h);
        let want = (80 / view) * view; // 段首行 80 所在页页首
        assert_eq!(rd.scroll as usize, want, "scroll 对齐 TTS 段页首");
        assert_eq!(rd.cursor, 40, "cursor 同步 TTS 段");
        // 未播放=无操作
        rd.tts = None;
        rd.scroll = 60;
        apply_action(Action::TtsGotoPage, &mut rd, h);
        assert_eq!(rd.scroll, 60, "未播放不动 scroll");
    }

    #[test]
    fn tts_suffix_format() {
        let t = TtsPlay {
            speed: 1.0,
            para: 2,
            total: 106,
            line: 0,
            pos_ms: 83_000,
            dur_ms: 300_000,
            paused: false,
            follow: false,
        };
        assert_eq!(t.title_suffix(), "  ▶ 01:23/05:00 段3/106");
        // 末段 dur=u64::MAX → ∞（m1393 显示溢出修复）
        let mut t2 = t.clone();
        t2.dur_ms = u64::MAX;
        assert!(t2.title_suffix().contains("/∞ 段"));
        let p = TtsPlay { paused: true, ..t };
        assert!(p.title_suffix().starts_with("  ▷ "));
        assert_eq!(fmt_ms(0), "00:00");
        assert_eq!(fmt_ms(65_000), "01:05");
    }
}

#[cfg(test)]
mod tts_highlight_tests {
    use super::*;

    #[test]
    fn tts_line_wins_over_user_cursor() {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("b".into(), chs);
        rd.lines = (0..20).map(|i| Line::from(format!("L{i}"))).collect();
        // 两段：[0..5) [10..20)
        rd.paras = vec![
            Para {
                kind: ParaKind::Text,
                start: 0,
                end: 5,
            },
            Para {
                kind: ParaKind::Text,
                start: 10,
                end: 20,
            },
        ];
        rd.cursor = 0; // 用户选段0（灰底）
        rd.tts = Some(TtsPlay {
            speed: 1.0,
            para: 1,
            total: 2,
            line: 12,
            pos_ms: 0,
            dur_ms: 1000,
            paused: false,
            follow: false,
        });
        let out = highlight_lines(&rd);
        // 段1 行=TTS 橙（覆盖一切）
        let st = out[12].style;
        assert_eq!(st.bg, Some(TTS_BG), "tts 行橙底");
        assert_eq!(st.fg, Some(TTS_FG), "tts 行橙字");
        // 段0=用户灰底
        assert_eq!(out[0].style.bg, util::bg(DIM).bg);
        // 中间空行无样式
        assert_eq!(out[7].style.bg, None);
    }
}

#[cfg(test)]
mod tts_state_tests {
    use super::*;

    fn rd_with_tts(follow: bool, line: usize) -> Reader {
        let chs = vec![Chapter {
            index: 1,
            item_id: "a".into(),
            title: "一".into(),
        }];
        let mut rd = Reader::new("b".into(), chs);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rd.paras = vec![Para {
            kind: ParaKind::Text,
            start: 0,
            end: 100,
        }];
        rd.tts = Some(TtsPlay {
            speed: 1.0,
            para: 0,
            total: 1,
            line,
            pos_ms: 0,
            dur_ms: 60_000,
            paused: false,
            follow,
        });
        rd
    }

    #[test]
    fn user_action_breaks_follow() {
        let mut rd = rd_with_tts(true, 50);
        apply_action(Action::Scroll(3), &mut rd, 24);
        assert!(!rd.tts.as_ref().unwrap().follow, "用户操作打断跟随 m1223⑤");
    }

    #[test]
    fn tick_advances_and_freezes_on_pause() {
        let mut rd = rd_with_tts(false, 5);
        tts_tick(&mut rd, 24);
        assert_eq!(rd.tts.as_ref().unwrap().pos_ms, 150, "进度+150ms");
        rd.tts.as_mut().unwrap().paused = true;
        tts_tick(&mut rd, 24);
        assert_eq!(rd.tts.as_ref().unwrap().pos_ms, 150, "暂停冻结 m1223③");
    }

    #[test]
    fn tick_follows_line_to_page() {
        // view_h(24)=24-3-tail_blank(1)=20 → 行 50 不在视窗（0..20）→ 页首 40（50/20*20）
        let mut rd = rd_with_tts(true, 50);
        rd.scroll = 0;
        tts_tick(&mut rd, 24);
        assert_eq!(rd.scroll, 40, "跟随翻页对齐页首 m1223①");
        // follow=false 不动
        let mut rd = rd_with_tts(false, 50);
        rd.scroll = 0;
        tts_tick(&mut rd, 24);
        assert_eq!(rd.scroll, 0, "打断后不跟随 m1223④");
    }

    #[test]
    fn tick_stops_at_segment_end() {
        let mut rd = rd_with_tts(false, 5);
        rd.tts.as_mut().unwrap().dur_ms = 100; // 段尽即停（33c 接续段前）
        tts_tick(&mut rd, 24);
        assert!(rd.tts.is_none());
    }

    /// 152（m1425）：末段播完有下章 → 自动切下章+标记；用户切走即失效；
    /// load 前重试递减（槽空 Err 路径）。
    #[test]
    fn tick_auto_next_chapter() {
        let chs = (0..2)
            .map(|i| Chapter {
                index: i + 1,
                item_id: format!("c{i}"),
                title: format!("第{}章", i + 1),
            })
            .collect();
        let mut rd = Reader::new("b".into(), chs);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        rd.tts = Some(TtsPlay {
            speed: 1.0,
            para: 0,
            total: 1,
            line: 0,
            pos_ms: 0,
            dur_ms: 100, // 段尽即触发
            paused: false,
            follow: false,
        });
        tts_tick(&mut rd, 24);
        assert_eq!(rd.cur, 1, "末段播完自动切下章");
        assert!(rd.need_load, "触发下章加载");
        assert!(rd.tts.is_none(), "旧播放态清空");
        assert_eq!(rd.tts_auto_next, Some((200, 1)), "续播标记记目标章");
        // loading 中 → 等待不重试不丢标记
        rd.loading = true;
        tts_tick(&mut rd, 24);
        assert_eq!(rd.tts_auto_next, Some((200, 1)), "loading 中等待");
        // load 完成但槽空 → 每 tick 递减（预取中）
        rd.loading = false;
        tts_tick(&mut rd, 24);
        let (n, want) = rd.tts_auto_next.expect("仍在重试");
        assert_eq!(want, 1, "目标章不变");
        assert!(n < 200, "槽空重试递减: {n}");
        assert!(
            rd.msg.is_empty() || !rd.msg.starts_with("TTS"),
            "预取中不报错"
        );
        // 用户切走（cur≠目标章）→ 标记失效
        rd.cur = 0;
        tts_tick(&mut rd, 24);
        assert!(rd.tts_auto_next.is_none(), "用户切走自动失效");
    }

    /// 153（m1426）：mpv 自然退出（用立即退出的 true 模拟段播完）触发段尽——
    /// 末段 dur=u64::MAX 时 tick 不触发，必须靠 try_wait。
    #[test]
    fn tick_mpv_exit_triggers_finish() {
        // 单章：mpv 退出 → 停（现状路径）
        let mut rd = rd_with_tts(false, 5);
        rd.tts.as_mut().unwrap().dur_ms = u64::MAX; // 末段：tick 永不触发
        rd.tts_child = Some(std::process::Command::new("true").spawn().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50)); // 等进程退出
        tts_tick(&mut rd, 24);
        assert!(rd.tts.is_none(), "mpv 退出应触发段尽并停（单章）");
        assert!(rd.tts_child.is_none(), "child 已收割");

        // 多章：mpv 退出 → 自动切下章 + 续播标记（152 路径激活）
        let chs = (0..2)
            .map(|i| Chapter {
                index: i + 1,
                item_id: format!("c{i}"),
                title: format!("第{}章", i + 1),
            })
            .collect();
        let mut rd = Reader::new("b".into(), chs);
        rd.lines = (0..100).map(|i| Line::from(format!("L{i}"))).collect();
        rebuild_paras(&mut rd);
        rd.tts = Some(TtsPlay {
            speed: 1.0,
            para: 0,
            total: 1,
            line: 0,
            pos_ms: 0,
            dur_ms: u64::MAX,
            paused: false,
            follow: false,
        });
        rd.tts_child = Some(std::process::Command::new("true").spawn().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50));
        tts_tick(&mut rd, 24);
        assert_eq!(rd.cur, 1, "mpv 退出自动切下章");
        assert_eq!(rd.tts_auto_next, Some((200, 1)), "续播标记激活");
        assert!(rd.need_load);
    }

    /// 139（m1425）：续段时无轴段（start 全败）→ 跳过循环全败才停，不卡中间。
    #[test]
    fn tick_skip_unplayable_segments() {
        let mut rd = rd_with_tts(false, 5);
        // slot 空 → start_segment 对任何段都失败（模拟全章无轴）
        rd.tts.as_mut().unwrap().para = 0;
        rd.tts.as_mut().unwrap().total = 5;
        rd.tts.as_mut().unwrap().dur_ms = 100; // tick 触发 finished
        tts_tick(&mut rd, 24);
        assert!(rd.tts.is_none(), "全败跳过后停（不卡在失败段）");
    }

    /// 144（m1430）：无轴段（省略行 sp 缺号）起播 → 自动向后跳到最近有轴段；
    /// 阅读器 para 与 sp 恒差 1（para-1=sp）：sp2 缺 → para=3 起播应跳到 para=4。
    #[test]
    fn tts_start_skips_axisless_segment() {
        let mut rd = rd_with_tts(false, 0);
        rd.paras = (0..5)
            .map(|i| Para {
                kind: ParaKind::Text,
                start: i * 2,
                end: i * 2 + 2,
            })
            .collect();
        rd.tts = None;
        // sp0/sp1/sp3 有轴，sp2 无句（省略行）
        let speech = "[0,0]<0,0,0>甲\n[1000,0]<1000,1,1>乙\n[3000,0]<3000,3,3>丁\n";
        {
            let mut g = rd.tts_slot.lock().unwrap();
            g.0 = Some(speech.into());
            g.1 = Some("http://127.0.0.1:1/a.m4a".into());
        }
        match tts_start_segment(&mut rd, 3, 0) {
            Ok(()) => assert_eq!(rd.tts.as_ref().unwrap().para, 4, "跳到最近有轴段"),
            // mpv spawn 环境差异可失败，但必须已过无轴判定（=跳段生效）
            Err(e) => assert_ne!(e, "no axis for para (title/none)", "不应死在无轴判定"),
        }
    }

    /// 144：起播点之后全无轴 → 仍 Err（有限向后跳，不到处乱窜）。
    #[test]
    fn tts_start_all_axisless_still_err() {
        let mut rd = rd_with_tts(false, 0);
        rd.paras = (0..5)
            .map(|i| Para {
                kind: ParaKind::Text,
                start: i * 2,
                end: i * 2 + 2,
            })
            .collect();
        rd.tts = None;
        {
            let mut g = rd.tts_slot.lock().unwrap();
            g.0 = Some("[0,0]<0,0,0>甲\n".into()); // 仅 sp0 有轴
            g.1 = Some("http://127.0.0.1:1/a.m4a".into());
        }
        let e = tts_start_segment(&mut rd, 3, 0).unwrap_err();
        assert_eq!(e, "no axis for para (title/none)");
    }

    /// 144（m1430）：首行集数标题（`027.…`）≠ heading 也要去——否则 cut/轴偏 1 行；
    /// ==heading 分支不回归。
    #[test]
    fn split_paras_drops_ep_title_line() {
        let raw = "027.一如既往，深深地爱着大小姐\n正文甲\n……\n正文乙";
        let sp = crate::audio::split_paras(raw, "第1章 狗作者穿书！");
        assert_eq!(sp.len(), 3, "去集数标题行");
        assert_eq!(sp[0], "正文甲");
        let raw2 = "第1章 标题\n甲\n乙";
        assert_eq!(crate::audio::split_paras(raw2, "第1章 标题").len(), 2);
        // 非标题首行不去（普通正文首行无编号）
        let raw3 = "正文甲\n正文乙";
        assert_eq!(crate::audio::split_paras(raw3, "第1章 标题").len(), 2);
    }

    /// 146：目录焦点 ← → BackSource；无 src=提示不退，有 src=置位退出。
    #[test]
    fn back_source_nav_left_and_src_gate() {
        let mut rd = Reader::new("t".into(), vec![]);
        rd.focus = Focus::Nav;
        assert!(matches!(on_key(KeyCode::Left, &rd, 24), Action::BackSource));
        // 正文焦点 ← 仍是翻页（不动）
        rd.focus = Focus::Content;
        assert!(matches!(
            on_key(KeyCode::Left, &rd, 24),
            Action::PageFlip(-1)
        ));
        // 无 src（命令行直开）：不退、给提示
        rd.focus = Focus::Nav;
        rd.src = None;
        assert!(!apply_action(Action::BackSource, &mut rd, 24));
        assert!(!rd.msg.is_empty());
        assert!(!rd.back_requested);
        // 有 src：置位并退出（run 尾读 back_requested → ReadExit::Back）
        rd.src = Some("@search:某某".into());
        rd.msg.clear();
        assert!(apply_action(Action::BackSource, &mut rd, 24));
        assert!(rd.back_requested);
    }

    /// 158（m1430）：tone 候选链——cached 打头、主 tone 补位、回退去重；
    /// 空回退仅主 tone。
    #[test]
    fn tone_candidates_order() {
        assert_eq!(
            crate::audio::tone_candidates(97, 0, &[1, 2]),
            vec![97, 1, 2]
        );
        assert_eq!(
            crate::audio::tone_candidates(97, 1, &[1, 2]),
            vec![1, 97, 2]
        );
        assert_eq!(crate::audio::tone_candidates(1, 0, &[]), vec![1]);
        // 去重：主 tone 已在回退列表中不重复
        assert_eq!(crate::audio::tone_candidates(97, 0, &[97, 1]), vec![97, 1]);
        // cached==primary 不重复
        assert_eq!(crate::audio::tone_candidates(5, 5, &[1]), vec![5, 1]);
    }

    /// 155（m1427）：按 t 槽空+预取中 → 等待自动起播（标记+文案），不提示重按；
    /// 预取已出根因/本地书 → 照旧报错。
    #[test]
    fn tts_play_from_waits_for_prefetch() {
        let mut rd = rd_with_tts(false, 5);
        rd.tts = None;
        rd.tts_slot.lock().unwrap().0 = None; // 槽空
        rd.tts_err.lock().unwrap().clone_from(&None); // 预取未出根因
        apply_action(Action::TtsPlayFrom, &mut rd, 24);
        assert_eq!(rd.tts_auto_next, Some((400, 0)), "槽空+预取中 → 等待标记");
        assert!(
            rd.msg.contains("预取音频中"),
            "文案不再提示重按: {}",
            rd.msg
        );

        // 预取已失败（err 有根因）→ 报错无标记
        let mut rd2 = rd_with_tts(false, 5);
        rd2.tts = None;
        rd2.tts_slot.lock().unwrap().0 = None;
        *rd2.tts_err.lock().unwrap() = Some("fetch_audio: boom".into());
        apply_action(Action::TtsPlayFrom, &mut rd2, 24);
        assert!(rd2.tts_auto_next.is_none(), "真失败不等待");
        assert!(
            rd2.msg.contains("fetch_audio: boom"),
            "显示根因: {}",
            rd2.msg
        );
    }

    /// 155：bar 等待态显示 braille spinner + 文案。
    #[test]
    fn tts_bar_waiting_spinner() {
        let mut rd = rd_with_tts(false, 5);
        rd.tts = None;
        rd.tts_auto_next = Some((400, 0));
        rd.msg = "TTS: 预取音频中…".into();
        let (head, _, _) = tts_bar_content(&rd).expect("等待态应有 bar");
        assert!(head.contains("预取音频中"), "bar 文案: {head}");
        assert!(
            head.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)),
            "braille spinner 字符: {head}"
        );
    }

    /// 151（m1425）：加载期动作白名单——退出/视图/TTS 控制放行，
    /// 内容依赖动作（翻页/滚动/切章/光标/开播）必须忽略。
    #[test]
    fn loading_action_whitelist() {
        for a in [
            Action::Quit,
            Action::Help,
            Action::CloseHelp,
            Action::HelpScroll(1),
            Action::ToggleZen,
            Action::ToggleFocus,
            Action::FocusToc,
            Action::BackContent,
            Action::TtsStop,
            Action::TtsToggle,
            Action::SpeedAdj(1),
            Action::VolAdj(-1),
        ] {
            assert!(loading_action_safe(&a), "应放行: {a:?}");
        }
        for a in [
            Action::PageFlip(1),
            Action::Scroll(3),
            Action::NextCh,
            Action::PrevCh,
            Action::CursorMove(1),
            Action::TtsPlayFrom,
            Action::TtsSeek(1),
            Action::TtsGotoPage,
            Action::GotoSel,
        ] {
            assert!(!loading_action_safe(&a), "应忽略: {a:?}");
        }
    }

    /// 152：单章末段 → 维持现状停（不切章不标记）。
    #[test]
    fn tick_auto_next_single_chapter_no_flag() {
        let mut rd = rd_with_tts(false, 5);
        rd.tts.as_mut().unwrap().dur_ms = 100;
        tts_tick(&mut rd, 24);
        assert!(rd.tts.is_none());
        assert!(rd.tts_auto_next.is_none(), "无下章不标记");
        assert!(!rd.need_load, "无下章不切章");
    }
}
