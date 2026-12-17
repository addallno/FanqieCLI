use crate::types::{sanitize_filename, Chapter};
use indicatif::{ProgressBar, ProgressStyle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

// 终端样式常量：所有 CLI 输出的统一配色入口
/// 颜色总开关：`main()` 启动时由 [`init_color`] 按 NO_COLOR/CLICOLOR/TTY 设置。
static COLOR_ON: AtomicBool = AtomicBool::new(true);

/// 初始化颜色开关：NO_COLOR / CLICOLOR=0 / stdout 非 TTY → 纯文本（TUI.md §6）。
pub fn init_color() {
    use std::io::IsTerminal;
    let off = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
        || std::env::var("CLICOLOR").is_ok_and(|v| v == "0")
        || !std::io::stdout().is_terminal();
    COLOR_ON.store(!off, Ordering::Relaxed);
}

/// 语义色（Display：开关关闭时输出空串），format 里按原写法 `{CYAN}` 使用。
#[derive(Clone, Copy)]
pub struct Color(&'static str);

fn to_tcolor(c: Color) -> ratatui::style::Color {
    use ratatui::style::Color as TColor;
    match c.0 {
        "0" => TColor::Reset,
        "2" => TColor::DarkGray,
        "31" => TColor::Red,
        "33" => TColor::Yellow,
        "34" => TColor::Blue,
        "35" => TColor::Magenta,
        "36" => TColor::Cyan,
        "1;36" => TColor::Cyan,
        "1;4" => TColor::Reset,
        _ => TColor::Reset,
    }
}

/// TARGET 组引用前缀（100）：`@shelf/组名` 或 `@shelf.组名` → 组名；非组引用 None。
pub fn shelf_group_prefix(t: &str) -> Option<&str> {
    let t = t.trim();
    let rest = t
        .strip_prefix("@shelf/")
        .or_else(|| t.strip_prefix("@shelf."))?;
    let g = rest.trim();
    (!g.is_empty()).then_some(g)
}

/// `@` 引用结构（126② m@178@）：通用格式化解析，keyword 可扩展（shelf 是首个）。
///
/// 语法：`@<keyword>` | `@<keyword>/<seg>…`（树路径）| `@<keyword>:<op><rest>`（操作，如 `@shelf:search词`）。
/// `@shelf.组` 兼容写法（100）按 `/` 同义处理。
#[derive(Debug, PartialEq, Eq)]
pub enum AtRef {
    /// `@keyword[/seg…]`：路径树（path 空 = 根）
    Tree { keyword: String, path: Vec<String> },
    /// `@keyword:op rest`：如 `@shelf:search诡秘` → op="search", arg="诡秘"
    Op {
        keyword: String,
        op: String,
        arg: String,
    },
}

/// 解析 `@` 引用；非 `@` 开头或 `@` 后为空 → None。
pub fn parse_at(t: &str) -> Option<AtRef> {
    let t = t.trim();
    let rest = t.strip_prefix('@')?.trim();
    if rest.is_empty() {
        return None;
    }
    if let Some((kw, tail)) = rest.split_once(':') {
        let kw = kw.trim();
        if kw.is_empty() {
            return None;
        }
        // op = 尾串的前导字母（如 search），其余为 arg（可含空空）
        let tail = tail.trim_start();
        let op_len = tail.chars().take_while(|c| c.is_ascii_alphabetic()).count();
        if op_len == 0 {
            return None;
        }
        let (op, arg) = tail.split_at(op_len);
        let arg = arg.trim();
        // 12m：arg 允许空——`@latest:shelf` 域选择无参（原空 arg→None 挡住了）
        return Some(AtRef::Op {
            keyword: kw.to_string(),
            op: op.to_string(),
            arg: arg.to_string(),
        });
    }
    let (kw, segs) = match rest.split_once('/') {
        Some((k, p)) => (
            k.trim(),
            p.split('/')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>(),
        ),
        None => (rest, Vec::new()),
    };
    // `@shelf.组` 兼容（100）：无 `/` 但含 `.` 且前段=keyword → 点后为首段
    let (kw, mut segs) = if !segs.is_empty() {
        (kw.to_string(), segs)
    } else if let Some((k, g)) = kw.split_once('.') {
        (k.to_string(), vec![g.trim().to_string()])
    } else {
        (kw.to_string(), segs)
    };
    segs.retain(|s| !s.is_empty());
    if kw.is_empty() {
        return None;
    }
    Some(AtRef::Tree {
        keyword: kw,
        path: segs,
    })
}

/// 语义色 → ratatui Style（TUI 用；色值仍单点来自本文件）。
pub fn fg(c: Color) -> ratatui::style::Style {
    ratatui::style::Style::default().fg(to_tcolor(c))
}

/// TColor 直入前景 Style（84 主题槽用：预设/RGB 覆盖已解析到 ratatui Color）。
pub fn fg_t(c: ratatui::style::Color) -> ratatui::style::Style {
    ratatui::style::Style::default().fg(c)
}

/// 槽色 → 反白等价样式（103⑱）：显式 bg=槽色、fg=对比字色。
/// 替代 Modifier::REVERSED——reverse video 在部分终端/配色下把 fg/bg 同化成"透明"。
pub fn rev(c: ratatui::style::Color) -> ratatui::style::Style {
    ratatui::style::Style::default().bg(c).fg(contrast(c))
}

/// 112① 复合样式规格（逗号分隔 token，m0595 拍板不用布尔键）：
/// 颜色（`#RRGGBB`/命名色）+ `reverse`（反色高亮块：bg=色、fg=对比字）/ `bold` / `dim` / `normal`。
/// 未知 token 忽略（扩展新样式只加解析分支）。默认高亮 = `#5f87ff,reverse`。
pub fn parse_style_spec(s: &str) -> ratatui::style::Style {
    use ratatui::style::{Color, Modifier, Style};
    let mut color: Option<Color> = None;
    let mut reverse = false;
    let mut mods = Modifier::empty();
    for tok in s.split(',').map(|t| t.trim()).filter(|t| !t.is_empty()) {
        if tok.eq_ignore_ascii_case("reverse") {
            reverse = true;
        } else if tok.eq_ignore_ascii_case("normal") {
            reverse = false;
        } else if tok.eq_ignore_ascii_case("bold") {
            mods |= Modifier::BOLD;
        } else if tok.eq_ignore_ascii_case("dim") {
            mods |= Modifier::DIM;
        } else if let Some(c) = parse_color_token(tok) {
            color = Some(c);
        }
        // 未知 token：忽略（向前兼容）
    }
    match (color, reverse) {
        (Some(c), true) => rev(c).add_modifier(mods),
        (Some(c), false) => Style::default().fg(c).add_modifier(mods),
        (None, true) => Style::default()
            .add_modifier(Modifier::REVERSED)
            .add_modifier(mods),
        (None, false) => Style::default().add_modifier(mods),
    }
}

/// 颜色 token：`#RRGGBB`（theme::parse_hex）或命名色（大小写不敏感）。
fn parse_color_token(tok: &str) -> Option<ratatui::style::Color> {
    use ratatui::style::Color as C;
    if let Some(h) = tok.strip_prefix('#') {
        return crate::theme::parse_hex(h);
    }
    Some(match tok.to_ascii_lowercase().as_str() {
        "black" => C::Black,
        "red" => C::Red,
        "green" => C::Green,
        "yellow" => C::Yellow,
        "blue" => C::Blue,
        "magenta" | "purple" => C::Magenta,
        "cyan" => C::Cyan,
        "white" => C::White,
        "gray" | "grey" => C::Gray,
        "darkgray" | "darkgrey" => C::DarkGray,
        "lightred" => C::LightRed,
        "lightgreen" => C::LightGreen,
        "lightyellow" => C::LightYellow,
        "lightblue" => C::LightBlue,
        "lightmagenta" => C::LightMagenta,
        "lightcyan" => C::LightCyan,
        _ => return None,
    })
}

/// 槽色的可读前景：luma≥128 → 黑字，否则白字（RGB 与常见命名色都覆盖）。
fn contrast(c: ratatui::style::Color) -> ratatui::style::Color {
    use ratatui::style::Color as C;
    let (r, g, b): (u32, u32, u32) = match c {
        C::Rgb(r, g, b) => (r as u32, g as u32, b as u32),
        C::Black => (0, 0, 0),
        C::Red => (205, 0, 0),
        C::Green => (0, 205, 0),
        C::Yellow => (205, 205, 0),
        C::Blue => (0, 0, 238),
        C::Magenta => (205, 0, 205),
        C::Cyan => (0, 205, 205),
        C::Gray => (128, 128, 128),
        C::DarkGray => (128, 128, 128),
        C::LightRed => (255, 0, 0),
        C::LightGreen => (0, 255, 0),
        C::LightYellow => (255, 255, 0),
        C::LightBlue => (95, 95, 255),
        C::LightMagenta => (255, 0, 255),
        C::LightCyan => (0, 255, 255),
        C::White => (255, 255, 255),
        // Reset / Indexed / 未知：按亮色处理（终端默认前景多为浅色）
        _ => (255, 255, 255),
    };
    let luma = (r * 299 + g * 587 + b * 114) / 1000;
    if luma >= 128 {
        C::Black
    } else {
        C::White
    }
}

/// 语义色 → 背景 Style（91 段落光标高亮；色值仍单点来自本文件）。
pub fn bg(c: Color) -> ratatui::style::Style {
    ratatui::style::Style::default().bg(to_tcolor(c))
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if COLOR_ON.load(Ordering::Relaxed) {
            f.write_str("\x1b[")?;
            f.write_str(self.0)?;
            f.write_str("m")
        } else {
            Ok(())
        }
    }
}

pub static RST: Color = Color("0");
pub static DIM: Color = Color("2");
pub static CYAN: Color = Color("1;36");
/// help 段落标题（Options/Examples 等）：加粗 + 下划线
pub static YELLOW: Color = Color("33");
pub static MAGENTA: Color = Color("35");
pub static GREEN: Color = Color("32");
pub static BLUE: Color = Color("34");
pub static RED: Color = Color("31");

pub fn has_chapter_prefix(title: &str) -> bool {
    title.starts_with('第') || title.starts_with(|c: char| c.is_ascii_digit())
}

pub fn chapter_heading(ch: &Chapter) -> String {
    if has_chapter_prefix(&ch.title) {
        ch.title.clone()
    } else {
        format!("第{}章 {}", ch.index, ch.title)
    }
}

pub fn format_filename(template: &str, ch: &Chapter) -> String {
    template
        .replace("{idx04}", &format!("{:04}", ch.index))
        .replace("{idx}", &ch.index.to_string())
        .replace("{title}", &sanitize_filename(&ch.title))
}

pub fn filter_by_range<'a>(
    chapters: &'a [Chapter],
    range: Option<&crate::types::ChapterRange>,
) -> Vec<&'a Chapter> {
    chapters
        .iter()
        .filter(|c| range.is_none_or(|r| r.contains(c.index)))
        .collect()
}

