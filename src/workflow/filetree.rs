//! 本地文件/目录书源（132a）：导航 UI 的文件系统适配器。
//! - 图标抄 yazi preset `theme-dark.toml [icon]`（m0417 拍板）；
//! - 过滤只显示目录与支持的文件（txt/epub；md/xml/html 码位留档 further 开启）；
//! - 含 info.list 的目录聚合为一本书（Finder .app 语义，m0401 ②）。

use super::navui::{Item, NavSource};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// 图标码位（yazi theme-dark [icon] 抄录）：
// dir=U+E5FF、file fallback=U+F15B、txt=U+F0219、epub=U+E28B
// future（开过滤时启用）：md=U+F48A、xml=U+F05C0、html=U+E736
const IC_DIR: &str = "\u{e5ff}"; // 󰣏
const IC_FILE: &str = "\u{f15b}"; // 
const IC_TXT: &str = "\u{f0219}"; // 󰈙
pub(crate) const IC_BOOK: &str = "\u{e28b}"; // （epub/书目录）

/// 过滤器（m0401 ④）：只放行支持的文件类型。
pub fn supported_ext(ext: &str) -> bool {
    matches!(ext.to_lowercase().as_str(), "txt" | "epub")
}

/// 文件扩展（小写；无扩展 = ""）。
pub fn ext_of(p: &Path) -> String {
    p.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase()
}

/// 书目录标识（m0401 ②，Finder .app 语义）：含 info.list。
pub fn is_book_dir(p: &Path) -> bool {
    p.join("info.list").is_file()
}

/// 文件/书目录的行内图标。
fn icon_of(p: &Path) -> &'static str {
    if is_book_dir(p) {
        IC_BOOK
    } else if ext_of(p) == "txt" {
        IC_TXT
    } else {
        IC_FILE // epub 等（过滤后的支持集）
    }
}

/// 本地文件系统数据源：root=起始目录，path=[子目录名…]。
/// 132c：`net` = 联网 overview 预取缓存（book_id → 预渲染文本），
/// entries() 发现书 id 时经 `Handle::try_current().spawn` 后台拉取，
/// preview() 读缓存与本地聚合拼接；非 async 场景 spawn 不了 → 纯本地聚合兜底。
pub struct FileTree {
    pub root: PathBuf,
    net: Arc<Mutex<HashMap<String, String>>>,
    inflight: Arc<Mutex<HashSet<String>>>,
    gen: Arc<std::sync::atomic::AtomicU64>,
    /// 165：info.list+total_bytes 按书目录 mtime 缓存——navui 每帧全量
    /// read_dir+stat 解析是磁盘 IO 大头；改名/文件增删才重解析
    info_cache: Arc<Mutex<InfoCache>>,
    /// 166①：书评预取——与 shelf/search 同一套 FullCmt（共享补全）
    cmt: crate::workflow::account::FullCmt,
}

/// 165：书目录缓存（mtime, info.list 惰性, total_bytes 惰性）；None=未算。
/// 存 Result 保留读取失败原因（错误路径仍每次重试并回传 e）。
type InfoCache = HashMap<
    PathBuf,
    (
        std::time::SystemTime,
        Option<Result<crate::download::InfoList, String>>,
        Option<u64>,
    ),
>;

impl FileTree {
    /// 165：书目录 info.list 缓存——mtime 变才重解析；解析失败不缓存（重试）。
    fn cached_info(&self, dir: &std::path::Path) -> Result<crate::download::InfoList, String> {
        let mt = dir
            .metadata()
            .and_then(|m| m.modified())
            .map_err(|e| format!("读 {}: {e}", dir.display()))?;
        let mut g = self.info_cache.lock().unwrap();
        let e = g.entry(dir.to_path_buf()).or_insert((mt, None, None));
        if e.0 != mt {
            *e = (mt, None, None);
        }
        if e.1.is_none() {
            e.1 = Some(crate::download::read_info_list(dir));
        }
        e.1.clone()
            .unwrap_or_else(|| Err("info.list 未命中且无法解析".into()))
    }

