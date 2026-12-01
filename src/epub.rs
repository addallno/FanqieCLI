use crate::types::Chapter;
use crate::util;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::FileOptions;
use zip::{CompressionMethod, ZipWriter};

fn stored_opts() -> FileOptions<'static, ()> {
    FileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o644)
}

fn deflated_opts() -> FileOptions<'static, ()> {
    FileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644)
}

/// 一次性写出完整 EPUB（O(n) 单遍）
///
/// 取代旧的 generate 骨架 + update_chapter 逐章全量重写（O(n²) 写放大）：
/// 章节目录、OPF、TOC 与全部章节正文按顺序写入同一个 ZipWriter，一次落盘。
///
/// # 参数
/// - `items`: (章, 正文) 列表；正文为 `None`（获取失败）时写占位段落
///
/// # 被工作流调用
/// - `download::Downloader::do_epub` — EPUB 模式下载
///
/// # CLI 调用
/// - `fq download <id> -f epub`
pub fn write_book(
    title: &str,
    items: &[(Chapter, Option<String>)],
    path: &Path,
) -> Result<(), String> {
    let f = fs::File::create(path).map_err(|e| format!("创建 EPUB: {}", e))?;
    let mut z = ZipWriter::new(f);

    z.start_file("mimetype", stored_opts())
        .map_err(|e| e.to_string())?;
    z.write_all(b"application/epub+zip")
        .map_err(|e| e.to_string())?;

    z.start_file("META-INF/container.xml", deflated_opts())
        .map_err(|e| e.to_string())?;
    z.write_all(
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\
<rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/>\
</rootfiles></container>",
    )
    .map_err(|e| e.to_string())?;

    let uuid = format!(
        "{:x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let now = now_iso();
    let ts = xml_esc(title);
    let mut opf = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"bid\">
<metadata>
<dc:identifier id=\"bid\">urn:uuid:{uuid}</dc:identifier>
<dc:title>{ts}</dc:title>
<dc:language>zh-CN</dc:language>
<meta property=\"dcterms:modified\">{now}</meta>
</metadata>
<manifest>
<item id=\"toc\" href=\"toc.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>"
    );
    for (ch, _) in items {
        opf.push_str(&format!(
            "\n<item id=\"ch{:04}\" href=\"ch{:04}.xhtml\" media-type=\"application/xhtml+xml\"/>",
            ch.index, ch.index
        ));
    }
    opf.push_str("\n</manifest>\n<spine>\n<itemref idref=\"toc\"/>");
    for (ch, _) in items {
        opf.push_str(&format!("\n<itemref idref=\"ch{:04}\"/>", ch.index));
    }
    opf.push_str("\n</spine>\n</package>");
    z.start_file("OEBPS/content.opf", deflated_opts())
        .map_err(|e| e.to_string())?;
    z.write_all(opf.as_bytes()).map_err(|e| e.to_string())?;

    let mut toc = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE html>
<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">
<head><title>{ts}</title></head>
<body><nav epub:type=\"toc\"><h1>{ts}</h1><ol>"
    );
    for (ch, _) in items {
        toc.push_str(&format!(
            "\n<li><a href=\"ch{:04}.xhtml\">{}</a></li>",
            ch.index,
            xml_esc(&util::chapter_heading(ch))
        ));
    }
    toc.push_str("\n</ol></nav></body></html>");
    z.start_file("OEBPS/toc.xhtml", deflated_opts())
        .map_err(|e| e.to_string())?;
    z.write_all(toc.as_bytes()).map_err(|e| e.to_string())?;

    for (ch, content) in items {
        let heading = xml_esc(&util::chapter_heading(ch));
        let body = match content {
            Some(text) => content_to_html(text),
            None => String::from("<p>获取失败</p>\n"),
        };
        let html = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE html>
<html xmlns=\"http://www.w3.org/1999/xhtml\">
<head><title>{h}</title></head>
<body><h1>{h}</h1>
{body}</body>
</html>",
            h = heading,
            body = body
        );
        z.start_file(format!("OEBPS/ch{:04}.xhtml", ch.index), deflated_opts())
            .map_err(|e| e.to_string())?;
        z.write_all(html.as_bytes()).map_err(|e| e.to_string())?;
    }

    z.finish().map_err(|e| e.to_string())?;
    Ok(())
}

fn content_to_html(s: &str) -> String {
    let mut out = String::new();
    for line in s.lines() {
        let t = line.trim();
        if t.is_empty() {
            out.push_str("<br/>\n");
        } else {
            out.push_str(&format!("<p>{}</p>\n", xml_esc(t)));
        }
    }
    out
}

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn now_iso() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let s = dur.as_secs();
    let days = s / 86400;
    let ts = s % 86400;
    let h = ts / 3600;
    let m = (ts % 3600) / 60;
    let sec = ts % 60;

    let mut y = 1970i64;
    let mut d = days as i64;
    loop {
        let dy = if lp(y) { 366 } else { 365 };
        if d < dy {
            break;
        }
        d -= dy;
        y += 1;
    }
    let mo = [
        31,
        if lp(y) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut mi = 0;
    for &md in &mo {
        if d < md {
            break;
        }
        d -= md;
        mi += 1;
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        mi + 1,
        d + 1,
        h,
        m,
        sec
    )
}