pub fn bar_style(colors: &str, _concurrent: usize) -> ProgressStyle {
    ProgressStyle::default_bar()
        .template(&format!(
            "[{{elapsed_precise}}] {{spinner:.cyan}} {{percent}} {{bar:24.{colors}}} {{pos}}/{{len}} {{msg}}"
        ))
        .unwrap()
        .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ")
        .progress_chars("━▶")
}

// Braille 动画线程：progress() 起、clear_progress() 停
static SPIN_STOP: AtomicBool = AtomicBool::new(false);
static SPIN_ACTIVE: AtomicBool = AtomicBool::new(false);
// 暂停协议：note() 置 PAUSE → 线程挂起并回 ACK → note 擦行输出 → 解除 PAUSE
static SPIN_PAUSE: AtomicBool = AtomicBool::new(false);
static SPIN_PAUSED: AtomicBool = AtomicBool::new(false);
static SPIN_HANDLE: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(None);
// 当前运行中的 indicatif 进度条（with_progress_async 注册），note() 优先经它输出
static ACTIVE_PB: std::sync::Mutex<Option<ProgressBar>> = std::sync::Mutex::new(None);
// 132m R1：TUI（alt screen）活动期——progress/clear_progress/note 一律 no-op。
// ratatui diff 不知外部 stderr 改写，`\r  ` 会覆盖行首、`\x1b[2K` 会擦整行
// （边框/底框行），且永不回写修复；触发源=切章 reload/预取/预取线程的 API 调用。
static TUI_ACTIVE: AtomicBool = AtomicBool::new(false);

