use crate::api::Client;
use crate::config;
use crate::types::{Book, Config, DownloadParams};
use crate::util::{self, CYAN, DIM, MAGENTA, RED, RST, YELLOW};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 搜索结果列表：一行一本（序号 书名 作者 · 分类 · 评分 · 状态 #id）。
fn print_list(books: &[Book]) {
    for (i, b) in books.iter().enumerate() {
        // 166③：无评分（空/"-"）不占段——防「· - ·」残留
        let score = b
            .score_display()
            .map(|s| format!(" · {MAGENTA}{s}{RST}"))
            .unwrap_or_default();
        println!(
            "  {CYAN}{:>2}.{RST} 「{}」  {YELLOW}{}{RST} · {}{score} · {} {DIM}#{}{RST}",
            i + 1,
            b.title,
            b.author,
            b.category,
            b.status_text(),
            b.book_id
        );
    }
}

/// 只搜索并组织化展示书籍信息；`-D N` 时改为下载第 N 本。
#[allow(clippy::too_many_arguments)]
pub async fn run(
    keyword: &str,
    page: usize,
    output: Option<&str>,
    concurrent: Option<usize>,
    range: Option<&str>,
    format: Option<&str>,
    verbose: bool,
    auto: Option<usize>,
    _no_download: bool,
    _interval: u64,
    cfg: &Config,
) {
    let start = Instant::now();
    let vb = verbose || cfg.verbose;
    let api = Client::from_config(cfg, vb);

    if keyword.trim().is_empty() {
        // 163⑱：空关键词早退（原空串发请求打回「无结果: 」）
        eprintln!("  {RED}err{RST} 关键词为空 · search <kw> 或 search --hot 热榜");
        return;
    }
    util::progress(&format!("搜索 \"{keyword}\" · 第{page}页"));
    let books = match api.search(keyword, page).await {
        Ok(b) => b,
        Err(e) => {
            util::clear_progress();
            eprintln!("  {RED}err{RST} {}", e);
            return;
        }
    };
    util::clear_progress();
    if books.is_empty() {
        // 163⑱：与 err 无结果格式统一（前缀+对象+下一步）
        println!("  {RED}err{RST} 无结果: {keyword} · 换关键词重试");
        eprintln!("  {DIM}换关键词 · search <kw> -p {} 下一页{RST}", page + 1);
        return;
    }
    // 134b（m265）：search.tui 默认开——多结果且无 -n → TUI（@search:key 目录 +
    // 向下翻增量加载 + 右栏 overview）；关闭/非 TTY/单结果 → 原编号列表
    use std::io::IsTerminal;
    let use_tui = cfg.search_tui
        && auto.is_none()
        && books.len() > 1
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal();
    if use_tui {
        let th = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
        let src = SearchResults::new(keyword, books.clone(), page);
        match crate::workflow::navui::run(&src, &[], &th) {
            Some(crate::workflow::navui::Item::Leaf { value, .. }) => {
                let all = src.all();
                if let Some(b) = all.iter().find(|b| b.book_id == value) {
                    let score = b
                        .score_display()
                        .map(|s| format!(" · {MAGENTA}{s}{RST}"))
                        .unwrap_or_default();
                    println!(
                        "  {CYAN}「{title}」{RST}  {YELLOW}{author}{RST} · {category}{score} · {status}",
                        title = b.title, author = b.author, category = b.category,
                        status = b.status_text(),
                    );
                    eprintln!(
                        "\n  {DIM}download {} 下载 · info {} 看目录 · view {} 阅读{RST}",
                        b.book_id, b.book_id, b.book_id
                    );
                }
            }
            Some(_) => {
                eprintln!("  {DIM}取消{RST}");
            } // 搜索结果无目录，防御
            None => {
                eprintln!("  {DIM}取消{RST}");
            }
        }
        return;
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!("  {CYAN}{} 本{RST} · {:.1}s", books.len(), elapsed);
    println!();
    print_list(&books);

    let Some(n) = auto else {
        eprintln!(
            "\n  {DIM}download <书名|ID> 下载 · info <id> 看目录 · search -p {} 下一页{RST}",
            page + 1
        );
        return;
    };
    if n < 1 || n > books.len() {
        eprintln!("  {RED}err{RST} 无效序号 (1-{})", books.len());
        return;
    }
    let book = &books[n - 1];
    println!(
        "\n  {CYAN}「{title}」{RST}  {YELLOW}{author}{RST} · {category} · {MAGENTA}{score}{RST} · {status}",
        title = book.title, author = book.author, category = book.category,
        score = book.score, status = book.status_text(),
    );
    config::add_bookmark(&book.book_id, &book.title).ok();
    super::download::run(
        &book.book_id,
        &DownloadParams {
            output: output.map(|s| s.to_string()),
            range: range.map(|s| s.to_string()),
            format: format.map(|s| s.to_string()),
            concurrent,
            audio: false,
            tone: 1,
            abr: 0,
            lrc: "external".into(),
            force: false,
            verbose: vb,
            only: None,
            book_title: Some(book.title.clone()),
        },
        cfg,
    )
    .await;
}

/// 选书序号决策（99/104）：`-n` 最高 → 单结果直选 → `search.mode=first`（默认）取第 1 → `pick` 交互。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PickChoice {
    /// 0 基下标
    At(usize),
    /// 需要 TTY 输入序号
    Prompt,
}