fn lp(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

// ===== 132a-2：EPUB 读解析（zip + container/OPF/nav + html→纯文本）=====

/// 解析结果：书名 + 按 spine 顺序的 (章标题, 正文纯文本)
#[derive(Debug)]
pub struct ParsedBook {
    pub title: String,
    pub chapters: Vec<(String, String)>,
}

fn read_zip_entry(ar: &mut zip::ZipArchive<fs::File>, name: &str) -> Result<String, String> {
    // 精确名 → URL 解码 → 大小写不敏感兜底
    let try_names = [name.to_string(), name.replace(' ', "%20")];
    for n in &try_names {
        if let Ok(mut f) = ar.by_name(n) {
            let mut s = String::new();
            f.read_to_string(&mut s)
                .map_err(|e| format!("读 {n}: {e}"))?;
            return Ok(s);
        }
    }
    let lower = name.to_ascii_lowercase();
    let names: Vec<String> = ar.file_names().map(|s| s.to_string()).collect();
    for n in names {
        if n.to_ascii_lowercase() == lower {
            let mut f = ar.by_name(&n).map_err(|e| e.to_string())?;
            let mut s = String::new();
            f.read_to_string(&mut s)
                .map_err(|e| format!("读 {n}: {e}"))?;
            return Ok(s);
        }
    }
    Err(format!("EPUB 内缺条目 {name}"))
}

/// 收集名为 `name` 的标签全文（`<name …>` / `<name …/>`）
fn tags_named<'a>(s: &'a str, name: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(st) = rest.find('<') {
        let Some(en) = rest[st..].find('>') else {
            break;
        };
        let tag = &rest[st + 1..st + en];
        let nm_end = tag
            .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .unwrap_or(tag.len());
        if &tag[..nm_end] == name {
            out.push(&rest[st..st + en + 1]);
        }
        rest = &rest[st + en + 1..];
    }
    out
}

/// 标签内属性值（key="…" 或 key='…'）
fn attr(tag: &str, key: &str) -> Option<String> {
    for q in ['"', '\''] {
        let pat = format!("{key}={q}");
        if let Some(p) = tag.find(&pat) {
            let rest = &tag[p + pat.len()..];
            if let Some(e) = rest.find(q) {
                return Some(rest[..e].to_string());
            }
        }
    }
    None
}

/// 第一个 `<name…>内容</name>`（name 允许带前缀写全，如 "dc:title"）
fn first_tag_text(s: &str, name: &str) -> Option<String> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let p = s.find(&open)?;
    let gt = s[p..].find('>')? + p;
    let rest = &s[gt + 1..];
    let e = rest.find(&close)?;
    Some(rest[..e].to_string())
}