/// TUI 会话守卫：进入 raw/alt screen 前持有（先停旧 spinner），Drop 恢复 stderr 输出。
/// 置位点 = util::tui_session_acquire（read::event_loop / navui::run 共用会话，132l 合并原 TuiGuard）。
// 132l：TUI 会话交接——navui 选中 → reader 之间不退出 alt screen（消 R4 主屏闪现）。
// keep=true 表示持有方是 Cmd::View（终到 reader）：navui 返回选中时保留会话；
// 其他流（fq search 等）keep=false → navui 返回即 release，行为与旧一致。
static TUI_SESSION: AtomicBool = AtomicBool::new(false);
static TUI_KEEP: AtomicBool = AtomicBool::new(false);

pub fn tui_session_keep(v: bool) {
    TUI_KEEP.store(v, Ordering::SeqCst);
}
pub fn tui_session_keep_wanted() -> bool {
    TUI_KEEP.load(Ordering::SeqCst)
}
pub fn tui_session_held() -> bool {
    TUI_SESSION.load(Ordering::SeqCst)
}

/// 进入（或复用）alt screen 会话：raw+alt+stderr 静默。已在会话内则 no-op。
pub fn tui_session_acquire() -> Result<(), String> {
    if TUI_SESSION.swap(true, Ordering::SeqCst) {
        return Ok(()); // 已持有（navui 交接）——不重复 Enter，raw 保持
    }
    stop_spinner();
    TUI_ACTIVE.store(true, Ordering::SeqCst);
    if let Err(e) = crossterm::terminal::enable_raw_mode() {
        TUI_SESSION.store(false, Ordering::SeqCst);
        TUI_ACTIVE.store(false, Ordering::SeqCst);
        return Err(e.to_string());
    }
    if let Err(e) = crossterm::execute!(
        std::io::stdout(),
        crossterm::terminal::EnterAlternateScreen,
        // 134i：鼠标+触摸捕获（触摸在 Linux/Termux 终端产生同款 xterm 鼠标序列）
        crossterm::event::EnableMouseCapture
    ) {
        let _ = crossterm::terminal::disable_raw_mode();
        TUI_SESSION.store(false, Ordering::SeqCst);
        TUI_ACTIVE.store(false, Ordering::SeqCst);
        return Err(e.to_string());
    }
    Ok(())
}

/// 结束会话（未持有则 no-op）：disable raw + Leave alt + 解除 stderr 静默。
pub fn tui_session_release() {
    if TUI_SESSION.swap(false, Ordering::SeqCst) {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::DisableMouseCapture,
            crossterm::terminal::LeaveAlternateScreen
        );
        TUI_ACTIVE.store(false, Ordering::SeqCst);
        stop_spinner();
    }
}

fn stop_spinner() {
    SPIN_STOP.store(true, Ordering::SeqCst);
    // 165：take 到局部再 join——edition2021 下 if let 条件里的 guard 活到块尾，
    // 原写法 join 期间（线程 120ms sleep 周期）持全局 spinner 锁阻塞并发 progress
    let h = SPIN_HANDLE.lock().unwrap().take();
    if let Some(h) = h {
        let _ = h.join();
    }
}

/// 进度动画期间的安全输出（TUI.md §6）：进度行不以换行结束，直接 eprintln 会把
/// 日志接在进度行尾并推走光标，导致进度帧/擦行错位、屏幕残留两行。本函数按
/// 「暂停进度 → 擦行 → 输出 → 进度在下一行继续」的协议输出；无进度运行时等价 eprintln。
pub fn note(line: &str) {
    if TUI_ACTIVE.load(Ordering::SeqCst) {
        return; // 132m①：alt screen 内 eprintln 会推走上边框 → 滚屏闪一下
    }
    // indicatif 运行中：pb.println 自带清行/重画，非 TTY（hidden pb）则退回 eprintln
    if let Some(pb) = ACTIVE_PB.lock().unwrap().clone() {
        if !pb.is_hidden() {
            pb.println(line);
            return;
        }
    }
    if SPIN_ACTIVE.load(Ordering::SeqCst) {
        SPIN_PAUSE.store(true, Ordering::SeqCst);
        // 等线程确认挂起（帧周期 120ms，上限 300ms 兜底）
        let deadline = std::time::Instant::now() + Duration::from_millis(300);
        while !SPIN_PAUSED.load(Ordering::SeqCst)
            && !SPIN_STOP.load(Ordering::SeqCst)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        eprint!("\x1b[2K\r");
        eprintln!("{line}");
        SPIN_PAUSE.store(false, Ordering::SeqCst);
        return;
    }
    eprintln!("{line}");
}