/// 决策纯函数（可单测）：`-n` 越界返回 `Err` 文案。
/// 132d：搜索结果 NavSource——navui 呈现选书（预览=联网 overview 后台预取，
/// 与 132c 书目录同机制：独立线程 + block_on，失败存空不重试）。
pub struct SearchResults {
    keyword: String,
    books: Vec<Book>,
    /// 134b：增量页（第 2 页起，load_more 后台追加）
    extra: Arc<Mutex<Vec<Book>>>,
    /// 已加载到的页码（1=首页）
    page: Arc<AtomicUsize>,
    exhausted: Arc<AtomicBool>,
    inflight_more: Arc<AtomicBool>,
    net: Arc<Mutex<HashMap<String, String>>>,
    inflight: Arc<Mutex<HashSet<String>>>,
    /// 12j①：预取失败书（空串不落 net——否则 loading 恒真永久转+挡住重试）
    failed: Arc<Mutex<HashSet<String>>>,
    /// 132：完整书评按需拉取（Detail 展开触发；shelf 同款共享结构）
    cmt: crate::workflow::account::FullCmt,
    /// 165：联网补名——detail_json book_name 回写（@history 上游无书名；
    /// 预取到位 gen++ 左栏渐进点亮）
    titles: Arc<Mutex<HashMap<String, String>>>,
    gen: Arc<AtomicU64>,
}

impl SearchResults {
    /// 165：显示名——上游名优先；空/id 兜底走联网补名（titles）；仍无返回 book_id。
    /// `named` 输出是否有真书名（label 决定是否 DIM 弱化）。
    fn display_title(&self, b: &Book) -> (String, bool) {
        if !b.title.is_empty() && b.title != b.book_id {
            return (b.title.clone(), true);
        }
        if let Some(t) = self.titles.lock().unwrap().get(&b.book_id) {
            if !t.is_empty() {
                return (t.clone(), true);
            }
        }
        (b.book_id.clone(), false)
    }

    /// 165：无名书批量联网补名——touch 拉 detail→回写 titles→gen++ 左栏点亮。
    /// inflight/failed 防重（失败书本轮定格，重进 TUI 新实例自愈）。
    pub fn prefetch_titles(&self) {
        for b in self.all() {
            if b.title.is_empty() || b.title == b.book_id {
                self.touch(&b.book_id);
            }
        }
    }

    /// 165：按 id 单本查找——替代 item_title/preview 每帧 all() 全量 clone。
    fn find_book(&self, id: &str) -> Option<Book> {
        self.books
            .iter()
            .chain(self.extra.lock().unwrap().iter())
            .find(|b| b.book_id == id)
            .cloned()
    }

    pub fn new(keyword: &str, books: Vec<Book>, start_page: usize) -> Self {
        let gen = Arc::new(AtomicU64::new(0));
        Self {
            keyword: keyword.to_string(),
            books,
            extra: Arc::new(Mutex::new(Vec::new())),
            page: Arc::new(AtomicUsize::new(start_page.max(1))),
            exhausted: Arc::new(AtomicBool::new(false)),
            inflight_more: Arc::new(AtomicBool::new(false)),
            net: Arc::new(Mutex::new(HashMap::new())),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            failed: Arc::new(Mutex::new(HashSet::new())),
            cmt: crate::workflow::account::FullCmt::new(gen.clone()),
            titles: Arc::new(Mutex::new(HashMap::new())),
            gen,
        }
    }