    /// 165：书目录 total_bytes 缓存（与 info 同失效条件）。
    fn cached_kb(&self, dir: &std::path::Path) -> u64 {
        let Ok(md) = dir.metadata() else {
            return Self::dir_bytes(dir);
        };
        let Ok(mt) = md.modified() else {
            return Self::dir_bytes(dir);
        };
        let mut g = self.info_cache.lock().unwrap();
        let e = g.entry(dir.to_path_buf()).or_insert((mt, None, None));
        if e.0 != mt {
            *e = (mt, None, None);
        }
        if e.2.is_none() {
            e.2 = Some(Self::dir_bytes(dir));
        }
        e.2.unwrap_or(0)
    }

    fn dir_bytes(dir: &std::path::Path) -> u64 {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.metadata().ok())
                    .filter(|m| m.is_file())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0)
    }

    pub fn new(root: PathBuf) -> Self {
        let gen = Arc::new(std::sync::atomic::AtomicU64::new(0));
        Self {
            root,
            net: Arc::new(Mutex::new(HashMap::new())),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            info_cache: Arc::new(Mutex::new(HashMap::new())),
            cmt: crate::workflow::account::FullCmt::new(gen.clone()),
            gen,
        }
    }

    /// 发现书 id：缓存命中跳过，否则后台预取（联网 overview）。
    fn touch(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        let net = self.net.lock().unwrap();
        if net.contains_key(id) {
            return;
        }
        let mut inf = self.inflight.lock().unwrap();
        if !inf.insert(id.to_string()) {
            return;
        }
        drop(inf);
        drop(net);
        let net = self.net.clone();
        let inflight = self.inflight.clone();
        let bid = id.to_string();
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            // 独立 OS 线程 + block_on：navui 事件循环同步阻塞当前 worker，
            // worker 少时 tokio::spawn 会饥饿——线程版不占 worker（132c）。
            let gen = self.gen.clone();
            std::thread::spawn(move || {
                let txt = h
                    .block_on(super::info::detail_json(&bid))
                    .map(|d| net_overview(&d));
                let mut g = net.lock().unwrap();
                match txt {
                    Some(t) => {
                        g.insert(bid.clone(), t);
                    }
                    None => {
                        g.insert(bid.clone(), String::new()); // 失败也占位，不重试
                    }
                }
                inflight.lock().unwrap().remove(&bid);
                drop(g);
                gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst); // 触发 navui 重绘
            });
        }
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