/// stderr 阶段进度（Braille 动画 `  msg ⠋`）。仅 TTY 打印，完成后用
/// [`clear_progress`] 停动画并擦行，保证 stdout 只剩结果数据。
pub fn progress(msg: &str) {
    use std::io::IsTerminal;
    if TUI_ACTIVE.load(Ordering::SeqCst) || !std::io::stderr().is_terminal() {
        return; // 132m①：TUI 内不起 spinner（120ms 帧会写进托管行）
    }
    stop_spinner();
    SPIN_STOP.store(false, Ordering::SeqCst);
    SPIN_ACTIVE.store(true, Ordering::SeqCst);
    let m = msg.to_string();
    let handle = std::thread::spawn(move || {
        use std::io::Write;
        const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        let mut i = 0usize;
        while !SPIN_STOP.load(Ordering::SeqCst) {
            if SPIN_PAUSE.load(Ordering::SeqCst) {
                SPIN_PAUSED.store(true, Ordering::SeqCst);
                while SPIN_PAUSE.load(Ordering::SeqCst) && !SPIN_STOP.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                SPIN_PAUSED.store(false, Ordering::SeqCst);
                continue;
            }
            eprint!("\r  {DIM}{m} {}{RST}", FRAMES[i % FRAMES.len()]);
            std::io::stderr().flush().ok();
            i += 1;
            std::thread::sleep(Duration::from_millis(120));
        }
    });
    *SPIN_HANDLE.lock().unwrap() = Some(handle);
}

/// 停止 [`progress`] 动画并擦除当前行。
pub fn clear_progress() {
    stop_spinner();
    SPIN_ACTIVE.store(false, Ordering::SeqCst);
    if TUI_ACTIVE.load(Ordering::SeqCst) {
        return; // 132m①：TUI 内绝不 `\x1b[2K`（擦掉的是边框/底框行）
    }
    use std::io::IsTerminal;
    if std::io::stderr().is_terminal() {
        eprint!("\x1b[2K\r");
    }
}

pub fn json_esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub async fn with_retry_async<F, Fut, T>(label: &str, f: F, max: u32) -> Result<T, String>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let mut last_err = String::new();
    for i in 0..max {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                last_err = e;
                if i + 1 < max {
                    tokio::time::sleep(Duration::from_secs(1 << i)).await;
                }
            }
        }
    }
    // 163⑦：label=重试对象（原「重试2次后失败」不说做什么的请求）
    Err(format!("{label}重试{max}次后失败: {last_err}"))
}

pub async fn with_verbose_async<F, Fut, T>(f: F, label: &str, enabled: bool) -> T
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    if enabled {
        note(&format!("  [verbose] {label} 开始"));
    }
    let result = f().await;
    if enabled {
        note(&format!("  [verbose] {label} 完成"));
    }
    result
}

pub async fn with_progress_async<T, U, F, Fut>(
    items: Vec<T>,
    total: usize,
    concurrent: usize,
    colors: &str,
    work: F,
) -> (usize, usize, Vec<String>)
where
    T: Send + 'static,
    U: Send + 'static,
    F: Fn(T, ProgressBar) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<U, String>> + Send,
{
    if items.is_empty() {
        return (0, 0, Vec::new());
    }

    let pb = ProgressBar::new(total as u64);
    pb.set_style(bar_style(colors, concurrent));
    pb.enable_steady_tick(Duration::from_millis(120));
    *ACTIVE_PB.lock().unwrap() = Some(pb.clone());

    let skipped = total - items.len();
    pb.inc(skipped as u64);

    let semaphore = Arc::new(tokio::sync::Semaphore::new(concurrent.max(1)));
    let errors = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let work = Arc::new(work);
    let mut handles = Vec::with_capacity(items.len());

    for item in items {
        let permit = semaphore.clone().acquire_owned().await.unwrap();
        let pb = pb.clone();
        let errs = errors.clone();
        let work = work.clone();

        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let result = work(item, pb.clone()).await;
            if let Err(e) = &result {
                if let Ok(mut v) = errs.lock() {
                    v.push(e.clone());
                }
            }
            pb.inc(1);
        }));
    }

    for h in handles {
        // 165：work 内 panic 不再 unwrap 崩整批下载/转换
        if let Err(e) = h.await {
            if let Ok(mut v) = errors.lock() {
                v.push(format!("任务 panic: {e}"));
            }
        }
    }

    pb.finish_and_clear();
    ACTIVE_PB.lock().unwrap().take();
    let errs = errors.lock().map(|v| v.clone()).unwrap_or_default();
    let fail = errs.len();
    let ok = total - skipped - fail;
    (ok, fail, errs)
}

/// 失败分组收据：同类错误最多展示 3 条 + 计数，其余收敛（TUI.md §6 错误分组）。
pub fn print_failures(errs: &[String], retry_hint: &str) {
    if errs.is_empty() {
        return;
    }
    let show: Vec<&str> = errs.iter().take(3).map(|s| s.as_str()).collect();
    let more = if errs.len() > 3 { " …" } else { "" };
    eprintln!(
        "  {RED}err{RST} 失败 {} 项 · {}{}{}",
        errs.len(),
        show.join(" · "),
        more,
        retry_hint
    );
}

/// 按 `.a.b[0].c` 形式提取 JSON 字段（jq 子集，供 `fq api --jq` 与封装子命令共用）
///
/// 段语法：`键名`、`键名[n]`（取下标）、`键名[]`（数组展开，多结果合并为数组）。
/// 前导点可省略。
///
/// # 返回
/// - 命中返回对应值（展开产生多个结果时为数组），任一段无匹配返回 `None`
pub fn jq_extract(v: &serde_json::Value, filter: &str) -> Option<serde_json::Value> {
    let mut cur = vec![v.clone()];
    for seg in filter.split('.').filter(|s| !s.trim().is_empty()) {
        let mut next = Vec::new();
        for item in &cur {
            jq_step(item, seg.trim(), &mut next)?;
        }
        if next.is_empty() {
            return None;
        }
        cur = next;
    }
    if cur.len() == 1 {
        cur.pop()
    } else {
        Some(serde_json::Value::Array(cur))
    }
}

