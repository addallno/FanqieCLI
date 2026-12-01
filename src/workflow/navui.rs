//! 通用两栏导航选择 UI（yazi 式：两栏 Block 标题=路径/选中项，列表 + 预览，? 帮助）。
//! 126③ 泛化拍板（m0362）：不绑定 shelf，数据源由 NavSource trait 注入，后续功能复用。
//! 键位 jk/↑↓ 移动、h/←/Backspace 上级、l/→/Enter 进入或选择、g/G 首尾、? 帮助、q/Esc 取消（帮助开时 ?/Esc 关帮助）。
//! 非终端环境 available()=false，调用方回退非交互路径。

use crate::util::{RED, RST};
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::Style;
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use ratatui::Frame;
use std::io::IsTerminal;

/// 导航条目：Dir=可进入的目录；Leaf=叶子（选中返回）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Dir(String),
    Leaf { name: String, value: String },
}

/// 可导航数据源：树 + 面包屑 + 预览（调用方实现，UI 不关心数据域）。
pub trait NavSource {
    /// path 层条目；path 不合法 → Err（由 UI 打印并退出）。
    fn entries(&self, path: &[String]) -> Result<Vec<Item>, String>;
    /// 头部面包屑（如 `@shelf/Reading/` 或文件路径）。
    fn crumb(&self, path: &[String]) -> String;
    /// 右栏预览（sel=None 时为整目录概览）。
    fn preview(&self, path: &[String], sel: Option<&Item>) -> String;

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
    None,
    Up,
    Down,
    Home,
    End,
    Enter,
    Back,
    Cancel,
    Help,
    Close,
}

/// 键 → 动作（hjkl/方向键/Enter/q 均支持）。
pub fn key_action(key: crossterm::event::KeyCode) -> Action {
    use crossterm::event::KeyCode as K;
    match key {
        K::Char('j') | K::Down => Action::Down,
        K::Char('k') | K::Up => Action::Up,
        K::Char('g') | K::Home => Action::Home,
        K::Char('G') | K::End => Action::End,
        K::Char('l') | K::Right | K::Enter => Action::Enter,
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
    loop {
        let entries = match src.entries(&path) {
            Ok(e) => e,
            Err(e) => {
                crate::util::tui_session_release(); // 132l：还终端再打错误（防丢进 alt 屏）
                eprintln!("  {RED}err{RST} {e}");
                return None;
            }
        };
        if entries.is_empty() {
            cursor = 0;
        } else if cursor >= entries.len() {
            cursor = entries.len() - 1;
        }
        // 132m④：帧包同步输出（util::sync_begin → Drop 发 End，防裂行）
        let _sg = crate::util::sync_begin();
        if term
            .draw(|f| draw(f, &entries, cursor, offset, &path, src, th, show_help))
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
        if cursor < offset {
            offset = cursor;
        } else if view > 0 && cursor >= offset + view {
            offset = cursor + 1 - view;
        }
        // 132c：联网 overview 预取完成后自动重绘（不按键也刷新 preview）
        let rev0 = src.revision();
        let ev = loop {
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
        let Event::Key(k) = ev else { continue };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        match key_action(k.code) {
            Action::None => {}
            Action::Up => cursor = cursor.saturating_sub(1),
            Action::Down => {
                if !entries.is_empty() {
                    cursor = (cursor + 1).min(entries.len() - 1);
                }
            }
            Action::Home => cursor = 0,
            Action::End => cursor = entries.len().saturating_sub(1),
            Action::Enter => match entries.get(cursor) {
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
        }
    }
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
) {
    let area = f.area();
    // 132j：顶行面包屑已移入两栏 Block 标题，中部占满（底 0/1 帮助行）
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(if show_help { 1 } else { 0 }),
        ])
        .split(area);
    // 底：? 帮助（132f：常显键位栏已删）
    if show_help {
        f.render_widget(
            Paragraph::new(" jk/↑↓ 移动  l/→/Enter 进入·选择  h/← 上级  g/G 首尾  ? 关闭  q 取消")
                .style(Style::default().fg(th.status)),
            rows[1],
        );
    }
    // 中部左右：宽 ≥50 两栏（左 42%），否则单栏列表
    let mid = rows[0];
    let (left, right) = if mid.width >= 50 {
        let lw = (mid.width * 42 / 100).max(24);
        let halves = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(lw), Constraint::Min(8)])
            .split(mid);
        (halves[0], Some(halves[1]))
    } else {
        (mid, None)
    };
    // 左栏列表
    let items: Vec<ListItem> = entries
        .iter()
        .map(|e| match e {
            Item::Dir(_) => ListItem::new(src.label(e)).style(Style::default().fg(th.toc)),
            Item::Leaf { .. } => ListItem::new(src.label(e)).style(Style::default().fg(th.content)),
        })
        .collect();
    // 132j：左标题=当前路径（crumb 去尾 /）；132h：选中行反选（与 reader 目录同款 rev(selected)）
    let crumb = src.crumb(path);
    let crumb = crumb.trim_end_matches('/');
    let sel_title = match entries.get(cursor) {
        Some(Item::Dir(g)) => format!(" {g} "),
        Some(Item::Leaf { name, .. }) => format!(" {name} "),
        None => " 预览 ".to_string(),
    };
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(
                    Style::default()
                        .fg(th.border)
                        .add_modifier(ratatui::style::Modifier::BOLD),
                )
                .title(format!(" {crumb} "))
                .title_style(crate::util::rev(th.title)), // 133b：与 reader 目录焦点标题同款反选
        )
        .highlight_style(crate::util::rev(th.selected))
        .highlight_symbol("▸ ");
    let mut st = ListState::default().with_offset(offset);
    if !entries.is_empty() {
        st.select(Some(cursor.min(entries.len() - 1)));
    }
    f.render_stateful_widget(list, left, &mut st);
    // 右栏预览
    if let Some(rp) = right {
        let pv = Paragraph::new(src.preview(path, entries.get(cursor)))
            .style(Style::default().fg(th.content))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(
                        Style::default()
                            .fg(th.border)
                            .add_modifier(ratatui::style::Modifier::BOLD),
                    )
                    .title(sel_title)
                    .title_style(crate::util::rev(th.title)),
            );
        f.render_widget(pv, rp);
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!(key_action(KeyCode::Enter), Action::Enter);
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
