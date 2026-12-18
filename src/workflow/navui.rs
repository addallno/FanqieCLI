//! 通用两栏导航选择 UI（yazi 式：两栏 Block 标题=路径/选中项，列表 + 预览，? 帮助）。
//! 126③ 泛化拍板（m0362）：不绑定 shelf，数据源由 NavSource trait 注入，后续功能复用。
//! 键位 jk/↑↓ 移动、h/←/Backspace 上级、l/→/Enter 进入或选择、g/G 首尾、? 帮助、q/Esc 取消（帮助开时 ?/Esc 关帮助）。
//! 非终端环境 available()=false，调用方回退非交互路径。

use crate::util::{RED, RST};
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::io::IsTerminal;

/// 导航条目：Dir=可进入的目录；Leaf=叶子（选中返回）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Dir(String),
    Leaf { name: String, value: String },
}

/// 162④：条目稳定身份（帧间回填用）——Dir 带前缀防与 Leaf value 撞车。
fn item_key(i: &Item) -> String {
    match i {
        Item::Dir(g) => format!("@dir:{g}"),
        Item::Leaf { value, .. } => value.clone(),
    }
}

/// 165：dsecs 帧间缓存（path, revision, 选中身份, 分节表）。
type DsecsCache = (Vec<String>, u64, String, std::rc::Rc<Vec<(String, String)>>);