/// 单段前进：处理 `键名` / `键名[n]` / `键名[]`，结果追加到 `out`
fn jq_step(item: &serde_json::Value, seg: &str, out: &mut Vec<serde_json::Value>) -> Option<()> {
    if let Some(key) = seg.strip_suffix("[]") {
        let base = if key.is_empty() {
            Some(item)
        } else {
            item.get(key)
        };
        for x in base?.as_array()? {
            out.push(x.clone());
        }
    } else if let Some(i) = seg.find('[') {
        let key = &seg[..i];
        let idx = seg[i..]
            .trim_start_matches('[')
            .split(']')
            .next()?
            .parse::<usize>()
            .ok()?;
        let base = if key.is_empty() { item } else { item.get(key)? };
        out.push(base.get(idx)?.clone());
    } else {
        out.push(item.get(seg)?.clone());
    }
    Some(())
}

/// jq 提取结果的展示形式：字符串去引号直出，Null 空行，其余紧凑 JSON
pub fn jq_display(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// 132a（m0401 ①②）：本地路径输入识别——`~/`、相对、绝对且已存在 → Some。
/// `@shelf…` 与普通关键词（数字 id、书名）永不误判。
pub fn local_path(t: &str) -> Option<std::path::PathBuf> {
    let s = t.trim();
    if s.is_empty() || s.starts_with('@') {
        return None;
    }
    let p: std::path::PathBuf = if s == "~" {
        crate::types::get_home()
    } else if let Some(rest) = s.strip_prefix("~/") {
        crate::types::get_home().join(rest)
    } else {
        std::path::PathBuf::from(s)
    };
    p.exists().then_some(p)
}

/// 133b：加载 spinner 帧（10 帧 braille，与 reader ⠹ 同族）——每调用推进一帧，
/// navui 加载态按 150ms tick 重绘即成动画；文本调用方（search/filetree preview）取当前帧。
const SPIN_FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
static SPIN_TICK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn spinner_tick() -> char {
    let i = SPIN_TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % SPIN_FRAMES.len();
    SPIN_FRAMES[i]
}

// 132m④⑦：同步输出（?2026）深度计数抽 util——read/navui 共用；RAII guard
// 防 `?` 提前 return 跳过 End 卡深度（R5）。depth 0→1 发 Begin、1→0 发 End。
static SYNC_DEPTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub struct SyncGuard;
impl Drop for SyncGuard {
    fn drop(&mut self) {
        use std::io::Write;
        if SYNC_DEPTH.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            let _ = crossterm::execute!(
                std::io::stdout(),
                crossterm::terminal::EndSynchronizedUpdate
            );
            let _ = std::io::stdout().flush();
        }
    }
}

/// 进入同步段；用 `let _sg = sync_begin();` 绑定，drop（或显式 drop）时闭段。
pub fn sync_begin() -> SyncGuard {
    use std::io::Write;
    if SYNC_DEPTH.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::terminal::BeginSynchronizedUpdate
        );
        let _ = std::io::stdout().flush();
    }
    SyncGuard
}

/// 134l：手势方向轴锁定（触摸/鼠标拖动 Drag 流纯逻辑，供测试）。
/// Down 后首个有效 Δ 判轴（|Δy|>|Δx|→V、|Δx|>|Δy|→H、相等等下一个），
/// 锁定后同轴出 delta、异轴丢弃（防斜向抖动混轴）；Up 调 `reset`。
#[derive(Default, Debug, PartialEq, Eq)]
pub struct GestureAxis {
    /// (x, y) 上一个 Drag/锚点
    last: Option<(i32, i32)>,
    axis: Option<GestureAxisKind>,
    /// 134n：锁轴前累计位移（首点方向不可靠——微抖锁错轴=跳行/竖横双触发根因）
    acc: (i32, i32),
    /// 12b：手势起点（Down 锚定，feed 不覆盖）——Up 时与落点比对判 tap
    origin: Option<(i32, i32)>,
}

/// 134n：锁轴阈值（累计位移 ≥ 此值才定轴，px）。
const GESTURE_LOCK_PX: i32 = 4;

/// 12b：tap 判定容差（Up 与 Down 起点双向各 ≤ 此格数=点击，否则=拖动已处理）。
const TAP_SLOP: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureAxisKind {
    /// 上下滑（竖轴）
    V,
    /// 左右滑（横轴）
    H,
}

impl GestureAxis {
    /// 手势开始（Down）：锚定起点、清轴、清累计。
    pub fn begin(&mut self, x: u16, y: u16) {
        self.last = Some((x as i32, y as i32));
        self.origin = Some((x as i32, y as i32));
        self.axis = None;
        self.acc = (0, 0);
    }

    /// 手势结束（Up）：复位。
    pub fn reset(&mut self) {
        self.last = None;
        self.origin = None;
        self.axis = None;
        self.acc = (0, 0);
    }

    /// 12b：Up 时 tap 判定——落点与 Down 起点双向 ≤ TAP_SLOP 返回起点坐标
    /// （象限按按下位置算），否则 None=拖动（已由 feed 处理或未到锁轴阈值）。
    pub fn tap_point(&self, x: u16, y: u16) -> Option<(u16, u16)> {
        let (ox, oy) = self.origin?;
        let (dx, dy) = (x as i32 - ox, y as i32 - oy);
        (dx.abs() <= TAP_SLOP && dy.abs() <= TAP_SLOP).then_some((ox as u16, oy as u16))
    }