    /// 全量已加载书（首页 + 增量页）。
    fn all(&self) -> Vec<Book> {
        let mut v = self.books.clone();
        v.extend(self.extra.lock().unwrap().iter().cloned());
        v
    }

    /// 134b：光标到底触发拉下一页（navui 每帧调用；inflight/exhausted 秒回）。
    /// 空页或失败 → exhausted；成功 → extra 追加 + gen 自增（revision 重绘）。
    fn load_more(&self) {
        if self.exhausted.load(Ordering::SeqCst) || self.inflight_more.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let page = self.page.load(Ordering::SeqCst) + 1;
        let kw = self.keyword.clone();
        let extra = self.extra.clone();
        let gen = self.gen.clone();
        let page_cell = self.page.clone();
        let exhausted = self.exhausted.clone();
        let inflight = self.inflight_more.clone();
        let handle = tokio::runtime::Handle::try_current();
        std::thread::spawn(move || {
            let got = match handle {
                Ok(h) => h
                    .block_on(async {
                        let api = Client::from_config(&crate::Config::load(), false);
                        api.search(&kw, page).await
                    })
                    .ok(),
                Err(_) => None,
            };
            match got {
                Some(b) if b.is_empty() => {
                    exhausted.store(true, Ordering::SeqCst);
                }
                Some(b) => {
                    extra.lock().unwrap().extend(b);
                    page_cell.store(page, Ordering::SeqCst);
                    gen.fetch_add(1, Ordering::SeqCst);
                }
                None => {
                    exhausted.store(true, Ordering::SeqCst); // 失败按到底，不无限重试
                }
            }
            inflight.store(false, Ordering::SeqCst);
        });
    }

    /// 发现书 id：缓存命中跳过，否则后台预取（同 filetree::FileTree::touch）。
    fn touch(&self, id: &str) {
        {
            let net = self.net.lock().unwrap();
            if net.contains_key(id) {
                return;
            }
        }
        // 12j①：失败过的不再自动重试（防 preview 每帧触发请求风暴；重搜自愈）
        if self.failed.lock().unwrap().contains(id) {
            return;
        }
        {
            let mut f = self.inflight.lock().unwrap();
            if !f.insert(id.to_string()) {
                return;
            }
        }
        let net = self.net.clone();
        let inflight = self.inflight.clone();
        let failed = self.failed.clone();
        let gen = self.gen.clone();
        let bid = id.to_string();
        // 12j②：Handle 必须在本线程（事件循环）取——新 spawn 线程 try_current=false
        //（实证），闭包内取会致 text 恒空→永久 failed→预览不加载（与 ShelfTree 同款）
        let Ok(h) = tokio::runtime::Handle::try_current() else {
            inflight.lock().unwrap().remove(&bid);
            return;
        };
        let titles = self.titles.clone();
        std::thread::spawn(move || {
            let detail = h.block_on(crate::workflow::info::detail_json(&bid));
            // 165：detail 到位即回写书名（左栏补名数据源）
            if let Some(d) = &detail {
                if let Some(n) = d.pointer("/data/book_name").and_then(|x| x.as_str()) {
                    if !n.is_empty() {
                        titles.lock().unwrap().insert(bid.clone(), n.to_string());
                    }
                }
            }
            let text = detail
                .map(|d| crate::workflow::filetree::net_overview(&d))
                .unwrap_or_default();
            // 12j①：失败（空）不落 net——空串会被 loading(is_empty) 当已就绪
            // 永久转 spinner 且 contains_key 挡死重试（用户：「始终显示正在被预览」）
            if text.is_empty() {
                failed.lock().unwrap().insert(bid.clone());
            } else {
                net.lock().unwrap().insert(bid.clone(), text);
            }
            inflight.lock().unwrap().remove(&bid);
            gen.fetch_add(1, Ordering::SeqCst);
        });
    }

    fn net_text(&self, id: &str) -> String {
        self.net
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_default()
    }
}