/// 134c（m265 配色调查落地）：预览段式解析上色——info.rs 同款语义分色。
/// 约定（与各 NavSource::preview 输出对齐）：
/// - 首个非空行=标题（书名/面包屑/组名）→ CYAN+BOLD
/// - 无缩进且后随「两空格缩进行」=段头 → CYAN+BOLD
/// - 两空格缩进=值 → 按段头语义色：作者 MAGENTA / 热度 YELLOW / 简介 DIM /
///   进度·目录·书名 CYAN / 书评 content（user 细分后续 134f）
/// - 纯数字长 id 行 → BLUE；`Enter …`/spinner 提示行 → DIM；其余 → th.content
pub(crate) fn preview_lines(text: &str, th: &crate::theme::ThemeColors) -> Vec<Line<'static>> {
    let lines: Vec<&str> = text.lines().collect();
    // 32①：纯列表形态（全部无缩进、无空行、≥2 行）——组书列表等，
    // 首行不当标题染色、行首空格不保留、不套 th.content 绿（朴素正文色）
    if lines.len() > 1 && lines.iter().all(|l| !l.is_empty() && !l.starts_with(' ')) {
        return lines
            .into_iter()
            .map(|l| Line::from(Span::raw(l.trim().to_string())))
            .collect();
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut header = String::new();
    let mut seen_first = false;
    for (i, l) in lines.iter().enumerate() {
        if l.trim().is_empty() {
            out.push(Line::default());
            continue;
        }
        let is_value = l.starts_with("  ") && !l.trim_start().is_empty();
        if is_value {
            let v = l.trim_start();
            let st = match header.as_str() {
                "作者" => Style::default().fg(Color::Magenta),
                "热度" => Style::default().fg(Color::Yellow),
                // 166③/m1508：简介是阅读内容非装饰——默认色（原 DarkGray
                // 深底对比度≈2:1 看不清）；层次靠段头 CYAN 区分
                "简介" => Style::default(),
                "进度" | "目录" | "书名" | "标题" => Style::default().fg(Color::Cyan),
                _ => Style::default().fg(th.content),
            };
            out.push(Line::from(Span::styled(v.to_string(), st)));
            continue;
        }
        let trimmed = l.trim();
        // 段头判定：无缩进 + 下一行是值行
        let next_is_value = lines
            .get(i + 1)
            .is_some_and(|n| n.starts_with("  ") && !n.trim().is_empty());
        if next_is_value {
            header = trimmed.to_string();
            out.push(Line::from(Span::styled(
                l.to_string(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));
            continue;
        }
        if !seen_first {
            seen_first = true;
            out.push(Line::from(Span::styled(
                l.to_string(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));
            continue;
        }
        if trimmed.chars().all(|c| c.is_ascii_digit()) && trimmed.len() >= 10 {
            out.push(Line::from(Span::styled(
                trimmed.to_string(),
                Style::default().fg(Color::Blue),
            )));
        } else if trimmed.starts_with("Enter ") || trimmed.ends_with("加载中…") {
            // 166③：次要提示保留弱化但升亮一档（DarkGray→244，深底可读）
            out.push(Line::from(Span::styled(
                trimmed.to_string(),
                Style::default().fg(Color::Indexed(244)),
            )));
        } else {
            out.push(Line::from(Span::styled(
                trimmed.to_string(),
                Style::default().fg(th.content),
            )));
        }
    }
    out
}

/// 32③：段式 overview 文本 → 分节列表——段头（无缩进）+ 其后两空格值行（可多行）。
/// 空行忽略（段间分隔）；无段头的散值行归空题节（尾部过滤）。
pub(crate) fn parse_sections(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for l in text.lines() {
        if l.trim().is_empty() {
            continue;
        }
        if l.starts_with("  ") {
            let v = l.trim();
            if let Some(last) = out.last_mut() {
                if !last.1.is_empty() {
                    last.1.push('\n');
                }
                last.1.push_str(v);
            } else {
                out.push((String::new(), v.to_string()));
            }
        } else {
            out.push((l.trim().to_string(), String::new()));
        }
    }
    out.retain(|(t, b)| !t.is_empty() || !b.is_empty());
    out
}

/// 可导航数据源：树 + 面包屑 + 预览（调用方实现，UI 不关心数据域）。
pub trait NavSource {
    /// path 层条目；path 不合法 → Err（由 UI 打印并退出）。
    fn entries(&self, path: &[String]) -> Result<Vec<Item>, String>;
    /// 头部面包屑（如 `@shelf/Reading/` 或文件路径）。
    fn crumb(&self, path: &[String]) -> String;
    /// 右栏预览（sel=None 时为整目录概览）。
    fn preview(&self, path: &[String], sel: Option<&Item>) -> String;

    /// 134f：右框标题用纯条目名（默认=Item name；search 覆盖为纯书名，去作者装饰）。
    fn item_title(&self, sel: Option<&Item>) -> String {
        match sel {
            Some(Item::Dir(g)) => g.clone(),
            Some(Item::Leaf { name, .. }) => name.clone(),
            None => "预览".to_string(),
        }
    }

    /// 27①：右框最终标题（默认=item_title；源可覆写加计数——shelf 组
    /// 「Reading 49本」——标题自带信息，preview 就不必再打重复头行）。
    fn right_title(&self, _path: &[String], sel: Option<&Item>) -> String {
        self.item_title(sel)
    }

    /// 32③：详情分节——Some=选中条目可进详情态（Enter 反转），None=旧行为直接打开。
    /// 约定：首项=("开始阅读", 副文本)、后续=("节名", 节正文)；节正文走 zen 全屏阅读。
    fn detail_sections(
        &self,
        _path: &[String],
        _sel: Option<&Item>,
    ) -> Option<Vec<(String, String)>> {
        None
    }

    /// 134b：光标到底触发增量加载（默认无操作）；完成经 revision 自增触发重绘。
    fn load_more(&self) {}

    /// 数据版本（132c）：预取缓存更新后自增——loop_with poll 超时检测到变化即重绘。
    /// 133b：预览是否处于联网加载态——true 时 navui 按 150ms tick 重绘（spinner 动画）。
    fn loading(&self, _path: &[String], _sel: Option<&Item>) -> bool {
        false
    }

    fn revision(&self) -> u64 {
        0
    }
    /// 列表行文本（默认实现；源可覆写加图标——path 段仍用真实名，m0417 yazi 图标）。
    fn label(&self, item: &Item) -> String {
        match item {
            Item::Dir(g) => format!("{g}/"),
            Item::Leaf { name, .. } => format!(" {name}"),
        }
    }
}

/// 选中动作（纯逻辑，供测试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 134i：鼠标点击定位到条目行
    GotoRow(usize),
    /// 134l：滚轮/竖滑=内容平移（±行，光标钉屏行不随动）
    ScrollView(i64),
    None,
    Up,
    Down,
    Home,
    End,
    Enter,
    /// m1413：Enter 直接打开——List 态 Leaf=进书（用户拍板「选中书 Enter 进书」）、
    /// Dir=进组；Detail 态=原 Enter 语义（开始阅读/展开节）。`l`/`→`=Enter（深入）。
    Open,
    Back,
    Cancel,
    Help,
    Close,
}

/// 134l：内容平移（滚轮/竖滑）——offset clamp 平移，光标保持相对行（钉屏行）。
fn apply_scroll(offset: &mut usize, cursor: &mut usize, d: i64, view: usize, len: usize) {
    if len == 0 {
        return;
    }
    let old = *offset;
    let max = len.saturating_sub(view.max(1));
    let new = (old as i64 + d).clamp(0, max as i64) as usize;
    if new == old {
        return;
    }
    let rel = cursor.saturating_sub(old); // 光标屏幕行不变
    *offset = new;
    *cursor = (new + rel).min(len - 1);
}

/// 134i：鼠标事件 → 动作（纯函数，供测试）。
/// ScrollUp/Down=光标移；左键/拖动在左栏=定位行；双击=进入/选择。
/// `nav_w` 左栏宽、`offset/view` 可视窗、`last_click` 上次左击 (行, 时刻)（双击判定）。
pub fn mouse_action(
    m: &crossterm::event::MouseEvent,
    nav_w: u16,
    offset: usize,
    view: usize,
    entries_len: usize,
    last_click: Option<(usize, std::time::Instant)>,
) -> (Option<Action>, Option<(usize, std::time::Instant)>) {
    use crossterm::event::{Event, MouseEventKind};
    use std::time::{Duration, Instant};
    let mut last = last_click;
    let hit_row = |x: u16, y: u16| -> Option<usize> {
        // 左栏内（x < nav_w）、框内条目区（y>=1，行=offset+可视行）
        if x < nav_w && y >= 1 {
            let r = offset + (y as usize - 1);
            (r < entries_len && y as usize - 1 < view).then_some(r)
        } else {
            None
        }
    };
    let act = match m.kind {
        // 134l：滚轮=内容平移（直接操纵，不借光标代理——消不应期）
        MouseEventKind::ScrollUp => Some(Action::ScrollView(-1)),
        MouseEventKind::ScrollDown => Some(Action::ScrollView(1)),
        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
            if let Some(row) = hit_row(m.column, m.row) {
                // 双击（500ms 内同格）=Enter；否则定位
                let dbl =
                    last.is_some_and(|(r, t)| r == row && t.elapsed() < Duration::from_millis(500));
                last = Some((row, Instant::now()));
                Some(if dbl {
                    Action::Enter
                } else {
                    Action::GotoRow(row)
                })
            } else {
                None
            }
        }
        _ => None,
    };
    let _ = Event::Mouse; // 保持 import 语义清晰
    (act, last)
}

/// 键 → 动作（hjkl/方向键/Enter/q 均支持）。
pub fn key_action(key: crossterm::event::KeyCode) -> Action {
    use crossterm::event::KeyCode as K;
    match key {
        K::Char('j') | K::Down => Action::Down,
        K::Char('k') | K::Up => Action::Up,
        K::Char('g') | K::Home => Action::Home,
        K::Char('G') | K::End => Action::End,
        K::Char('l') | K::Right => Action::Enter,
        // m1413：Enter 直接打开（List=进书，与鼠标双击对齐；Detail=原语义）
        K::Enter => Action::Open,
        K::Char('h') | K::Left | K::Backspace => Action::Back,
        K::Char('?') => Action::Help,
        K::Esc => Action::Close,
        K::Char('q') | K::Char('\u{3}') => Action::Cancel,
        _ => Action::None,
    }
}

/// 是否可进 UI（stdin+stdout 均为终端）。
pub fn available() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// 入口：从 path 起导航 → Some(选中 Leaf) / None（取消或错误）。
/// 调用方负责先拉好数据、选定主题（网络等待在 UI 之前完成，进 UI 即有数据）。
pub fn run<S: NavSource>(src: &S, path: &[String], th: &crate::theme::ThemeColors) -> Option<Item> {
    // 132l：会话 acquire（raw+alt+stderr 静默，132m① 合并）——重复进入为 no-op。
    // 返回选中且持有方是 Cmd::View → 保留会话交 reader（不退 alt，消主屏闪现）；
    // 取消/错误/非 View 流 → 当场 release。
    if crate::util::tui_session_acquire().is_err() {
        return None;
    }
    let res = loop_with(src, path.to_vec(), th);
    if !(res.is_some() && crate::util::tui_session_keep_wanted()) {
        crate::util::tui_session_release();
    }
    res
}

fn loop_with<S: NavSource>(
    src: &S,
    path0: Vec<String>,
    th: &crate::theme::ThemeColors,
) -> Option<Item> {
    use crossterm::event::{self, Event, KeyEventKind};
    let mut path = path0;
    let mut term =
        ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).ok()?;
    let mut cursor = 0usize;
    let mut offset = 0usize;
    let mut show_help = false; // 132f：底栏常显条已删，? 开/关帮助
    let mut last_click: Option<(usize, std::time::Instant)> = None; // 134i 双击判定
    let mut last_key: Option<String> = None; // 162④：帧末记选中身份，下帧回填防漂移
                                             // 165：帧间缓存——path+revision 命中免每帧重建（filetree/shelf 全量磁盘扫描、
                                             // search 全量 clone 的大头）；Rc 复用免逐帧 Vec 分配
    let mut ent_cache: Option<(Vec<String>, u64, std::rc::Rc<Vec<Item>>)> = None;
    let mut dsecs_cache: Option<DsecsCache> = None;
    let mut gesture = crate::util::GestureAxis::default(); // 134l 方向检测
                                                           // 134k：滚动过渡帧数（ui.anim_frames，0/1=关；同 read 克制原则）
    let anim_frames = crate::Config::load().ui_anim_frames.min(12) as u32;
    // 32③：详情态三态栈——List（书列表）→ Detail（分节选择）→ Zen（节正文全屏）
    let mut mode = Mode::List;
    let mut dsel = 0usize; // 详情分节选中
    let mut zen_sel = 0usize; // Zen 打开的节索引
    let mut zen_off = 0u16; // Zen 正文滚动行
    loop {
        let rev = src.revision();
        let hit = ent_cache
            .as_ref()
            .filter(|(p0, r0, _)| *r0 == rev && p0.as_slice() == path)
            .map(|(_, _, it)| it.clone());
        let entries: std::rc::Rc<Vec<Item>> = if let Some(it) = hit {
            it
        } else {
            match src.entries(&path) {
                Ok(e) => {
                    let rc = std::rc::Rc::new(e);
                    ent_cache = Some((path.clone(), rev, rc.clone()));
                    rc
                }
                Err(e) => {
                    crate::util::tui_session_release(); // 132l：还终端再打错误（防丢进 alt 屏）
                    eprintln!("  {RED}err{RST} {e}");
                    return None;
                }
            }
        };
        // 134b：光标到底 → 增量加载下一页（exhausted/inflight 由实现秒回）
        if !entries.is_empty() && cursor + 1 >= entries.len() {
            src.load_more();
        }
        if entries.is_empty() {
            cursor = 0;
        } else if let Some(i) = last_key
            .as_ref()
            .and_then(|k| entries.iter().position(|e| item_key(e) == *k))
        {
            cursor = i; // 162④：按身份回填——文件/组变动后选中不漂移（offset 由可见性逻辑修）
        } else if cursor >= entries.len() {
            cursor = entries.len() - 1;
        }
        // 32③：每帧取详情分节（List 不取——省分配）；Zen 用 zen_sel 节。
        // 165：path+rev+选中身份 命中缓存——Detail/Zen 下 Zen 整节正文原每帧 clone
        let dsecs: std::rc::Rc<Vec<(String, String)>> = match mode {
            Mode::List => std::rc::Rc::new(Vec::new()),
            Mode::Detail | Mode::Zen => {
                let sel_key = entries.get(cursor).map(item_key).unwrap_or_default();
                let hit = dsecs_cache
                    .as_ref()
                    .filter(|(p0, r0, k0, _)| *r0 == rev && p0.as_slice() == path && *k0 == sel_key)
                    .map(|(_, _, _, d)| d.clone());
                if let Some(d) = hit {
                    d
                } else {
                    let v = src
                        .detail_sections(&path, entries.get(cursor))
                        .unwrap_or_default();
                    let rc = std::rc::Rc::new(v);
                    dsecs_cache = Some((path.clone(), rev, sel_key, rc.clone()));
                    rc
                }
            }
        };
        if matches!(mode, Mode::Detail) && dsel >= dsecs.len() {
            dsel = dsecs.len().saturating_sub(1);
        }
        let nv = match mode {
            Mode::List => NavView::List,
            Mode::Detail => NavView::Detail { secs: &dsecs, dsel },
            Mode::Zen => {
                let (t, b) = dsecs
                    .get(zen_sel)
                    .map(|(a, c)| (a.as_str(), c.as_str()))
                    .unwrap_or(("", ""));
                NavView::Zen {
                    title: t,
                    body: b,
                    off: zen_off,
                }
            }
        };
        // 132m④：帧包同步输出（util::sync_begin → Drop 发 End，防裂行）
        let _sg = crate::util::sync_begin();
        if term
            .draw(|f| draw(f, &entries, cursor, offset, &path, src, th, show_help, &nv))
            .is_err()
        {
            return None;
        }
        drop(_sg);
        // 光标进窗后回写 offset（下次 draw 保持可见）
        // 132j：无顶行，可视列表高 = H - 帮助行(0/1) - 上下边框 2
        let view = term
            .size()
            .map(|s| s.height.saturating_sub(2 + u16::from(show_help)) as usize)
            .unwrap_or(20);
        // 134k：视窗滚动过渡——offset 变化走 lerp 帧（大跳>2 屏单帧；连按 input 让位）
        let off0 = offset; // 上面 draw 用的 offset（动画从可见态平移过去）
        if cursor < offset {
            offset = cursor;
        } else if view > 0 && cursor >= offset + view {
            offset = cursor + 1 - view;
        }
        if offset != off0
            && anim_frames > 1
            && crate::util::scroll_animateable(off0 as u64, offset as u64, view)
        {
            for k in 1..anim_frames {
                let frame_start = std::time::Instant::now();
                let o = crate::util::scroll_lerp_ease(off0 as u64, offset as u64, k, anim_frames)
                    as usize;
                let _sg = crate::util::sync_begin();
                if term
                    .draw(|f| draw(f, &entries, cursor, o, &path, src, th, show_help, &nv))
                    .is_err()
                {
                    return None;
                }
                drop(_sg);
                crate::util::frame_sleep(frame_start);
                if crate::util::input_pending() {
                    break; // 连按让位——末帧落 offset（外层 draw）
                }
            }
        }
        // 132c：联网 overview 预取完成后自动重绘（不按键也刷新 preview）
        let rev0 = src.revision();
        let ev = loop {
            if let Some(e) = crate::util::take_pending_event() {
                break Some(e); // m1405：动画期间暂存事件优先
            }
            match event::poll(std::time::Duration::from_millis(150)) {
                Ok(true) => break event::read().ok(),
                Ok(false) => {
                    // 133b：缓存代变化或预览加载中 → 外层重画（加载态 150ms/帧 spinner 动画）
                    if src.revision() != rev0 || src.loading(&path, entries.get(cursor)) {
                        break None;
                    }
                }
                Err(_) => return None,
            }
        };
        let Some(ev) = ev else { continue };
        // 134i：鼠标/触摸——滚动=光标移、左栏点击=定位、双击=进入
        if let Event::Mouse(m) = ev {
            let view = term
                .size()
                .map(|s| s.height.saturating_sub(2 + u16::from(show_help)) as usize)
                .unwrap_or(20);
            let nav_w = crate::util::nav_width(
                term.size().map(|s| s.width).unwrap_or(80),
                term.size().map(|s| s.height).unwrap_or(24),
                crate::workflow::panel::nav_override(),
            );
            // 134l：拖动手势——竖滑=内容平移、横滑=navui 无页忽略；Up 复位
            if let crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left) =
                m.kind
            {
                if let Some((crate::util::GestureAxisKind::V, d)) = gesture.feed(m.column, m.row) {
                    apply_scroll(&mut offset, &mut cursor, -(d as i64), view, entries.len());
                }
                continue;
            }
            if matches!(m.kind, crossterm::event::MouseEventKind::Down(_)) {
                gesture.begin(m.column, m.row);
            }
            if matches!(m.kind, crossterm::event::MouseEventKind::Up(_)) {
                gesture.reset();
            }
            // 32③：详情/Zen 下滚轮=分节移动/正文行滚，其余鼠标动作忽略
            if mode != Mode::List {
                let (act, _lc) = mouse_action(&m, nav_w, offset, view, entries.len(), last_click);
                if let Some(Action::ScrollView(d)) = act {
                    match mode {
                        Mode::Detail => {
                            if !dsecs.is_empty() {
                                dsel = (dsel as i64 + d).clamp(0, dsecs.len() as i64 - 1) as usize;
                            }
                        }
                        Mode::Zen => zen_off = (zen_off as i64 + d).max(0) as u16,
                        _ => {}
                    }
                }
                continue;
            }
            let (act, lc) = mouse_action(&m, nav_w, offset, view, entries.len(), last_click);
            last_click = lc;
            match act {
                // 134l：滚轮直接平移内容+光标钉屏行（rel 恒定）
                Some(Action::ScrollView(d)) => {
                    apply_scroll(&mut offset, &mut cursor, d, view, entries.len());
                }
                Some(Action::GotoRow(r)) => cursor = r,
                Some(Action::Enter) => match entries.get(cursor) {
                    Some(Item::Dir(g)) => {
                        path.push(g.clone());
                        cursor = 0;
                        offset = 0;
                    }
                    Some(Item::Leaf { name, value }) => {
                        return Some(Item::Leaf {
                            name: name.clone(),
                            value: value.clone(),
                        });
                    }
                    None => {}
                },
                _ => {}
            }
            continue;
        }
        let Event::Key(k) = ev else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        let act = key_action(k.code);
        match mode {
            // 32③：详情态——分节选择（jk 移动、Enter 打开、h/q/Esc 回列表）
            Mode::Detail => match act {
                Action::Up => dsel = dsel.saturating_sub(1),
                Action::Down => {
                    if !dsecs.is_empty() {
                        dsel = (dsel + 1).min(dsecs.len() - 1);
                    }
                }
                Action::Home => dsel = 0,
                Action::End => dsel = dsecs.len().saturating_sub(1),
                Action::ScrollView(d) => {
                    if !dsecs.is_empty() {
                        dsel = (dsel as i64 + d).clamp(0, dsecs.len() as i64 - 1) as usize;
                    }
                }
                Action::Enter | Action::Open => {
                    if dsel == 0 {
                        // 「开始阅读」= 收编原进书行为（27③ 反转的出口）
                        if let Some(Item::Leaf { name, value }) = entries.get(cursor) {
                            return Some(Item::Leaf {
                                name: name.clone(),
                                value: value.clone(),
                            });
                        }
                        mode = Mode::List;
                    } else {
                        mode = Mode::Zen;
                        zen_sel = dsel;
                        zen_off = 0;
                    }
                }
                Action::Back | Action::Cancel | Action::Close => mode = Mode::List,
                Action::Help => show_help = !show_help,
                _ => {}
            },
            // 32③：zen 节阅读——jk/滚轮行滚、h/q/Esc 回详情
            Mode::Zen => match act {
                Action::Up => zen_off = zen_off.saturating_sub(1),
                Action::Down => zen_off = zen_off.saturating_add(1),
                Action::ScrollView(d) => {
                    zen_off = (zen_off as i64 + d).max(0) as u16;
                }
                Action::Home => zen_off = 0,
                Action::End => zen_off = u16::MAX,
                Action::Back | Action::Cancel | Action::Close => mode = Mode::Detail,
                Action::Help => show_help = !show_help,
                _ => {}
            },
            Mode::List => match act {
                Action::None => {}
                Action::GotoRow(r) => cursor = r, // 134i：仅鼠标路径产生（键路径防御）
                Action::ScrollView(d) => {
                    apply_scroll(&mut offset, &mut cursor, d, view, entries.len())
                }
                Action::Up => cursor = cursor.saturating_sub(1),
                Action::Down => {
                    if !entries.is_empty() {
                        cursor = (cursor + 1).min(entries.len() - 1);
                    }
                }
                Action::Home => cursor = 0,
                Action::End => cursor = entries.len().saturating_sub(1),
                // m1413：Enter 直接打开——Leaf=进书（用户拍板）、Dir=进组
                Action::Open => match entries.get(cursor) {
                    Some(Item::Dir(g)) => {
                        path.push(g.clone());
                        cursor = 0;
                        offset = 0;
                    }
                    Some(Item::Leaf { name, value }) => {
                        return Some(Item::Leaf {
                            name: name.clone(),
                            value: value.clone(),
                        });
                    }
                    None => {}
                },
                // `l`/`→` 深入：Dir=进组、可详情的书=进详情态（板块展开入口）
                Action::Enter => match entries.get(cursor) {
                    Some(Item::Dir(g)) => {
                        path.push(g.clone());
                        cursor = 0;
                        offset = 0;
                    }
                    Some(leaf @ Item::Leaf { .. }) => {
                        if src.detail_sections(&path, Some(leaf)).is_some() {
                            mode = Mode::Detail;
                            dsel = 0;
                            zen_sel = 0;
                            zen_off = 0;
                        } else {
                            let (name, value) = match leaf {
                                Item::Leaf { name, value } => (name, value),
                                _ => unreachable!(),
                            };
                            return Some(Item::Leaf {
                                name: name.clone(),
                                value: value.clone(),
                            });
                        }
                    }
                    None => {}
                },
                Action::Back => {
                    if !path.is_empty() {
                        path.pop();
                        cursor = 0;
                        offset = 0;
                    }
                }
                Action::Help => show_help = !show_help,
                Action::Close => {
                    if show_help {
                        show_help = false;
                    } else {
                        return None;
                    }
                }
                Action::Cancel => return None,
            },
        }
        // 162④：帧末（输入处理完）记选中身份；continue 分支均未改 cursor，旧值仍有效
        last_key = entries.get(cursor).map(item_key);
    }
}