    /// 每个 Drag 点喂入。返回 (轴, 该轴位移增量)；锁轴前或退化 Δ 返回 None。
    /// 134n：先累计位移 ≥ GESTURE_LOCK_PX 再按累计方向锁轴（首点 1-2px 微抖
    /// 锁错轴 → 后续整段手势量算错轴=跳行/竖横双触发；锁前不输出量）。
    pub fn feed(&mut self, x: u16, y: u16) -> Option<(GestureAxisKind, i32)> {
        let (px, py) = self.last?;
        let (cx, cy) = (x as i32, y as i32);
        let (dx, dy) = (cx - px, cy - py);
        self.last = Some((cx, cy));
        let axis = match self.axis {
            Some(a) => a,
            None => {
                self.acc.0 += dx;
                self.acc.1 += dy;
                let (ax, ay) = self.acc;
                if ax.abs() + ay.abs() < GESTURE_LOCK_PX {
                    return None; // 未到阈值：不锁轴不输出
                }
                if ay.abs() > ax.abs() {
                    GestureAxisKind::V
                } else if ax.abs() > ay.abs() {
                    GestureAxisKind::H
                } else {
                    return None; // 精确 45°：不锁，下点再判
                }
            }
        };
        self.axis = Some(axis);
        let delta = match axis {
            GestureAxisKind::V => dy,
            GestureAxisKind::H => dx,
        };
        (delta != 0).then_some((axis, delta))
    }
}

/// 134k：过渡可动画判定（103⑮ 原 read 私有，抽共享）——位移 ≤2 屏才动画，大跳单帧。
pub fn scroll_animateable(old: u64, new: u64, view: usize) -> bool {
    let v = (view as i64).max(1) * 2;
    ((new as i64) - (old as i64)).abs() <= v
}

/// 12n（m0656 平滑滚动）：ease-out cubic 插值——起步大步、尾段平滑收敛
///（与 128 翻页 flip_off 同缓动），端点精确（k=0→old、k=frames→new）；
/// 取代原线性 scroll_lerp（12n 死代码删除）。
pub fn scroll_lerp_ease(old: u64, new: u64, k: u32, frames: u32) -> u64 {
    let f = frames.max(1) as f64;
    let t = (k.min(frames) as f64 / f).clamp(0.0, 1.0);
    let u = 1.0 - t;
    let eased = 1.0 - u * u * u; // ease-out cubic
    let v = old as f64 + (new as f64 - old as f64) * eased;
    (v.round() as i128).clamp(0, u64::MAX as i128) as u64
}

/// 134k：帧间排队输入检测（poll 只查不消费）——连按时让位动画（130 思路共享）。
/// m1405（平板无动画根因）：动画期间暂存的非实时事件——主循环经
/// `take_pending_event` 优先消费，保序不丢键。
static PENDING_EV: std::sync::Mutex<std::collections::VecDeque<crossterm::event::Event>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

/// 取出动画期间暂存的事件（与 backlog 交叉时 backlog 更早、优先）。
pub fn take_pending_event() -> Option<crossterm::event::Event> {
    PENDING_EV.lock().ok()?.pop_front()
}

/// 134k：动画让位检查。m1405 修复——队列事件全部 drain：
/// - Mouse（触摸手势 Drag/Up 积压）**暂存不打断**：否则手势翻页动画首帧即断
///   （平板「完全没动画」根因）；动画后回主循环消费，手势轨迹保序。
/// - 非 Mouse（Key/Resize）暂存并返回 true：连按翻页让位语义保留。
pub fn input_pending() -> bool {
    let mut yield_now = false;
    while crossterm::event::poll(std::time::Duration::ZERO).unwrap_or(false) {
        match crossterm::event::read() {
            Ok(ev @ crossterm::event::Event::Mouse(_)) => {
                let _ = PENDING_EV.lock().map(|mut q| q.push_back(ev));
            }
            Ok(ev) => {
                let _ = PENDING_EV.lock().map(|mut q| q.push_back(ev));
                yield_now = true;
            }
            Err(_) => break,
        }
    }
    yield_now
}

/// 134k：帧预算 sleep——draw 计入 16ms 内，剩余才睡（122② 思路共享）。
pub fn frame_sleep(frame_start: std::time::Instant) {
    let budget = std::time::Duration::from_millis(16);
    let used = frame_start.elapsed();
    if used < budget {
        std::thread::sleep(budget - used);
    }
}