impl crate::workflow::navui::NavSource for SearchResults {
    fn entries(&self, _path: &[String]) -> Result<Vec<crate::workflow::navui::Item>, String> {
        Ok(self
            .all()
            .iter()
            .map(|b| crate::workflow::navui::Item::Leaf {
                // 165：统一书名（display_title=上游名/联网补名）；仍无名 DIM 弱化；
                // author 空不打尾缀（原产生尾随空格）
                name: {
                    let (t, named) = self.display_title(b);
                    let t = if named { t } else { format!("{DIM}{}{RST}", t) };
                    if b.author.is_empty() {
                        t
                    } else {
                        format!("{t}  {DIM}{}{RST}", b.author)
                    }
                },
                value: b.book_id.clone(),
            })
            .collect())
    }

    fn crumb(&self, _path: &[String]) -> String {
        // 134b（m265）：目录显示为 @search:key；165：@ 引用（@history 等）原样显示
        if self.keyword.starts_with('@') {
            self.keyword.clone()
        } else {
            format!("@search:{}", self.keyword)
        }
    }

    /// 134f：右框标题=纯书名（entries label 带 `  DIM作者`，不能直接做标题）。
    fn item_title(&self, sel: Option<&crate::workflow::navui::Item>) -> String {
        match sel {
            Some(crate::workflow::navui::Item::Leaf { value, .. }) => self
                .find_book(value)
                .map(|b| self.display_title(&b).0)
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn preview(&self, _path: &[String], sel: Option<&crate::workflow::navui::Item>) -> String {
        let Some(crate::workflow::navui::Item::Leaf { value, .. }) = sel else {
            return String::new();
        };
        let Some(b) = self.find_book(value) else {
            return String::new();
        };
        self.touch(&b.book_id);
        let net = self.net_text(&b.book_id);
        let net = if net.is_empty() {
            if self.failed.lock().unwrap().contains(&b.book_id) {
                // 12j①：失败定格（不再无限 spinner）——重搜可重试
                format!("{RED}详情获取失败{RST}（网络/接口，重新搜索可重试）")
            } else {
                format!("{} 联网预览加载中…", crate::util::spinner_tick()) // 133b：spinner 动画帧
            }
        } else {
            net
        };
        // 165：meta 行只收非空段——原空字段打成「·  · 分」残留；
        // 字段全空（@history 只给 id/title）整行省略，详情由 net overview 提供
        //（history 的 status=0→「连载」是假状态，不可信不显示）
        let (show_title, _) = self.display_title(&b);
        let mut meta: Vec<String> = Vec::new();
        if !b.author.is_empty() {
            meta.push(b.author.clone());
        }
        if !b.category.is_empty() {
            meta.push(b.category.clone());
        }
        if let Some(sc) = b.score_display() {
            // 163⑩：状态/评分独立红——原绿字长 meta 无层级
            meta.push(format!("{RED}{sc}分{RST}"));
        }
        if !meta.is_empty() {
            let st = b.status_text();
            if !st.is_empty() {
                meta.push(st.to_string());
            }
        }
        let meta = if meta.is_empty() {
            String::new()
        } else {
            format!("{}\n\n", meta.join(" · "))
        };
        format!(
            "{} 书 · overview\n\n{}\n{}\n{}\n\n{}\n\nEnter 选择",
            crate::workflow::filetree::IC_BOOK,
            show_title,
            b.book_id,
            meta,
            net
        )
    }

    /// 32③/m0966：search 书同样可进详情态（与 shelf 同构——同类做法推广）。
    /// detail 态右栏不渲染 preview → 此处补 touch 触发预取。
    fn detail_sections(
        &self,
        _path: &[String],
        sel: Option<&crate::workflow::navui::Item>,
    ) -> Option<Vec<(String, String)>> {
        let Some(crate::workflow::navui::Item::Leaf { value, .. }) = sel else {
            return None;
        };
        self.touch(value);
        let mut secs: Vec<(String, String)> = Vec::new();
        let books = self.all();
        let title = books
            .iter()
            .find(|b| b.book_id == *value)
            .map(|b| b.title.clone())
            .unwrap_or_default();
        secs.push(("开始阅读".to_string(), title));
        let net = self.net_text(value);
        if net.is_empty() {
            let fail = self.failed.lock().unwrap().contains(value);
            secs.push((
                "简介".to_string(),
                if fail {
                    "详情获取失败（重新搜索可重试）".to_string()
                } else {
                    "联网加载中…".to_string()
                },
            ));
        } else {
            secs.extend(crate::workflow::navui::parse_sections(&net));
        }
        // 132：进 Detail 按需预取完整书评——到位后 gen++ 重绘；书评节缺失则补、有则换
        self.cmt.touch(value);
        if let Some(full) = self.cmt.get(value) {
            let mut hit = false;
            for (t, b) in secs.iter_mut() {
                if t == "书评" {
                    *b = full.clone();
                    hit = true;
                }
            }
            if !hit {
                secs.push(("书评".to_string(), full));
            }
        }
        Some(secs)
    }

    /// 133b：net 未就绪 = 加载态（navui 150ms tick 重绘 spinner）。
    /// 12j①：失败书不再 spinner（failed→false，预览显示失败提示）。
    fn loading(&self, _path: &[String], sel: Option<&crate::workflow::navui::Item>) -> bool {
        let books = self.all();
        matches!(sel, Some(crate::workflow::navui::Item::Leaf { value, .. })
            if books.iter().any(|b| b.book_id == *value)
                && !self.failed.lock().unwrap().contains(value)
                && self.net_text(value).is_empty())
    }

    fn revision(&self) -> u64 {
        self.gen.load(Ordering::SeqCst)
    }

    /// 134b：navui 光标到底触发 → inherent load_more（分页追加）。
    fn load_more(&self) {
        SearchResults::load_more(self);
    }
}

pub(crate) fn pick_choice(
    nth: Option<usize>,
    mode: &str,
    len: usize,
) -> Result<PickChoice, String> {
    if let Some(n) = nth {
        if n < 1 || n > len {
            return Err(format!("-n {n} 超出范围（1-{len}）"));
        }
        return Ok(PickChoice::At(n - 1));
    }
    if len == 1 || mode != "pick" {
        return Ok(PickChoice::At(0));
    }
    Ok(PickChoice::Prompt)
}

/// 搜索并选择一本书，返回 `(book_id, title)`。
///
/// 选择规则（99/104）：`-n <n>` 指定第 n 个最高优先；否则单结果直选；
/// `search.mode=first`（默认）多结果取第 1；`pick` 模式多结果 TTY 输入序号
/// （非交互报错引导）；无结果/取消返回 `None`（错误已打印）。
pub async fn pick(
    keyword: &str,
    cfg: &Config,
    vb: bool,
    nth: Option<usize>,
) -> Option<(String, String)> {
    let api = Client::from_config(cfg, vb);
    util::progress(&format!("搜索 \"{keyword}\""));
    let books = match api.search(keyword, 1).await {
        Ok(b) => b,
        Err(e) => {
            util::clear_progress();
            eprintln!("  {RED}err{RST} {}", e);
            return None;
        }
    };
    util::clear_progress();
    if books.is_empty() {
        eprintln!("  {RED}err{RST} 无结果: {keyword}");
        return None;
    }
    // 132d：先定选择方式——pick+TTY 走 navui TUI（带 overview 预览），
    // CLI 序号输入仅作非 tty 兜底；126① 静默规则挪到 At 分支（TUI 自带列表不再打印）
    // 134b（m265）：search.tui 默认开——多结果且未 -n 直接 TUI（覆盖 first/pick）
    let choice = if cfg.search_tui && nth.is_none() && books.len() > 1 {
        crate::workflow::search::PickChoice::Prompt
    } else {
        match pick_choice(nth, &cfg.search_mode, books.len()) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("  {RED}err{RST} {e}");
                return None;
            }
        }
    };
    let idx = match choice {
        PickChoice::At(i) => {
            let silent = nth.is_some() || cfg.search_mode != "pick";
            if !silent {
                println!("  {CYAN}{} 本{RST}", books.len());
                println!();
                print_list(&books);
                if books.len() > 1 {
                    println!(
                        "  {DIM}取第 {} 个（search.mode={} · -n 可指定）{RST}",
                        i + 1,
                        cfg.search_mode
                    );
                }
            }
            i
        }
        PickChoice::Prompt => {
            use std::io::IsTerminal;
            let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            if tty {
                let th = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
                let src = SearchResults::new(keyword, books.clone(), 1);
                match crate::workflow::navui::run(&src, &[], &th) {
                    Some(crate::workflow::navui::Item::Leaf { value, .. }) => {
                        // 134b：书可能来自增量页——按 book_id 直取（不依赖首页索引）
                        let title = src
                            .all()
                            .iter()
                            .find(|b| b.book_id == value)
                            .map(|b| b.title.clone())
                            .unwrap_or_default();
                        return Some((value, title));
                    }
                    _ => {
                        eprintln!("  {DIM}取消{RST}");
                        return None;
                    }
                }
            } else if !std::io::stdin().is_terminal() {
                // 132e：非 tty 回退 stdout——编号列表打到 stdout（可 pipe/留档），
                // 再提示 -n / search.mode=first 重跑
                println!("  {CYAN}{} 本{RST} · 非交互式终端", books.len());
                println!();
                print_list(&books);
                eprintln!("  {RED}err{RST} 多个结果且非交互 · 用 -n <n> 指定序号，或 fq config set search.tui false");
                return None;
            } else {
                eprint!("\n  {DIM}输入序号 (1-{}, 0=取消): {RST}", books.len());
                std::io::stderr().flush().ok();
                let mut inp = String::new();
                std::io::stdin().read_line(&mut inp).ok()?;
                match inp.trim().parse::<usize>() {
                    Ok(n) if n >= 1 && n <= books.len() => n - 1,
                    _ => {
                        eprintln!("  {DIM}取消{RST}");
                        return None;
                    }
                }
            }
        }
    };
    let b = &books[idx];
    // 12m：记录搜索落点（词+选中书，@latest:search 数据源；去重 cap10）
    crate::store::searches_push(keyword, &b.book_id, &b.title).ok();
    Some((b.book_id.clone(), b.title.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 99/104：-n 优先、越界报错、first 默认取第 1、pick 才交互
    #[test]
    fn search_results_preview_contains_net_placeholder() {
        use crate::workflow::navui::NavSource;
        let b = Book {
            book_id: "123".into(),
            title: "秘诡法典".into(),
            author: "祈祷者".into(),
            score: "9.5".into(),
            category: "玄幻".into(),
            abstract_: String::new(),
            status: 1,
        };
        let src = SearchResults::new("诡秘", vec![b], 1);
        let item = crate::workflow::navui::Item::Leaf {
            name: "秘诡法典".into(),
            value: "123".into(),
        };
        let t = src.preview(&[], Some(&item));
        assert!(t.contains("overview"), "头: {t}");
        assert!(t.contains("秘诡法典"), "题: {t}");
        assert!(t.contains("联网预览"), "net 段: {t:?}");
        assert!(t.contains("Enter 选择"), "尾: {t:?}");
        // None → 空
        assert_eq!(src.preview(&[], None), "");
    }

    #[test]
    fn search_tui_default_on_and_crumb_format() {
        // 134b：search.tui 默认开；crumb=@search:key
        use crate::workflow::navui::NavSource;
        let cfg = crate::Config::load();
        assert!(cfg.search_tui, "search.tui 默认 true");
        let src = SearchResults::new("诡秘", vec![], 1);
        assert_eq!(src.crumb(&[]), "@search:诡秘");
    }

    #[test]
    fn pick_choice_priority() {
        // -n 最高：覆盖 first/pick 两种 mode
        assert_eq!(pick_choice(Some(2), "first", 5), Ok(PickChoice::At(1)));
        assert_eq!(pick_choice(Some(1), "pick", 5), Ok(PickChoice::At(0)));
        // -n 越界（含 0）→ Err
        assert!(pick_choice(Some(0), "first", 5).is_err());
        assert!(pick_choice(Some(6), "first", 5).is_err());
        // 单结果无论 mode 都直选
        assert_eq!(pick_choice(None, "first", 1), Ok(PickChoice::At(0)));
        assert_eq!(pick_choice(None, "pick", 1), Ok(PickChoice::At(0)));
        // 默认 first：多结果取第 1，不交互
        assert_eq!(pick_choice(None, "first", 5), Ok(PickChoice::At(0)));
        // pick 模式：多结果才交互
        assert_eq!(pick_choice(None, "pick", 5), Ok(PickChoice::Prompt));
    }
}