/// 标签文本实体解码（数字 + 常用具名）
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(e) = rest.find(';') else {
            out.push('&');
            return out;
        };
        let ent = &rest[1..e];
        let dec = match ent {
            "nbsp" => Some(' '),
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            _ => {
                if let Some(h) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                    u32::from_str_radix(h, 16).ok().and_then(char::from_u32)
                } else if let Some(d) = ent.strip_prefix('#') {
                    d.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                }
            }
        };
        match dec {
            Some(c) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// XHTML → 纯文本：去 script/style/head、`<br>` 与块级闭合换行、去标签、解实体、压空行
pub fn html_to_text(html: &str) -> String {
    let mut s = html.to_string();
    // 去整块（head 里的 <title> 是章标题，不能当正文）
    for blk in ["head", "script", "style"] {
        let close_pat = format!("</{blk}>");
        while let Some(st) = s.find(&format!("<{blk}")) {
            let Some(open_end) = s[st..].find('>').map(|o| st + o + 1) else {
                break;
            };
            let Some(close) = s[open_end..].find(&close_pat) else {
                // 无闭合（畸形）——丢剩余
                s.truncate(st);
                break;
            };
            s.replace_range(st..open_end + close + blk.len() + 3, "");
        }
    }
    // <br …> / 换行类闭合 → \n
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(st) = rest.find('<') {
        out.push_str(&rest[..st]);
        let Some(en) = rest[st..].find('>') else {
            break;
        };
        let tag = &rest[st + 1..st + en];
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_br = name == "br" || name == "hr" || name == "img";
        let is_block_close = tag.starts_with('/') && {
            matches!(
                name.as_str(),
                "p" | "div"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "li"
                    | "tr"
                    | "blockquote"
                    | "section"
                    | "article"
                    | "body"
                    | "ol"
                    | "ul"
            )
        };
        if is_br || is_block_close {
            out.push('\n');
        }
        rest = &rest[st + en + 1..];
    }
    out.push_str(rest);
    let out = decode_entities(&out);
    // 行尾去空白 + 连续空行压成一个空行
    let mut lines: Vec<&str> = Vec::new();
    for l in out.split('\n') {
        let l = l.trim_end();
        if l.is_empty() && lines.last().is_some_and(|p: &&str| p.is_empty()) {
            continue;
        }
        lines.push(l);
    }
    let mut r = lines.join("\n");
    while r.ends_with('\n') {
        r.pop();
    }
    r
}

/// 读 zip 内 href（相对 opf 目录）的正文
fn read_href(ar: &mut zip::ZipArchive<fs::File>, base: &str, href: &str) -> Result<String, String> {
    let href = href.split('#').next().unwrap_or(href);
    let joined = if base.is_empty() {
        href.to_string()
    } else {
        format!("{base}{href}")
    };
    // 归一化 "OEBPS/../x"
    let mut parts: Vec<&str> = Vec::new();
    for p in joined.split('/') {
        match p {
            "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(p),
        }
    }
    read_zip_entry(ar, &parts.join("/"))
}

/// manifest 内 href 目录前缀（"OEBPS/ch.xhtml" → "OEBPS/"）
fn dir_of(p: &str) -> String {
    match p.rfind('/') {
        Some(i) => format!("{}/", &p[..i]),
        None => String::new(),
    }
}

/// **132a-2**：解析 EPUB 为内存书（title + spine 序章）。支持 EPUB3 nav 与 NCX 目录标题。
pub fn read_book(path: &Path) -> Result<ParsedBook, String> {
    let f = fs::File::open(path).map_err(|e| format!("打开 EPUB: {e}"))?;
    let mut ar = zip::ZipArchive::new(f).map_err(|e| format!("不是有效 EPUB/zip: {e}"))?;

    let container = read_zip_entry(&mut ar, "META-INF/container.xml")?;
    let opf_path = tags_named(&container, "rootfile")
        .first()
        .and_then(|t| attr(t, "full-path"))
        .ok_or("container.xml 无 full-path")?;
    let opf = read_zip_entry(&mut ar, &opf_path)?;
    let base = dir_of(&opf_path);

    let title = first_tag_text(&opf, "dc:title")
        .or_else(|| first_tag_text(&opf, "title"))
        .map(|s| decode_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });

    // manifest: id → (href, properties, media-type)
    let mut man: Vec<(String, String, String, String)> = Vec::new();
    for t in tags_named(&opf, "item") {
        if let (Some(id), Some(href)) = (attr(t, "id"), attr(t, "href")) {
            let props = attr(t, "properties").unwrap_or_default();
            let mt = attr(t, "media-type").unwrap_or_default();
            man.push((id, href, props, mt));
        }
    }
    let find_man = |id: &str| man.iter().find(|m| m.0 == id);

    // 目录标题映射：href(去#) → label（nav 文档或 NCX）
    let mut toc_map: std::collections::HashMap<String, String> = Default::default();
    let toc_item = man
        .iter()
        .find(|m| m.2.contains("nav"))
        .or_else(|| man.iter().find(|m| m.3.contains("dtbncx")));
    if let Some((_, href, props, mt)) = toc_item {
        if let Ok(doc) = read_href(&mut ar, &base, href) {
            if props.contains("nav") {
                // EPUB3：<a href="x">label</a>——要标签体，tags_named 只给开标签，手扫
                let mut rest = doc.as_str();
                while let Some(st) = rest.find("<a") {
                    let after = &rest[st + 2..st + 3];
                    if !(after.is_empty()
                        || after[0..1]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_whitespace()))
                    {
                        rest = &rest[st + 2..];
                        continue; // <abbr> 等
                    }
                    let Some(en) = rest[st..].find('>') else {
                        break;
                    };
                    let tag = &rest[st..=st + en];
                    let h = attr(tag, "href");
                    let cend = rest[st + en + 1..].find("</a>");
                    match (h, cend) {
                        (Some(h), Some(c)) => {
                            let txt = decode_entities(rest[st + en + 1..st + en + 1 + c].trim());
                            if !txt.is_empty() {
                                toc_map.insert(h.split('#').next().unwrap_or(&h).to_string(), txt);
                            }
                            rest = &rest[st + en + 1 + c + 4..];
                        }
                        _ => rest = &rest[st + en + 1..],
                    }
                }
            } else if mt.contains("dtbncx") {
                // NCX：<navLabel><text>…</text></navLabel><content src="…"/>
                for np in tags_named(&doc, "navPoint") {
                    let label = first_tag_text(np, "text")
                        .map(|s| decode_entities(s.trim()))
                        .unwrap_or_default();
                    let src = tags_named(np, "content")
                        .first()
                        .and_then(|t| attr(t, "src"));
                    if let (true, Some(s)) = (!label.is_empty(), src) {
                        toc_map.insert(s.split('#').next().unwrap_or(&s).to_string(), label);
                    }
                }
            }
        }
    }

    // spine 顺序（跳过 nav/toc 自身）
    let mut chapters = Vec::new();
    let nav_hrefs: Vec<String> = man
        .iter()
        .filter(|m| m.2.contains("nav") || m.3.contains("dtbncx") || m.0 == "toc")
        .map(|m| m.1.clone())
        .collect();
    for t in tags_named(&opf, "itemref") {
        let Some(idref) = attr(t, "idref") else {
            continue;
        };
        let Some((_, href, _, _)) = find_man(&idref) else {
            continue;
        };
        if nav_hrefs.iter().any(|h| h == href) {
            continue;
        }
        let stem = href
            .split('#')
            .next()
            .unwrap_or(href)
            .rsplit('/')
            .next()
            .unwrap_or(href)
            .trim_end_matches(".xhtml")
            .trim_end_matches(".html")
            .trim_end_matches(".htm");
        let label = toc_map
            .get(href.split('#').next().unwrap_or(href))
            .cloned()
            .unwrap_or_else(|| decode_entities(stem));
        let body = match read_href(&mut ar, &base, href) {
            Ok(h) => html_to_text(&h),
            Err(_) => String::new(), // 单章缺失不整体失败
        };
        chapters.push((label, body));
    }
    if chapters.is_empty() {
        return Err("EPUB spine 为空（无可读章节）".into());
    }
    Ok(ParsedBook { title, chapters })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Chapter;

    fn ch(i: usize, title: &str) -> Chapter {
        Chapter {
            index: i,
            item_id: format!("c{i}"),
            title: title.into(),
        }
    }

    #[test]
    fn read_book_roundtrip() {
        let dir = std::env::temp_dir().join(format!("fq-epub-rt-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("rt.epub");
        let items = vec![
            (
                ch(1, "第一章 起点"),
                Some("正文一，第一行。\n\n正文一，第二行 <b>带标签</b>。".into()),
            ),
            (ch(2, "第二章 转折"), Some("第二章内容 & 实体测试。".into())),
            (ch(3, "终章"), None),
        ];
        write_book("测试书·圆轨", &items, &p).unwrap();

        let bk = read_book(&p).unwrap();
        assert_eq!(bk.title, "测试书·圆轨");
        // spine 含 toc 文档 → 必须被跳过：正好 3 章
        assert_eq!(bk.chapters.len(), 3);
        // TOC 标题从 nav 映射
        assert_eq!(bk.chapters[0].0, "第一章 起点");
        // chapter_heading 对无章号标题补「第3章」前缀（write_book 写入的是 heading 不是原题）
        assert_eq!(bk.chapters[2].0, "第3章 终章");
        // 正文：h1 章题 + 段落（head/title 不混入）
        let b0 = &bk.chapters[0].1;
        assert!(b0.contains("正文一，第一行。"), "{b0:?}");
        // 原书里 <b> 是被 xml 转义的字面文本（<b>）→ 解码后按原文显示；
        // 真标签（<p>/<h1>/<head>）已剥除，无 HTML 残迹
        assert!(b0.contains("第二行 <b>带标签</b>。"), "{b0:?}");
        assert!(!b0.contains("<p"), "{b0:?}");
        assert!(!b0.contains("<h1"), "{b0:?}");
        // 实体解码
        assert!(
            bk.chapters[1].1.contains("第二章内容 & 实体测试。"),
            "{:?}",
            bk.chapters[1].1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_book_rejects_garbage() {
        let p = std::env::temp_dir().join(format!("fq-epub-bad-{}.epub", std::process::id()));
        fs::write(&p, b"not a zip at all").unwrap();
        let err = read_book(&p);
        assert!(err.is_err(), "{err:?}");
        let e = err.unwrap_err();
        assert!(e.contains("zip") || e.contains("EPUB"), "{e}");
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn html_to_text_blocks() {
        let h = "<html><head><title>章题</title></head><body><h1>章题</h1><p>甲</p><br/><p>乙</p><script>x()</script></body></html>";
        let t = html_to_text(h);
        assert!(
            !t.contains("章题") || t.matches("章题").count() <= 2,
            "{t:?}"
        );
        assert!(!t.contains("x()"), "{t:?}");
        assert!(t.contains("甲") && t.contains("乙"), "{t:?}");
        assert!(!t.contains('<'), "{t:?}");
    }
}