/// 134d（m265）+12l（m0642 黄金分割美学/m0645 比值随宽高比自适应）：目录栏宽度。
/// - override > 0：固定列数（config `ui.nav_width`），clamp 到 [12, 宽-20]
/// - 自动：`base = 宽 × 0.382`（黄金分割点，nav:content = 1:φ，目录占小份）× 宽高比修正——
///   竖高型 ratio<2.5（如 60×40）目录加大 ×1.3；宽扁型 ratio>4.5（如 200×30）收窄 ×0.7
pub fn nav_width(total_w: u16, total_h: u16, override_w: u16) -> u16 {
    if override_w > 0 {
        return override_w.clamp(12, total_w.saturating_sub(20).max(12));
    }
    let base: u16 = ((total_w as f32) * 0.382).round() as u16; // 12l：黄金分割点替代分档表
    let ratio = total_w as f32 / (total_h.max(1) as f32);
    let scaled = if ratio < 2.5 {
        (base as f32 * 1.3).round() as u16 // 竖高：列多、纵向富余
    } else if ratio > 4.5 {
        (base as f32 * 0.7).round() as u16 // 宽扁：保正文行宽
    } else {
        base
    };
    scaled.clamp(12, total_w.saturating_sub(20).max(12))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gesture_axis_lock_and_dedup() {
        // 134l：竖滑定轴→同轴出量；横滑定轴；斜向 45° 等待；异轴丢弃；复位
        let mut g = GestureAxis::default();
        g.begin(10, 10);
        // 首点 dy=5 > dx=1 → V
        assert_eq!(g.feed(11, 15), Some((GestureAxisKind::V, 5)));
        // 异轴（纯横）丢弃，但仍推进 last
        assert_eq!(g.feed(31, 15), None);
        // 同轴继续出量（横被锁丢弃后 V 的 y 位移）
        assert_eq!(g.feed(31, 20), Some((GestureAxisKind::V, 5)));
        // 斜向等轴时：新手势
        g.begin(0, 0);
        assert_eq!(g.feed(5, 5), None); // 45° 不判轴
        assert_eq!(g.feed(5, 9), Some((GestureAxisKind::V, 4))); // y 胜出定轴
                                                                 // H 轴
        let mut g2 = GestureAxis::default();
        g2.begin(50, 5);
        assert_eq!(g2.feed(40, 6), Some((GestureAxisKind::H, -10)));
        assert_eq!(g2.feed(30, 20), Some((GestureAxisKind::H, -10))); // 锁 H：按 x 出量，y 分量忽略
        assert_eq!(g2.feed(30, 25), None); // 纯竖点在 H 轴下：dx=0 → 无量
        g2.reset();
        assert_eq!(g2.feed(1, 1), None); // 复位后无锚点
    }

    #[test]
    fn gesture_tap_point_slop() {
        // 12b：Up 落点与 Down 起点双向 ≤ TAP_SLOP(3) 才算 tap（返回起点坐标）
        let mut g = GestureAxis::default();
        g.begin(10, 10);
        assert_eq!(g.tap_point(10, 10), Some((10, 10)), "原地点=tap");
        assert_eq!(
            g.tap_point(12, 11),
            Some((10, 10)),
            "容差内微移=tap，按起点判象限"
        );
        assert_eq!(g.tap_point(14, 10), None, "横向超 slop=拖动");
        assert_eq!(g.tap_point(10, 6), None, "纵向超 slop=拖动");
        // feed（拖动）不覆盖 origin
        g.begin(0, 0);
        let _ = g.feed(5, 5);
        let _ = g.feed(5, 9);
        assert_eq!(g.tap_point(2, 1), Some((0, 0)), "拖后微回起点仍判 tap");
        assert_eq!(g.tap_point(20, 0), None, "拖后远点=非 tap");
        g.reset();
        assert_eq!(g.tap_point(0, 0), None, "复位后无 origin");
    }

    #[test]
    fn scroll_lerp_ease_endpoints_and_front_load() {
        // 12n：ease-out cubic——端点精确，中段进度领先线性（起步大步、尾段收敛）
        use super::scroll_lerp_ease;
        assert_eq!(scroll_lerp_ease(10, 30, 0, 8), 10, "k=0 落 old");
        assert_eq!(scroll_lerp_ease(10, 30, 8, 8), 30, "k=frames 落 new");
        let mid = scroll_lerp_ease(0, 100, 4, 8);
        let linear = 50;
        assert!(mid > linear && mid <= 100, "中段 {mid} 应领先线性 {linear}");
        // 末帧单调收敛到 new
        let k7 = scroll_lerp_ease(0, 100, 7, 8);
        assert!(k7 >= mid && k7 <= 100, "k=7 {k7} 在 mid 与 new 之间");
    }

    #[test]
    fn gesture_axis_accumulates_before_lock() {
        // 134n：锁轴前累计 ≥4px——微抖起手（先竖 2px 再横滑）最终锁 H（跳行/竖横双触发修复）
        let mut g = GestureAxis::default();
        g.begin(0, 0);
        assert_eq!(g.feed(1, 2), None); // 累计 3 < 4：不锁不输出
        assert_eq!(g.feed(10, 3), Some((GestureAxisKind::H, 9))); // 累计 (11,5) → 横主导锁 H、dx=9
                                                                  // 锁前多点分步
        let mut g2 = GestureAxis::default();
        g2.begin(0, 0);
        assert_eq!(g2.feed(1, 0), None); // 累计 (1,0) =1
        assert_eq!(g2.feed(2, 1), None); // 累计 (2,1) =3 <4
        assert_eq!(g2.feed(5, 1), Some((GestureAxisKind::H, 3))); // 累计 (5,1) 锁 H、dx=3
                                                                  // 锁前纯竖微抖未到阈值即复位 → 不产生意外竖滚
        let mut g3 = GestureAxis::default();
        g3.begin(50, 50);
        assert_eq!(g3.feed(50, 52), None); // 累计 2 < 4
        g3.reset();
        assert_eq!(g3.feed(50, 60), None); // 复位后锚点丢
    }

    #[test]
    fn nav_width_scales_with_aspect_ratio() {
        use super::nav_width;
        // 12l 黄金分割：base=宽×0.382
        // 80×24 标准宽高比 3.3 → 80×0.382≈31（原分档 28）
        assert_eq!(nav_width(80, 24, 0), 31);
        // 60×40 竖高 1.5 → 23×1.3≈30（原分档 21）
        assert_eq!(nav_width(60, 40, 0), 30);
        // 200×30 宽扁 6.7 → 76×0.7≈53（原分档 28）
        assert_eq!(nav_width(200, 30, 0), 53);
        // override 固定
        assert_eq!(nav_width(80, 24, 30), 30);
        // override 超宽 clamp 到 宽-20
        assert_eq!(nav_width(40, 24, 99), 20);
    }

    /// 112① 复合样式规格：颜色+reverse 高亮块 / 纯色 / bold+未知忽略 / normal 覆盖 / 空串。
    #[test]
    fn parse_style_spec_tokens() {
        use ratatui::style::{Color, Modifier};
        let s = parse_style_spec("#5f87ff,reverse");
        assert_eq!(s.bg, Some(Color::Rgb(0x5f, 0x87, 0xff)), "reverse 应 bg=色");
        assert_eq!(s.fg, Some(Color::Black), "luma≥128 应黑字");
        let s = parse_style_spec("cyan");
        assert_eq!(s.fg, Some(Color::Cyan));
        assert!(s.bg.is_none(), "无 reverse 不应有 bg");
        let s = parse_style_spec("red,bold,sparkle");
        assert_eq!(s.fg, Some(Color::Red), "未知 token 忽略");
        assert!(s.add_modifier.contains(Modifier::BOLD));
        let s = parse_style_spec("#5f87ff,reverse,normal");
        assert!(s.bg.is_none(), "normal 应去反色");
        assert_eq!(s.fg, Some(Color::Rgb(0x5f, 0x87, 0xff)));
        let s = parse_style_spec("");
        assert!(s.fg.is_none() && s.bg.is_none(), "空串=默认样式");
    }

    use super::{jq_extract, parse_style_spec, rev, shelf_group_prefix};
    use serde_json::json;

    /// 100：组前缀两形态与边界（空组/无前缀/路径不误判）。
    #[test]
    fn parse_at_forms() {
        use super::{parse_at, AtRef};
        assert_eq!(
            parse_at("@shelf/Reading/诡秘之主"),
            Some(AtRef::Tree {
                keyword: "shelf".into(),
                path: vec!["Reading".into(), "诡秘之主".into()]
            })
        );
        assert_eq!(
            parse_at("@shelf/"),
            Some(AtRef::Tree {
                keyword: "shelf".into(),
                path: vec![]
            })
        );
        assert_eq!(
            parse_at("@shelf"),
            Some(AtRef::Tree {
                keyword: "shelf".into(),
                path: vec![]
            })
        );
        assert_eq!(
            parse_at("@shelf.阅读"),
            Some(AtRef::Tree {
                keyword: "shelf".into(),
                path: vec!["阅读".into()]
            })
        );
        assert_eq!(
            parse_at("@shelf:search诡秘之主"),
            Some(AtRef::Op {
                keyword: "shelf".into(),
                op: "search".into(),
                arg: "诡秘之主".into()
            })
        );
        assert_eq!(
            parse_at("@bookmarks/list"),
            Some(AtRef::Tree {
                keyword: "bookmarks".into(),
                path: vec!["list".into()]
            })
        );
        // 12m：@latest 域选择（Op arg 允许空）与 @history/@latest 路径树
        assert_eq!(
            parse_at("@latest:shelf"),
            Some(AtRef::Op {
                keyword: "latest".into(),
                op: "shelf".into(),
                arg: String::new()
            })
        );
        assert_eq!(
            parse_at("@latest"),
            Some(AtRef::Tree {
                keyword: "latest".into(),
                path: vec![]
            })
        );
        assert_eq!(
            parse_at("@history"),
            Some(AtRef::Tree {
                keyword: "history".into(),
                path: vec![]
            })
        );
        assert_eq!(parse_at("7185478854738185271"), None);
        assert_eq!(parse_at("@"), None);
        assert_eq!(parse_at("@:search词"), None);
        assert_eq!(parse_at("@shelf:"), None);
    }

    /// 100：组前缀两形态与边界（空组/无前缀/路径不误判）。
    #[test]
    fn shelf_group_prefix_forms() {
        assert_eq!(shelf_group_prefix("@shelf/Reading"), Some("Reading"));
        assert_eq!(shelf_group_prefix(" @shelf.Reading "), Some("Reading"));
        assert_eq!(shelf_group_prefix("@shelf/"), None);
        assert_eq!(shelf_group_prefix("@shelf"), None);
        assert_eq!(shelf_group_prefix("诡秘之主"), None);
        assert_eq!(shelf_group_prefix("./read/MkLv"), None);
    }

    #[test]
    fn rev_explicit_bg_with_contrast_fg() {
        use ratatui::style::Color as C;
        // 亮色槽 → 黑字；暗色槽 → 白字；显式 bg 不依赖 reverse video（103⑱ 透明修复）
        let st = rev(C::Rgb(255, 255, 0));
        assert_eq!(st.bg, Some(C::Rgb(255, 255, 0)));
        assert_eq!(st.fg, Some(C::Black));
        let st = rev(C::Rgb(10, 10, 10));
        assert_eq!(st.bg, Some(C::Rgb(10, 10, 10)));
        assert_eq!(st.fg, Some(C::White));
        let st = rev(C::Cyan);
        assert_eq!(st.bg, Some(C::Cyan));
        assert_eq!(st.fg, Some(C::Black));
        // 断言里不出现 REVERSED：透明问题根因
        assert!(st.add_modifier.is_empty());
    }

    #[test]
    fn spinner_tick_rotates_ten_frames() {
        use super::{spinner_tick, SPIN_FRAMES};
        let seen: Vec<char> = (0..10).map(|_| spinner_tick()).collect();
        for c in &seen {
            assert!(SPIN_FRAMES.contains(c), "未知帧 {c:?}");
        }
        // 连续两次调用不同（相邻帧不重复）
        assert_ne!(seen[0], seen[1]);
    }

    #[test]
    fn test_jq_simple_key() {
        let v = json!({"data": {"book_name": "十日终焉"}});
        assert_eq!(jq_extract(&v, "data.book_name"), Some(json!("十日终焉")));
    }

    #[test]
    fn test_jq_index() {
        let v = json!({"list": [{"t": "甲"}, {"t": "乙"}]});
        assert_eq!(jq_extract(&v, "list[1].t"), Some(json!("乙")));
    }

    #[test]
    fn test_jq_spread() {
        let v = json!({"cells": [{"books": [{"n": 1}, {"n": 2}]}, {"books": [{"n": 3}]}]});
        assert_eq!(jq_extract(&v, "cells[].books[].n"), Some(json!([1, 2, 3])));
    }

    #[test]
    fn test_jq_miss() {
        let v = json!({"a": 1});
        assert_eq!(jq_extract(&v, "a.b"), None);
    }
}