/// 联网 overview 文本（132c ⑤ 联网半）：detail_json `/data` 字段，
/// 样式向 `fq info overview` 的 print_head 靠（作者/热度/简介），纯文本无 ANSI。
pub(crate) fn net_overview(d: &serde_json::Value) -> String {
    let s = |p: &str| {
        d.pointer(p)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut out = String::new();
    let author = s("/data/author");
    if !author.is_empty() {
        out.push_str(&format!("作者\n  {author}\n"));
    }
    // 热度行（同 print_head：read_cnt_text / score / 收藏）
    let mut hot: Vec<String> = Vec::new();
    let read = {
        let t = s("/data/read_cnt_text");
        if t.is_empty() {
            s("/data/read_cnt_fallback_text")
        } else {
            t
        }
    };
    if !read.is_empty() {
        hot.push(read);
    }
    if let Ok(sc) = s("/data/score").parse::<f64>() {
        if sc > 0.0 {
            hot.push(format!("{sc}分"));
        }
    }
    if let Ok(n) = s("/data/all_bookshelf_count").parse::<u64>() {
        if n > 0 {
            hot.push(format!("收藏 {}", super::info::fmt_wan(n)));
        }
    }
    if !hot.is_empty() {
        out.push_str(&format!("热度\n  {}\n", hot.join(" · ")));
    }
    let intro = s("/data/abstract").replace('\n', " ");
    if !intro.is_empty() {
        let n = 180usize.min(intro.chars().count());
        let abbr: String = intro.chars().take(n).collect();
        let tail = if intro.chars().count() > n { "…" } else { "" };
        out.push_str(&format!("简介\n  {abbr}{tail}\n"));
    }
    out
}

impl NavSource for FileTree {
    fn entries(&self, path: &[String]) -> Result<Vec<Item>, String> {
        let mut dir = self.root.clone();
        for seg in path {
            dir.push(seg);
        }
        let rd = std::fs::read_dir(&dir).map_err(|e| format!("读 {}: {}", dir.display(), e))?;
        let mut items: Vec<Item> = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if is_book_dir(&p) {
                    // 书目录 = Leaf：选中即打开整本（m0401 ②）
                    let info = self.cached_info(&p).ok(); // 165：mtime 缓存
                    if let Some((id, _, _, _)) = &info {
                        self.touch(id); // 132c 联网 overview 后台预取
                    }
                    let title = info
                        .as_ref()
                        .map(|(_, t, _, _)| t.clone())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| {
                            p.file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        });
                    items.push(Item::Leaf {
                        name: format!("{} {title}", icon_of(&p)),
                        value: p.to_string_lossy().into_owned(),
                    });
                } else {
                    // 普通目录：name=真实名（图标由 label 加，path 段不带图标）
                    items.push(Item::Dir(
                        p.file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    ));
                }
            } else if supported_ext(&ext_of(&p)) {
                let name = p
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                items.push(Item::Leaf {
                    name: format!("{} {name}", icon_of(&p)),
                    value: p.to_string_lossy().into_owned(),
                });
            }
        }
        // 目录在前、文件/书在后；同组按名排序
        items.sort_by(|a, b| match (a, b) {
            (Item::Dir(x), Item::Dir(y)) => x.cmp(y),
            (Item::Dir(_), _) => std::cmp::Ordering::Less,
            (_, Item::Dir(_)) => std::cmp::Ordering::Greater,
            (Item::Leaf { name: x, .. }, Item::Leaf { name: y, .. }) => x.cmp(y),
        });
        Ok(items)
    }

    fn crumb(&self, path: &[String]) -> String {
        let mut s = self.root.to_string_lossy().into_owned();
        if !s.ends_with('/') {
            s.push('/');
        }
        for seg in path {
            s.push_str(seg);
            s.push('/');
        }
        s
    }

    fn preview(&self, path: &[String], sel: Option<&Item>) -> String {
        let mut dir = self.root.clone();
        for seg in path {
            dir.push(seg);
        }
        match sel {
            None => {
                let rd = std::fs::read_dir(&dir).ok();
                let (mut nd, mut nf) = (0usize, 0usize);
                if let Some(rd) = rd {
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.is_dir() {
                            nd += 1;
                        } else if supported_ext(&ext_of(&p)) {
                            nf += 1;
                        }
                    }
                }
                format!(
                    "{}\n\n目录\n  {} 个子目录\n  {} 个支持文件\n\nEnter 打开选中项",
                    self.crumb(path),
                    nd,
                    nf
                )
            }
            Some(Item::Dir(_)) => format!("{IC_DIR} 目录\n\nEnter 进入\nh/← 上级"),
            Some(Item::Leaf { value, .. }) => {
                let p = Path::new(value);
                if p.is_dir() && is_book_dir(p) {
                    // 132c：书目录 preview = overview（联网增强拼本地聚合，断网=纯本地）
                    match self.cached_info(p) {
                        Ok((id, title, fmt, chs)) => {
                            let net = self.net_text(&id);
                            let total_kb = self.cached_kb(p); // 165：mtime 缓存
                                                              // 133b：net 未就绪 → spinner 动画帧（与 search 同款）
                            let net = if net.is_empty() {
                                format!("{} 联网预览加载中…", crate::util::spinner_tick())
                            } else {
                                net
                            };
                            let top = chs.len().min(5);
                            let mut list = String::new();
                            for (i, t, _) in chs.iter().take(top) {
                                list.push_str(&format!("  {i:04}  {t}\n"));
                            }
                            if chs.len() > top {
                                list.push_str(&format!("  … 共 {} 章\n", chs.len()));
                            }
                            format!(
                                "{IC_BOOK} 书 · overview\n\n{title}\n{id}\n格式 {fmt} · {} 章 · {} KB\n\n{net}\n章节目录\n{list}\n路径\n  {value}\n\nEnter 打开",
                                chs.len(),
                                total_kb / 1024
                            )
                        }
                        Err(e) => format!("{IC_BOOK} 书目录\n\ninfo.list 读取失败: {e}"),
                    }
                } else {
                    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    format!(
                        "{IC_FILE} 文件\n\n{}\n\n类型\n  {}\n\n大小\n  {} B\n\n路径\n  {}\n\nEnter 打开阅读",
                        p.file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        ext_of(p),
                        size,
                        value
                    )
                }
            }
        }
    }

    /// 列表行文本：目录加图标前缀（Leaf 图标已在 name 内），path 段保持真实名。
    fn label(&self, item: &Item) -> String {
        match item {
            Item::Dir(g) => format!("{IC_DIR} {g}/"),
            Item::Leaf { name, .. } => format!(" {name}"),
        }
    }

    /// 133b：书目录且 net 未就绪 = 加载态（navui 150ms tick 重绘 spinner）。
    /// 166①：本地书分节——与 shelf/search 共享同一套（overview+书评）。
    /// 原默认 None=本地书 Detail 无分节无书评（用户：「以为这个步骤是共享的一套」）。
    fn detail_sections(
        &self,
        _path: &[String],
        sel: Option<&Item>,
    ) -> Option<Vec<(String, String)>> {
        let Some(Item::Leaf { value, .. }) = sel else {
            return None;
        };
        let p = std::path::Path::new(value);
        if !(p.is_dir() && is_book_dir(p)) {
            return None; // 非书目录（普通文件等）无分节
        }
        let Ok((id, title, _, _)) = self.cached_info(p) else {
            return None;
        };
        self.touch(&id);
        let mut secs: Vec<(String, String)> = vec![("开始阅读".to_string(), title)];
        let net = self.net_text(&id);
        if net.is_empty() {
            secs.push(("简介".to_string(), "联网加载中…".to_string()));
        } else {
            secs.extend(crate::workflow::navui::parse_sections(&net));
        }
        self.cmt.touch(&id);
        if let Some(full) = self.cmt.get(&id) {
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

    fn loading(&self, _path: &[String], sel: Option<&Item>) -> bool {
        let Some(Item::Leaf { value, .. }) = sel else {
            return false;
        };
        let p = std::path::Path::new(value);
        if !(p.is_dir() && is_book_dir(p)) {
            return false;
        }
        // 166①：走 mtime 缓存——原每帧 read_info_list=每帧磁盘 IO（批4 漏网）
        match self.cached_info(p) {
            Ok((id, ..)) => self.net_text(&id).is_empty(),
            Err(_) => false,
        }
    }

    /// 132c：联网预取缓存代——完成后 navui poll 检测到变化自动重绘。
    fn revision(&self) -> u64 {
        self.gen.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_ext_filter() {
        assert!(supported_ext("txt"));
        assert!(supported_ext("TXT"));
        assert!(supported_ext("epub"));
        // md/xml/html further 再开（m0401 ③④）
        assert!(!supported_ext("md"));
        assert!(!supported_ext("xml"));
        assert!(!supported_ext("html"));
        assert!(!supported_ext("exe"));
        assert!(!supported_ext(""));
    }

    /// 166①：本地书 Detail 分节与 shelf/search 共享（原默认 None=无书评）。
    #[test]
    fn detail_sections_shared_for_book_dir() {
        let tmp = std::env::temp_dir().join(format!("fq_fst_{}", std::process::id()));
        let book = tmp.join("测试书");
        std::fs::create_dir_all(&book).unwrap();
        std::fs::write(
            book.join("info.list"),
            r#"{"book_id":"123","book_title":"测试书","format":"txt","chapters":[]}"#,
        )
        .unwrap();
        let ft = FileTree::new(tmp.clone());
        let entries = ft.entries(&[]).unwrap();
        let leaf = entries
            .iter()
            .find(|i| matches!(i, Item::Leaf { .. }))
            .expect("书目录应为 Leaf");
        let secs = ft.detail_sections(&[], Some(leaf)).expect("书目录应有分节");
        assert_eq!(secs[0].0, "开始阅读");
        assert_eq!(secs[0].1, "测试书");
        // 非书目录（tmp 根下普通文件）→ None
        std::fs::write(tmp.join("a.txt"), "x").unwrap();
        let entries2 = ft.entries(&[]).unwrap();
        let plain = entries2
            .iter()
            .find(|i| matches!(i, Item::Leaf { value, .. } if value.ends_with("a.txt")))
            .expect("普通文件应为 Leaf");
        assert!(ft.detail_sections(&[], Some(plain)).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn net_overview_fields() {
        let d: serde_json::Value = serde_json::json!({
            "data": {
                "author": "本止戒",
                "read_cnt_text": "2.5万人在读",
                "score": "9.5",
                "all_bookshelf_count": "3130",
                "abstract": "秦渊，字厌晚。\n穿书了"
            }
        });
        let t = net_overview(&d);
        assert!(t.contains("作者"), "{t}");
        assert!(t.contains("本止戒"), "{t}");
        assert!(t.contains("2.5万人在读 · 9.5分 · 收藏 3130"), "{t}");
        assert!(t.contains("简介"), "{t}");
        // 简介换行折叠为空格（同 print_head replace('\n',' ')）
        assert!(t.contains("秦渊，字厌晚。 穿书了"), "{t}");
        // 缺字段容错
        let empty = net_overview(&serde_json::json!({"data": {}}));
        assert!(empty.is_empty(), "{empty:?}");
    }

    #[test]
    fn revision_starts_zero() {
        let ft = FileTree::new(std::env::temp_dir());
        assert_eq!(NavSource::revision(&ft), 0);
    }

    #[test]
    fn book_dir_and_icons() {
        let tmp = std::env::temp_dir().join("fq-filetree-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("某书")).unwrap();
        assert!(!is_book_dir(&tmp.join("某书")));
        std::fs::write(tmp.join("某书/info.list"), "{}").unwrap();
        assert!(is_book_dir(&tmp.join("某书")));
        std::fs::write(tmp.join("a.txt"), "x").unwrap();
        std::fs::write(tmp.join("b.md"), "x").unwrap();
        let ft = FileTree::new(tmp.clone());
        let items = ft.entries(&[]).unwrap();
        // 过滤：b.md 不显示；书目录(Leaf)+a.txt(Leaf) 共 2 项
        assert_eq!(items.len(), 2, "{items:?}");
        // 书目录是 Leaf（选中即打开）
        assert!(
            items
                .iter()
                .any(|i| matches!(i, Item::Leaf { value, .. } if value.ends_with("某书"))),
            "书目录应为 Leaf: {items:?}"
        );
        // label：目录带图标前缀，name 中 path 段不含图标（Dir 真实名）
        let d = ft.entries(&[]).unwrap();
        for it in &d {
            if let Item::Dir(g) = it {
                assert!(ft.label(it).starts_with(IC_DIR));
                assert!(!g.contains(IC_DIR), "path 段不应含图标: {g}");
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