/// 32③：navui 三态栈——List 书列表 → Detail 分节选择 → Zen 节正文全屏。
#[derive(PartialEq, Clone, Copy)]
enum Mode {
    List,
    Detail,
    Zen,
}

/// 32③：draw 渲染视图（List=现状两栏；Detail=左分节右正文；Zen=整屏节正文）。
enum NavView<'a> {
    List,
    Detail {
        secs: &'a [(String, String)],
        dsel: usize,
    },
    Zen {
        title: &'a str,
        body: &'a str,
        off: u16,
    },
}

#[allow(clippy::too_many_arguments)] // 132f 加 show_help 后 8 参（先例 api/download/main）
fn draw<S: NavSource>(
    f: &mut Frame,
    entries: &[Item],
    cursor: usize,
    offset: usize,
    path: &[String],
    src: &S,
    th: &crate::theme::ThemeColors,
    show_help: bool,
    nv: &NavView<'_>,
) {
    let area = f.area();
    // TODO91 拍板（m0130）+165 回滚纠正（m1514）：? = **全屏 zen 风格 help site**
    // （大框整屏、分部分叙述），非底部一行小字。
    if show_help {
        let help: Vec<Line> = match nv {
            NavView::List => vec![
                Line::from("导航"),
                Line::from("  jk / ↑ ↓        移动光标"),
                Line::from("  g G              首行 / 末行"),
                Line::from("  滚轮 / 滑动      滚动列表"),
                Line::from(""),
                Line::from("打开"),
                Line::from("  Enter / l / →    打开选中（书→阅读，组→进入）"),
                Line::from("  双击             同 Enter"),
                Line::from(""),
                Line::from("返回"),
                Line::from("  h / ←            上级目录"),
                Line::from("  q / Esc          退出"),
                Line::from(""),
                Line::from("帮助"),
                Line::from("  ?                开关本页"),
            ],
            NavView::Detail { .. } => vec![
                Line::from("分节详情"),
                Line::from("  jk / ↑ ↓        移动分节光标"),
                Line::from("  Enter            展开板块 / 开始阅读"),
                Line::from("  g G              首节 / 末节"),
                Line::from(""),
                Line::from("返回"),
                Line::from("  h / q / Esc      返回列表"),
                Line::from("  ?                开关本页"),
            ],
            NavView::Zen { .. } => vec![
                Line::from("节阅读"),
                Line::from("  jk / ↑ ↓ · 滚轮  行滚动"),
                Line::from("  g G              节首 / 节尾"),
                Line::from(""),
                Line::from("返回"),
                Line::from("  h / q / Esc      返回详情"),
                Line::from("  ?                开关本页"),
            ],
        };
        f.render_widget(
            Paragraph::new(help).block(crate::workflow::panel::panel_block("--Help--", true, th)),
            area,
        );
        return;
    }
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(0)])
        .split(area);
    let mid = rows[0];
    // 32③：Zen——整屏节正文（wrap 美化排版，m0958②）
    if let NavView::Zen { title, body, off } = nv {
        f.render_widget(
            Paragraph::new(*body)
                .wrap(ratatui::widgets::Wrap { trim: false })
                .block(crate::workflow::panel::panel_block(title, true, th))
                .scroll((*off, 0)),
            mid,
        );
        return;
    }
    let (left, right) = if mid.width >= 50 {
        let (l, r) = crate::workflow::panel::split_h(mid);
        (l, Some(r))
    } else {
        (mid, None)
    };
    let crumb = src.crumb(path);
    let crumb = crumb.trim_end_matches('/');
    let inner_h = left.height.saturating_sub(2) as usize;
    match nv {
        NavView::Detail { secs, dsel } => {
            // 32③/④：详情态=「进入预览对不同条目选择」（m0958③）——
            // 左栏书列表保持上下文但**变暗**（m0969：右栏可操作才需要层次=焦点右亮左暗）、
            // 右栏=分节选择（焦点亮框+选中反选行），Enter 分节 → zen 全屏读
            let lines: Vec<Line> = entries
                .iter()
                .enumerate()
                .skip(offset)
                .take(inner_h.max(1))
                .map(|(i, e)| {
                    let mark = if i == cursor { "▸ " } else { "  " };
                    let title = format!("{}{}", mark, src.label(e));
                    let base = match e {
                        Item::Dir(_) => Style::default().fg(th.toc),
                        Item::Leaf { .. } => Style::default().fg(th.content),
                    };
                    let spans = crate::workflow::panel::spans_with_sgr(&title, base);
                    Line::from(spans)
                })
                .collect();
            f.render_widget(
                Paragraph::new(lines).block(crate::workflow::panel::panel_block(crumb, false, th)),
                left,
            );
            if let Some(rp) = right {
                let sel_title = src.right_title(path, entries.get(cursor));
                let dlines: Vec<Line> = secs
                    .iter()
                    .enumerate()
                    .take(inner_h.max(1))
                    .map(|(i, (t, _))| {
                        let mark = if i == *dsel { "▸ " } else { "  " };
                        let title = format!("{mark}{t}");
                        let base = Style::default().fg(th.content);
                        let spans = crate::workflow::panel::spans_with_sgr(&title, base);
                        if i == *dsel {
                            Line::from(
                                spans
                                    .into_iter()
                                    .map(|sp| {
                                        Span::styled(
                                            sp.content.to_string(),
                                            crate::util::rev(th.selected),
                                        )
                                    })
                                    .collect::<Vec<_>>(),
                            )
                        } else {
                            Line::from(spans)
                        }
                    })
                    .collect();
                f.render_widget(
                    Paragraph::new(dlines)
                        .block(crate::workflow::panel::panel_block(&sel_title, true, th)),
                    rp,
                );
            }
        }
        NavView::List => {
            let sel_title = src.right_title(path, entries.get(cursor));
            let mut lines: Vec<Line> = entries
                .iter()
                .enumerate()
                .skip(offset)
                .take(inner_h.max(1))
                .map(|(i, e)| {
                    let mark = if i == cursor { "▸ " } else { "  " };
                    let title = format!("{}{}", mark, src.label(e));
                    let state = if i == cursor {
                        crate::workflow::panel::RowState::Selected
                    } else {
                        crate::workflow::panel::RowState::Normal
                    };
                    let base = match e {
                        Item::Dir(_) => Style::default().fg(th.toc),
                        Item::Leaf { .. } => Style::default().fg(th.content),
                    };
                    let spans = crate::workflow::panel::spans_with_sgr(&title, base);
                    match state {
                        crate::workflow::panel::RowState::Selected => Line::from(
                            spans
                                .into_iter()
                                .map(|sp| {
                                    Span::styled(
                                        sp.content.to_string(),
                                        crate::util::rev(th.selected),
                                    )
                                })
                                .collect::<Vec<_>>(),
                        ),
                        _ => Line::from(spans),
                    }
                })
                .collect();
            if entries.is_empty() {
                // 163⑰：空态一行占位——原空列表只有框无任何反馈
                lines.push(Line::from(Span::styled(
                    " （空）· h/q 返回上级",
                    Style::default().fg(th.border),
                )));
            }
            f.render_widget(
                Paragraph::new(lines).block(crate::workflow::panel::panel_block(crumb, true, th)),
                left,
            );
            // 右栏预览（m0969：只读态两栏都亮、右框不暗——内容跟暗漏洞随不暗消失）
            if let Some(rp) = right {
                let pv = Paragraph::new(preview_lines(&src.preview(path, entries.get(cursor)), th))
                    .block(crate::workflow::panel::panel_block(&sel_title, true, th));
                f.render_widget(pv, rp);
            }
        }
        NavView::Zen { .. } => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_sections_splits_overview_segments() {
        // 32③：段式 overview → 分节（段头+两空格值行、多值行合并、空行忽略）
        let text = "作者\n  爱潜水的乌贼\n热度\n  9.1分\n  1万热度\n\n简介\n  一段简介\n  第二行\n进度\n  第 10 章（本地）\n";
        let secs = super::parse_sections(text);
        assert_eq!(secs.len(), 4);
        assert_eq!(secs[0], ("作者".to_string(), "爱潜水的乌贼".to_string()));
        assert_eq!(secs[1], ("热度".to_string(), "9.1分\n1万热度".to_string()));
        assert_eq!(
            secs[2],
            ("简介".to_string(), "一段简介\n第二行".to_string())
        );
        assert_eq!(secs[3].0, "进度");
    }

    #[test]
    fn preview_lines_plain_list_is_unstyled() {
        // 32①：纯列表（全部无缩进、无空行）朴素色——无首行 CYAN、无 th.content 绿、无前导空格
        let th = crate::theme::preset_colors("default");
        let lines = super::preview_lines("甲书\n乙书\n丙书\n", &th);
        assert_eq!(lines.len(), 3);
        for l in &lines {
            let sp = l.spans.first().unwrap();
            assert!(sp.style.fg.is_none(), "纯列表行不应着色：{:?}", sp.style.fg);
            assert!(!sp.content.starts_with(' '), "行首无空格：{:?}", sp.content);
        }
    }

    #[test]
    fn preview_lines_segment_colors() {
        // 134c：段式分色——段头 CYAN+BOLD、作者 MAGENTA、热度 YELLOW、简介 DIM、Enter DIM
        let th = crate::theme::preset_colors("default");
        let text = "诡秘之主\n\n作者\n  爱潜水的乌贼\n热度\n  9.1分\n简介\n  一段简介\nEnter 选择";
        let lines = super::preview_lines(text, &th);
        use ratatui::style::{Color, Modifier};
        // 首行标题 CYAN+BOLD
        let sp = lines[0].spans.first().unwrap();
        assert_eq!(sp.style.fg, Some(Color::Cyan));
        assert!(sp.style.add_modifier.contains(Modifier::BOLD));
        // 作者值 MAGENTA（找到「作者」段头后的值行）
        let idx_author = lines
            .iter()
            .position(|l| l.spans.first().map(|s| s.content.as_ref()) == Some("作者"))
            .unwrap();
        let v = lines[idx_author + 1].spans.first().unwrap();
        assert_eq!(v.style.fg, Some(Color::Magenta), "作者值 MAGENTA");
        let idx_hot = lines
            .iter()
            .position(|l| l.spans.first().map(|s| s.content.as_ref()) == Some("热度"))
            .unwrap();
        assert_eq!(
            lines[idx_hot + 1].spans.first().unwrap().style.fg,
            Some(Color::Yellow),
            "热度值 YELLOW"
        );
        let idx_intro = lines
            .iter()
            .position(|l| l.spans.first().map(|s| s.content.as_ref()) == Some("简介"))
            .unwrap();
        assert_eq!(
            lines[idx_intro + 1].spans.first().unwrap().style.fg,
            None,
            "简介默认色（m1508 反馈：DarkGray 看不清）"
        );
        // Enter 提示 DIM
        let idx_enter = lines
            .iter()
            .position(|l| {
                l.spans
                    .first()
                    .map(|s| s.content.as_ref().starts_with("Enter "))
                    .unwrap_or(false)
            })
            .unwrap();
        assert_eq!(
            lines[idx_enter].spans.first().unwrap().style.fg,
            Some(Color::Indexed(244)),
            "Enter 244 中灰"
        );
    }

    #[test]
    fn preview_renders_semantic_colors_on_buffer() {
        // 134c：TestBackend 渲染后 cell 级断言（pty 竞态的确定性替代）
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let backend = TestBackend::new(30, 8);
        let mut term = Terminal::new(backend).unwrap();
        let th = crate::theme::preset_colors("default");
        let text = "书名行\n\n作者\n  乌贼\n热度\n  9.1分";
        term.draw(|f| {
            let pv = Paragraph::new(preview_lines(text, &th));
            f.render_widget(pv, f.area());
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut hit = (false, false, false);
        for y in 0..8u16 {
            for x in 0..30u16 {
                let cell = &buf[(x, y)];
                let ch = cell.symbol().chars().next().unwrap_or(' ');
                match ch {
                    '书' => {
                        assert_eq!(cell.fg, Color::Cyan, "首行标题 CYAN");
                        hit.0 = true;
                    }
                    '乌' => {
                        assert_eq!(cell.fg, Color::Magenta, "作者值 MAGENTA");
                        hit.1 = true;
                    }
                    '9' => {
                        assert_eq!(cell.fg, Color::Yellow, "热度值 YELLOW");
                        hit.2 = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(hit.0 && hit.1 && hit.2, "目标 cell 均命中 {hit:?}");
    }

    #[test]
    fn apply_scroll_pins_cursor_row() {
        // 134l：光标钉屏行——平移后 rel（光标屏幕行）不变
        let (mut off, mut cur) = (0usize, 0usize);
        apply_scroll(&mut off, &mut cur, 3, 10, 50);
        assert_eq!((off, cur), (3, 3), "钉屏幕行0：rel=0");
        let (mut off, mut cur) = (0usize, 4usize);
        apply_scroll(&mut off, &mut cur, 5, 10, 50);
        assert_eq!((off, cur), (5, 9), "钉屏幕行4：rel=4");
        // clamp：max = len - view = 40
        let (mut off, mut cur) = (38usize, 40usize);
        apply_scroll(&mut off, &mut cur, 10, 10, 50);
        assert_eq!(off, 40, "内容底 clamp");
        // 顶部反向 clamp
        let (mut off, mut cur) = (2usize, 5usize);
        apply_scroll(&mut off, &mut cur, -99, 10, 50);
        assert_eq!((off, cur), (0, 3), "顶部 clamp，rel=3 保持");
        // 空表
        let (mut off, mut cur) = (0usize, 0usize);
        apply_scroll(&mut off, &mut cur, 5, 10, 0);
        assert_eq!((off, cur), (0, 0));
    }

    #[test]
    fn mouse_action_scroll_and_click() {
        // 134i：滚动=光标移、左栏点击=定位、双击=Enter、右栏点击=忽略
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use std::time::Instant;
        let mk = |kind, x, y| MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        // 134l：滚轮=内容平移（非光标移动）
        let (a, _) = mouse_action(&mk(MouseEventKind::ScrollUp, 5, 5), 28, 0, 20, 30, None);
        assert!(matches!(a, Some(Action::ScrollView(-1))));
        let (a, _) = mouse_action(&mk(MouseEventKind::ScrollDown, 5, 5), 28, 0, 20, 30, None);
        assert!(matches!(a, Some(Action::ScrollView(1))));
        // 点击左栏第 3 行（y=3 → row=offset+2）
        let (a, lc) = mouse_action(
            &mk(MouseEventKind::Down(MouseButton::Left), 5, 3),
            28,
            4,
            20,
            30,
            None,
        );
        assert!(matches!(a, Some(Action::GotoRow(6))));
        assert!(lc.is_some());
        // 500ms 内同格二次 → Enter
        let (a, _) = mouse_action(
            &mk(MouseEventKind::Down(MouseButton::Left), 5, 3),
            28,
            4,
            20,
            30,
            Some((6, Instant::now())),
        );
        assert!(matches!(a, Some(Action::Enter)));
        // 右栏点击（x >= nav_w）忽略
        let (a, _) = mouse_action(
            &mk(MouseEventKind::Down(MouseButton::Left), 40, 3),
            28,
            0,
            20,
            30,
            None,
        );
        assert!(a.is_none());
        // 行越界忽略
        let (a, _) = mouse_action(
            &mk(MouseEventKind::Down(MouseButton::Left), 5, 99),
            28,
            0,
            5,
            30,
            None,
        );
        assert!(a.is_none());
    }

    #[test]
    fn draw_focus_duality_matches_reader() {
        // 134e：TestBackend 断言焦点二态——左框 BOLD+rev 标题、右框 DarkGray 非焦点（reader 同款）
        use ratatui::backend::TestBackend;
        use ratatui::style::{Color, Modifier};
        use ratatui::Terminal;
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        let th = crate::theme::preset_colors("default");
        let src = Fake;
        let entries = src.entries(&[]).unwrap();
        term.draw(|f| draw(f, &entries, 0, 0, &[], &src, &th, false, &NavView::List))
            .unwrap();
        let buf = term.backend().buffer();
        // 左框角 (0,0)=┌ 焦点：BOLD
        let lc = &buf[(0u16, 0u16)];
        assert_eq!(lc.symbol(), "┌");
        assert!(
            lc.style().add_modifier.contains(Modifier::BOLD),
            "左框焦点 BOLD"
        );
        // 左标题 crumb（x=2）应有 rev bg
        let title = &buf[(2u16, 0u16)];
        assert!(title.style().bg.is_some(), "左标题 rev bg");
        // 32④（m0969）：只读预览态两框都亮——右框不再整体变暗（层次只在详情态出现）
        let rx = crate::util::nav_width(80, 24, 0);
        let rc = &buf[(rx, 0u16)];
        assert_eq!(rc.symbol(), "┌", "右框角");
        assert!(
            rc.style().add_modifier.contains(Modifier::BOLD),
            "右框也亮（不暗）"
        );
        assert_ne!(rc.style().fg, Some(Color::DarkGray), "右框非灰边");
        // 选中行 y=1：「▸ 组A」bg=selected（反选）
        let row = &buf[(2u16, 1u16)];
        assert!(row.style().bg.is_some(), "选中行反选 bg");
    }

    use super::*;
    use crossterm::event::KeyCode;

    /// 假数据源：根 = 2 目录 + 1 书；组 = 2 书。
    struct Fake;
    impl NavSource for Fake {
        fn entries(&self, path: &[String]) -> Result<Vec<Item>, String> {
            if path.is_empty() {
                return Ok(vec![
                    Item::Dir("组A".into()),
                    Item::Dir("组B".into()),
                    Item::Leaf {
                        name: "散书".into(),
                        value: "1".into(),
                    },
                ]);
            }
            if path[0] == "组A" {
                Ok(vec![Item::Leaf {
                    name: "甲".into(),
                    value: "10".into(),
                }])
            } else {
                Err(format!("分组 {} 不存在", path[0]))
            }
        }
        // 133b：默认 loading=false（trait 默认实现回归）
        fn crumb(&self, path: &[String]) -> String {
            format!("@fake/{}/", path.join("/"))
        }
        fn preview(&self, _path: &[String], sel: Option<&Item>) -> String {
            match sel {
                Some(Item::Leaf { name, value }) => format!("{name} ({value})"),
                Some(Item::Dir(g)) => format!("{g}/ 目录"),
                None => "空".into(),
            }
        }
    }

    #[test]
    fn key_action_forms() {
        assert_eq!(key_action(KeyCode::Char('j')), Action::Down);
        assert_eq!(key_action(KeyCode::Down), Action::Down);
        assert_eq!(key_action(KeyCode::Char('k')), Action::Up);
        assert_eq!(key_action(KeyCode::Char('g')), Action::Home);
        assert_eq!(key_action(KeyCode::Char('G')), Action::End);
        assert_eq!(key_action(KeyCode::Char('l')), Action::Enter);
        assert_eq!(key_action(KeyCode::Right), Action::Enter);
        // m1413：Enter=直接打开（List 进书）、l/Right=深入（进详情）
        assert_eq!(key_action(KeyCode::Enter), Action::Open);
        assert_eq!(key_action(KeyCode::Char('l')), Action::Enter);
        assert_eq!(key_action(KeyCode::Char('h')), Action::Back);
        assert_eq!(key_action(KeyCode::Backspace), Action::Back);
        assert_eq!(key_action(KeyCode::Char('q')), Action::Cancel);
        assert_eq!(key_action(KeyCode::Char('?')), Action::Help);
        assert_eq!(key_action(KeyCode::Esc), Action::Close);
        assert_eq!(key_action(KeyCode::Char('x')), Action::None);
    }

    #[test]
    fn fake_source_forms() {
        let f = Fake;
        assert_eq!(f.entries(&[]).map(|e| e.len()), Ok(3));
        assert_eq!(
            f.entries(&["组A".into()]),
            Ok(vec![Item::Leaf {
                name: "甲".into(),
                value: "10".into()
            }])
        );
        assert!(f.entries(&["无".into()]).is_err());
        assert_eq!(f.crumb(&["组A".into()]), "@fake/组A/");
    }
}
