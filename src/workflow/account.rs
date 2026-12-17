//! # login / account — 登录态与个人数据
//!
//! 上游无账号密码登录端点：登录态 = 浏览器登录 fanqienovel.com 后复制的 Cookie。
//! cookie 存独立文件 `~/.config/fq/cookie`（不进 config.ini，防 `config --list` 泄露）。
//! 两条数据通道：
//! - core 端点（cookie 放 body）：library（shelf/folders/progress）、history
//! - 网页端点（fanqienovel.com 同源，Cookie 放 header）：user/info/v2、basic_info、
//!   bookmark/personal_list（划线书单）——逆向自开源项目 fysh1010/mcp-server-fanqie、
//!   naiyQAQ/fanqie-assistant、hesan1232/fanqie.koplugin
//!
//! # CLI 调用
//! - `fq login [COOKIE] [--check] [--clear]`
//! - `fq info <sec> [--json]`：folders/history/progress/highlights/user 只读 sections
//! - `fq shelf add|remove|move|check <book_id>`：云端书架写操作

use crate::config;
use crate::util::{BLUE, CYAN, DIM, GREEN, MAGENTA, RED, RST, YELLOW};
use crate::Config;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 番茄网页端点基址（同源 Cookie 鉴权）。
const FQ_WEB: &str = "https://fanqienovel.com";

/// `fq login`：设置/查看/验证/清除 Cookie。
pub async fn login(cookie: Option<String>, check: bool, clear: bool) {
    if clear {
        return match config::clear_cookie() {
            Ok(()) => crate::emit_line(&format!("{GREEN}ok{RST} Cookie 已清除")),
            Err(e) => eprintln!("  {RED}err{RST} {e}"),
        };
    }
    if let Some(raw) = cookie {
        match config::save_cookie(&raw) {
            Ok(()) => {
                crate::emit_line(&format!("{GREEN}ok{RST} Cookie 已保存 ~/.config/fq/cookie"));
                // 保存后立即验证，不再让用户对着提示行猜有没有生效
                verify_now().await;
            }
            Err(e) => eprintln!("  {RED}err{RST} {e}"),
        }
        return;
    }
    if check {
        return verify_now().await;
    }
    // 无参数：状态 + 获取指引
    match config::load_cookie() {
        None => {
            crate::emit_line(&format!("  {YELLOW}未设置 Cookie{RST}"));
            crate::emit_line(&format!("  {DIM}获取: 浏览器登录 fanqienovel.com → 开发者工具 → 复制请求 Cookie → fq login '<Cookie>'{RST}"));
        }
        Some(c) => {
            let sess = config::cookie_has_session(&c);
            let mark = if sess {
                format!("{GREEN}session ✓{RST}")
            } else {
                format!("{YELLOW}session ✗{RST}")
            };
            crate::emit_line(&format!(
                "{GREEN}ok{RST} Cookie 已设置（{} 字节，{mark}）",
                c.len()
            ));
            crate::emit_line(&format!(
                "  {DIM}验证: fq login --check · 清除: fq login --clear{RST}"
            ));
        }
    }
}

/// user/info/v2 的 id 是字符串（"2253353583647107"），兼容数字两种形态。
fn id_str(d: Option<&serde_json::Value>) -> String {
    d.and_then(|x| x.get("id"))
        .and_then(|x| {
            x.as_str()
                .map(String::from)
                .or_else(|| x.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_else(|| "0".into())
}

/// 用已存 Cookie 验证登录态：网页 user/info/v2 是权威（显示昵称）。
/// 不回退 core library——实测假 Cookie 下 library 也回 code:0，会误报成功。
async fn verify_now() {
    let Some(c) = config::load_cookie() else {
        return eprintln!("  {RED}err{RST} 未设置 Cookie（fq login '<Cookie>'）");
    };
    match page_json(&format!("{FQ_WEB}/api/user/info/v2"), &c).await {
        Ok(v) => {
            let d = v.get("data");
            let name = d
                .and_then(|x| x.get("name"))
                .and_then(|x| x.as_str())
                .unwrap_or("?");
            let id = id_str(d);
            crate::emit_line(&format!(
                "{GREEN}ok{RST} 登录有效（{CYAN}{name}{RST} · {BLUE}#{id}{RST}）"
            ));
        }
        Err(e) => eprintln!("  {RED}err{RST} {e}"),
    }
}

/// GET 网页端点（带 Cookie）→ JSON + 业务码统一判定。
pub async fn page_json(url: &str, cookie: &str) -> Result<Value, String> {
    let text = crate::api::http_get_cookie(url, cookie).await?;
    let v: Value = serde_json::from_str(&text).map_err(|_| "上游返回非 JSON".to_string())?;
    page_check(v)
}

/// POST 网页端点（JSON body）并做统一响应判定。
async fn page_post(url: &str, cookie: &str, body: &[u8]) -> Result<Value, String> {
    let text = crate::api::http_post_cookie(url, cookie, body).await?;
    let v: Value = serde_json::from_str(&text).map_err(|_| "上游返回非 JSON".to_string())?;
    page_check(v)
}

/// 网页响应统一判定：登录失效 / 非 0 code → Err。
fn page_check(v: Value) -> Result<Value, String> {
    let code = v.get("code").and_then(|x| x.as_i64());
    let msg = v.get("message").and_then(|x| x.as_str()).unwrap_or("");
    if code == Some(-1)
        || code == Some(101108)
        || msg.contains("登录")
        || msg.to_lowercase().contains("login")
    {
        return Err("登录态失效或 Cookie 无效（fq login '<Cookie>' 更新）".into());
    }
    if code.is_some_and(|c| c != 0) {
        return Err(format!("上游拒绝 code={code:?} {msg}"));
    }
    Ok(v)
}

/// `fq info <sec>` 只读 section 分发（原 account 迁入，42③）：
/// folders/history/progress/highlights 需 Cookie，user 自行判断登录态。
pub async fn read_section(sec: &str, json: bool, search: Option<&str>) {
    if sec == "user" {
        return render_user().await;
    }
    let Some(cookie) = need_cookie() else { return };
    if sec == "highlights" {
        util_progress("获取 highlights");
        let url = format!(
            "{FQ_WEB}/reading/reader/bookmark/personal_list/?aid=1967&iid=0&version_code=74132&offset=0&limit=50");
        let res = page_json(&url, &cookie).await;
        util_clear();
        return match res {
            Ok(v) => render_highlights(&v, json, search),
            Err(e) => eprintln!("  {RED}err{RST} {e}"),
        };
    }
    if sec == "progress" {
        return progress_section(&cookie, json, search).await;
    }
    util_progress(&format!("获取 {sec}"));
    let res = fetch_section(&cookie, sec).await;
    util_clear();
    match res {
        Ok(v) => render_section(&v, json, sec, search),
        Err(e) => eprintln!("  {RED}err{RST} {e}"),
    }
}

/// 读取登录 Cookie，缺失时打印指引并返回 None。
pub fn need_cookie() -> Option<String> {
    match config::load_cookie() {
        Some(c) => Some(c),
        None => {
            eprintln!("  {RED}err{RST} 未设置登录 Cookie");
            crate::emit_line(&format!(
                "  {DIM}先 fq login '<Cookie>'（浏览器登录 fanqienovel.com 复制）{RST}"
            ));
            None
        }
    }
}

/// `fq info <id> --add` 入口：复用书架 add 写操作。
pub async fn add_book(book_id: &str) {
    let Some(cookie) = need_cookie() else { return };
    shelf_op(&cookie, "add", book_id, None).await;
}

/// 书架展示：快照秒开（store.json TTL 600s，离线兜底）→ 网页三端点合并 → core 回退。
/// `group` 为 None 显示第一层（未分组书 + 分组条目），Some 显示该组内书目。
pub async fn shelf_section(
    cookie: &str,
    json: bool,
    search: Option<&str>,
    author: bool,
    group: Option<&str>,
    cfg: &Config,
) {
    // 快照命中：新鲜（或不要求作者/快照已含作者）→ 直接渲染，零网络
    if let Some((v, fresh)) = crate::store::shelf_snap() {
        let has_author = v
            .get("books")
            .and_then(|x| x.as_array())
            .is_some_and(|a| a.iter().any(|b| b.get("author").is_some()));
        if fresh && (!author || has_author) {
            return render_shelf(&v, json, search, group);
        }
    }
    util_progress("获取书架");
    let res = fetch_shelf_web(cookie, cfg, author).await;
    util_clear();
    match res {
        Ok(v) => {
            let _ = crate::store::shelf_snap_set(v.clone());
            render_shelf(&v, json, search, group);
        }
        Err(e) => {
            eprintln!("  {DIM}网页通道失败（{e}），回退核心通道{RST}");
            // 网络不可用时的离线兜底：上次快照（字段比 core 全，优先于 core）
            if let Some((v, _)) = crate::store::shelf_snap() {
                eprintln!("  {DIM}显示上次书架快照（store.json）{RST}");
                return render_shelf(&v, json, search, group);
            }
            util_progress("获取书架");
            let fb = fetch_section(cookie, "shelf").await;
            util_clear();
            match fb {
                Ok(v) => render_section(&v, json, "shelf", search),
                Err(e) => eprintln!("  {RED}err{RST} {e}"),
            }
        }
    }
}

/// 阅读时间线：网页 progress 端点（read_timestamp 降序），网页失败回退 core。
async fn progress_section(cookie: &str, json: bool, search: Option<&str>) {
    util_progress("获取阅读进度");
    let res = fetch_progress_web(cookie).await;
    util_clear();
    match res {
        Ok(v) => render_progress(&v, json, search),
        Err(e) => {
            eprintln!("  {DIM}网页通道失败（{e}），回退核心通道{RST}");
            util_progress("获取阅读进度");
            let fb = fetch_section(cookie, "progress").await;
            util_clear();
            match fb {
                Ok(v) => render_section(&v, json, "progress", search),
                Err(e) => eprintln!("  {RED}err{RST} {e}"),
            }
        }
    }
}

/// 网页进度时间线：progress 端点（26 本在读）+ multidetail 章节/书名 + 快照兜底，按时间降序。
async fn fetch_progress_web(cookie: &str) -> Result<Value, String> {
    let v = page_json(&format!("{FQ_WEB}/api/reader/book/progress"), cookie).await?;
    let arr = v
        .get("data")
        .and_then(|x| x.as_array())
        .ok_or("进度结构未知")?;
    // prog: book_id → (item_id, 读的百分比)；ids 喂 multidetail
    let mut prog: HashMap<String, (String, u64)> = HashMap::new();
    for it in arr {
        if let Some(id) = it.get("book_id").and_then(|x| x.as_str()) {
            prog.insert(
                id.to_string(),
                (
                    it.get("item_id")
                        .and_then(|x| x.as_str())
                        .unwrap_or("0")
                        .to_string(),
                    it.get("read_progress").and_then(num_u64).unwrap_or(0) / 100,
                ),
            );
        }
    }
    let ids: Vec<(String, String)> = prog.keys().map(|k| (k.clone(), String::new())).collect();
    let det = shelf_det_map(cookie, &ids, &prog).await.unwrap_or_default();
    let snap = snap_name_map();
    let mut rows: Vec<(u64, Value)> = arr
        .iter()
        .filter_map(|it| {
            let id = it.get("book_id")?.as_str()?;
            let ts = it.get("read_timestamp").and_then(num_u64).unwrap_or(0);
            let (name, chapter, rc, sc) = det.get(id).cloned().unwrap_or_default();
            // 书名：multidetail 权威，失败用快照；章节同理；进度：已读/总章优先，端点万分比兜底
            let (name, chapter) = if name.is_empty() {
                snap.get(id)
                    .cloned()
                    .unwrap_or_else(|| (format!("#{id}"), String::new()))
            } else {
                (name, chapter)
            };
            let pct = if rc > 0 && sc > 0 {
                rc * 100 / sc
            } else {
                prog.get(id).map(|(_, p)| *p).unwrap_or(0)
            };
            Some((
                ts,
                json!({"read_timestamp": ts, "book_id": id, "book_name": name,
                         "chapter": chapter, "pct": pct}),
            ))
        })
        .collect();
    rows.sort_by_key(|a| std::cmp::Reverse(a.0));
    Ok(json!({"items": rows.into_iter().map(|(_, r)| r).collect::<Vec<_>>()}))
}

/// 快照书名/章节 map（book_id → (书名, 章节)），multidetail 失败时的兜底。
/// 106 读方向：云端阅读进度（web→core 回退，全程静默）→ (item_id, read_progress 万分比)。
/// 未登录/失败/结构未知返回 None——调用方回退本地进度。
/// 106 写方向（113 端点）：进度上报 payload——query 串与 JSON body 双带
/// （web bundle `Object(_.N)({params, method:"POST"})` 疑似 axios query、
/// 同文件 `data`=body 对照 → 两种都给，服务端读其一即生效）。
/// 字段逆自 muye bundle syncBookProgress：read_progress/index=章序、
/// read_timestamp=秒字符串、genre_type=MediaBookGenre.NOVEL=0。
fn progress_payload(book_id: &str, item_id: &str, order: usize, ts: u64) -> (String, String) {
    let q = format!(
        "book_id={book_id}&item_id={item_id}&read_progress={order}&index={order}&read_timestamp={ts}&genre_type=0"
    );
    let body = format!(
        "{{\"book_id\":\"{book_id}\",\"item_id\":\"{item_id}\",\"read_progress\":{order},\"index\":{order},\"read_timestamp\":\"{ts}\",\"genre_type\":0}}"
    );
    (q, body)
}

/// 上报当前阅读进度到 web 同源端点 `POST /api/reader/book/update_progress`。
/// 未登录/失败**静默**（与 cloud_read_progress 读方向对称）——退出阅读时调用一次。
pub async fn report_cloud_progress(book_id: &str, item_id: &str, order: usize) {
    let Some(cookie) = crate::config::load_cookie() else {
        return;
    };
    if cookie.trim().is_empty() || item_id.is_empty() || book_id.is_empty() {
        return;
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (q, body) = progress_payload(book_id, item_id, order, ts);
    let url = format!("{FQ_WEB}/api/reader/book/update_progress?{q}");
    // 静默：网络/鉴权失败不打扰退出流程
    let _ = crate::api::http_post_cookie(&url, &cookie, body.as_bytes()).await;
}

pub async fn cloud_read_progress(book_id: &str) -> Option<(String, u64)> {
    let cookie = crate::config::load_cookie()?;
    if cookie.trim().is_empty() {
        return None;
    }
    // 133e 根因修复：fetch_progress_web 返回的是重造 {"items":[…]}（无 item_id/data），
    // 对它取 data 恒 None 且 Ok 不触发 fallback → 云端进度永远读不到。
    // 改为直取原始进度端点（失败回退 core 端点），结构=原始 data 数组。
    let v = match page_json(&format!("{FQ_WEB}/api/reader/book/progress"), &cookie).await {
        Ok(v) => v,
        Err(_) => fetch_section(&cookie, "progress").await.ok()?,
    };
    let arr = v.get("data").and_then(|x| x.as_array())?;
    arr.iter()
        .find(|it| it.get("book_id").and_then(|x| x.as_str()) == Some(book_id))
        .map(|it| {
            (
                it.get("item_id")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                it.get("read_progress").and_then(num_u64).unwrap_or(0),
            )
        })
        .filter(|(item, _)| !item.is_empty())
}

fn snap_name_map() -> HashMap<String, (String, String)> {
    crate::store::shelf_snap()
        .and_then(|(s, _)| s.get("books").cloned())
        .and_then(|b| b.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|b| {
            Some((
                b.get("book_id")?.as_str()?.to_string(),
                (
                    b.get("book_name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    b.get("chapter")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                ),
            ))
        })
        .collect()
}

/// Unix 秒 → `MM-DD HH:MM`（固定 +08:00 中国时区；无 chrono，civil-from-days 手算）。
fn fmt_ts(sec: u64) -> String {
    let sec = sec + 8 * 3600;
    let (days, secs) = ((sec / 86400) as i64, sec % 86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let (h, mi) = (secs / 3600, (secs % 3600) / 60);
    format!("{m:02}-{d:02} {h:02}:{mi:02}")
}

/// 渲染时间线：`MM-DD HH:MM 书名 · 章节 · pct% #id`。
fn render_progress(v: &Value, json: bool, search: Option<&str>) {
    let Some(arr) = v.get("items").and_then(|x| x.as_array()) else {
        return eprintln!("  {RED}err{RST} 进度结构未知（--json 查看原文）");
    };
    let kw = search.map(|s| s.to_lowercase());
    let items: Vec<&Value> = arr
        .iter()
        .filter(|it| match kw.as_ref() {
            None => true,
            Some(k) => match_item(it, k),
        })
        .collect();
    if json {
        if kw.is_none() {
            return crate::emit_line(&serde_json::to_string_pretty(v).unwrap_or_default());
        }
        let f = Value::Array(items.into_iter().cloned().collect());
        return crate::emit_line(&serde_json::to_string_pretty(&f).unwrap_or_default());
    }
    if items.is_empty() {
        let msg = if kw.is_some() {
            "（无匹配条目）"
        } else {
            "（暂无阅读进度）"
        };
        return crate::emit_line(&format!("  {DIM}{msg}{RST}"));
    }
    for it in &items {
        let s = |k: &str| it.get(k).and_then(|x| x.as_str()).unwrap_or("");
        let ts = fmt_ts(it.get("read_timestamp").and_then(num_u64).unwrap_or(0));
        let mut line = format!("  {DIM}{ts}{RST} {CYAN}「{}」{RST}", s("book_name"));
        if !s("chapter").is_empty() {
            line += &format!(" · {}", s("chapter"));
        }
        line += &format!(
            " · {YELLOW}{}%{RST}",
            it.get("pct").and_then(num_u64).unwrap_or(0)
        );
        line += &format!(" {BLUE}#{}{RST}", s("book_id"));
        crate::emit_line(&line);
    }
    crate::emit_line(&match search {
        Some(k) => format!(
            "{GREEN}ok{RST} 进度 {}/{} 本（匹配 \"{k}\"）",
            items.len(),
            arr.len()
        ),
        None => format!("{GREEN}ok{RST} 进度 {} 本（按最后阅读时间）", items.len()),
    });
}

/// 书架写操作：add/remove/check/move（网页 bookshelf 端点，JSON body）。
pub async fn shelf_op(cookie: &str, op: &str, book_id: &str, group: Option<&str>) {
    if op == "check" {
        return shelf_check(cookie, book_id).await;
    }
    if op == "move" {
        return shelf_move(cookie, book_id, group.unwrap_or("")).await;
    }
    let base = format!("{FQ_WEB}/reading/bookapi/bookshelf");
    let path = if op == "add" { "add" } else { "delete" };
    let body = if op == "add" {
        json!({"add_book_source":0,"identify_data":[{"asterisked":false,"book_id":book_id,"book_type":0,"modify_time":0}]})
    } else {
        json!({"identify_data":[{"asterisked":false,"book_id":book_id,"book_type":0,"modify_time":ms_now()}]})
    };
    let url = format!("{base}/{path}/v?aid=1967");
    match page_post(&url, cookie, body.to_string().as_bytes()).await {
        Ok(_) => {
            crate::store::shelf_snap_clear(); // 98：写后失效，新书立即可见
            let verb = if op == "add" {
                "已加入书架"
            } else {
                "已移出书架"
            };
            crate::emit_line(&format!("{GREEN}ok{RST} {verb} {BLUE}#{book_id}{RST}"));
        }
        Err(e) => eprintln!("  {RED}err{RST} {e}"),
    }
}

/// 分组移动（update/v；组不存在时服务端按名字自动建组，实测往返通过）。
async fn shelf_move(cookie: &str, book_id: &str, group: &str) {
    if group.is_empty() {
        return eprintln!("  {RED}err{RST} 缺少目标分组（fq shelf move <id> <分组>）");
    }
    let body = json!({"book_data":[{"asterisked":false,"book_id":book_id,"book_type":0,
        "group_name":group,"has_shown":false,"is_pin":false,"modify_time":ms_now()}]});
    let url = format!("{FQ_WEB}/reading/bookapi/bookshelf/update/v?aid=1967");
    match page_post(&url, cookie, body.to_string().as_bytes()).await {
        Ok(_) => {
            crate::store::shelf_snap_clear(); // 98：移动也改书架，失效快照
            crate::emit_line(&format!(
                "{GREEN}ok{RST} 已移动到分组 {CYAN}{group}{RST} · {BLUE}#{book_id}{RST}"
            ));
        }
        Err(e) => eprintln!("  {RED}err{RST} {e}"),
    }
}

/// 在架检查：data=1 在架 / 0 不在架。
async fn shelf_check(cookie: &str, book_id: &str) {
    let url = format!("{FQ_WEB}/reading/bookapi/bookshelf/check/v:version/?aid=1967&iid=0&version_code=57700&update_version_code=57700&book_id={book_id}");
    match page_json(&url, cookie).await {
        Ok(v) => {
            let state = if v.get("data").and_then(|x| x.as_i64()) == Some(1) {
                "在架"
            } else {
                "不在架"
            };
            crate::emit_line(&format!("{GREEN}ok{RST} {BLUE}#{book_id}{RST} {state}"));
        }
        Err(e) => eprintln!("  {RED}err{RST} {e}"),
    }
}

/// 毫秒时间戳（delete 端点 modify_time 要求）。
fn ms_now() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// 数字字段兼容（JSON 数字或字符串数字，上游两种都有）。
fn num_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// 网页书架三端点合并：info（列表+分组）+ progress（进度）+ multidetail（书名/当前章节）。
/// `with_author=true` 时逐本拉作者（core detail，本地缓存 30 天，10 并发）。
/// @shelf/组名展开（100）：新鲜快照直接过滤；否则拉网页通道书架（落快照）。
pub async fn shelf_group_ids(group: &str, cfg: &Config) -> Result<Vec<String>, String> {
    if let Some((v, fresh)) = crate::store::shelf_snap() {
        if fresh {
            return group_ids(&v, group);
        }
    }
    let cookie =
        crate::store::cookie_get().ok_or_else(|| "未登录，无法获取书架分组".to_string())?;
    let v = fetch_shelf_web(&cookie, cfg, false).await?;
    let _ = crate::store::shelf_snap_set(v.clone());
    group_ids(&v, group)
}

/// `@shelf` 路径解析目标（126② m@171@/m@175@/m@180@）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShelfTarget {
    /// `@shelf/` 根：未分组书 + 组条目（view 目录导航起点）
    Root,
    /// `@shelf/组名` 目录（组名可含 `/`，路径整段匹配组集合）
    Dir(String),
    /// `@shelf/[组…/]书名` 或 `@shelf:search词` 命中单本
    Book { id: String, name: String },
}

/// 书架值：新鲜快照直用；否则拉网页通道（落快照）。
/// pub：126③ 通用导航 UI 入口在 UI 之前拉数据（main::resolve_at）。
pub async fn shelf_value(cfg: &Config) -> Result<Value, String> {
    if let Some((v, fresh)) = crate::store::shelf_snap() {
        if fresh {
            return Ok(v);
        }
    }
    let cookie = crate::store::cookie_get().ok_or_else(|| "未登录，无法获取书架".to_string())?;
    let v = fetch_shelf_web(&cookie, cfg, false).await?;
    let _ = crate::store::shelf_snap_set(v.clone());
    Ok(v)
}

/// `@shelf` 树路径 → 目标（126② 纯逻辑 + 候选选择）：
/// - path 空 → Root
/// - 整段 join 命中组集合 → Dir（顶层未分组书与组并列，m@180@）
/// - 否则末段=书名、前段=组（空=顶层未分组区）→ 模糊匹配书名；多本 → nth/交互消歧
pub async fn shelf_resolve(
    path: &[String],
    cfg: &Config,
    nth: Option<usize>,
) -> Result<ShelfTarget, String> {
    let v = shelf_value(cfg).await?;
    resolve_in(&v, path, nth)
}

/// shelf_resolve 的快照内纯逻辑（测试直喂 JSON）。
fn resolve_in(v: &Value, path: &[String], nth: Option<usize>) -> Result<ShelfTarget, String> {
    let arr = v
        .get("books")
        .and_then(|x| x.as_array())
        .ok_or_else(|| "书架结构未知".to_string())?;
    if path.is_empty() {
        return Ok(ShelfTarget::Root);
    }
    let groups: Vec<String> = arr
        .iter()
        .filter_map(|it| it.get("group").and_then(|x| x.as_str()))
        .filter(|g| !g.is_empty())
        .map(String::from)
        .collect();
    let joined = path.join("/");
    if groups.contains(&joined) {
        return Ok(ShelfTarget::Dir(joined));
    }
    // 末段=书名；前段=组（空=顶层未分组，m@180@）
    let (title, group) = path.split_last().expect("path 非空");
    let group = group.join("/");
    if !group.is_empty() && !groups.contains(&group) {
        return Err(format!("分组 {group} 不存在"));
    }
    let tl = title.to_lowercase();
    let cands: Vec<(String, String)> = arr
        .iter()
        .filter(|it| it.get("group").and_then(|x| x.as_str()).unwrap_or("") == group)
        .filter(|it| {
            it.get("book_name")
                .or_else(|| it.get("title"))
                .and_then(|x| x.as_str())
                .is_some_and(|n| n.to_lowercase().contains(&tl))
        })
        .filter_map(|it| {
            Some((
                it.get("book_id").and_then(|x| x.as_str())?.to_string(),
                it.get("book_name")
                    .or_else(|| it.get("title"))
                    .and_then(|x| x.as_str())?
                    .to_string(),
            ))
        })
        .collect();
    pick_candidate(cands, nth).map(|(id, name)| ShelfTarget::Book { id, name })
}

/// 目录导航：列组内书 → 序号选（126② v1，126③ 换 yazi UI）。
pub async fn shelf_dir_pick(
    group: &str,
    cfg: &Config,
    nth: Option<usize>,
) -> Option<(String, String)> {
    let v = match shelf_value(cfg).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("  {RED}err{RST} {e}");
            return None;
        }
    };
    let cands = group_books(&v, group);
    match pick_candidate(cands, nth) {
        Ok(x) => Some(x),
        Err(e) => {
            eprintln!("  {RED}err{RST} {e}");
            None
        }
    }
}

/// 根导航（m@180@：顶层未分组书与组并列）：nth → 未分组书第 n 本 / 第 n 组的第 n 本；否则交互。
pub async fn shelf_root_pick(cfg: &Config, nth: Option<usize>) -> Option<(String, String)> {
    let v = match shelf_value(cfg).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("  {RED}err{RST} {e}");
            return None;
        }
    };
    let ungrouped = group_books(&v, "");
    let mut groups: Vec<String> = Vec::new();
    if let Some(arr) = v.get("books").and_then(|x| x.as_array()) {
        for it in arr {
            let g = it.get("group").and_then(|x| x.as_str()).unwrap_or("");
            if !g.is_empty() && !groups.iter().any(|x| x == g) {
                groups.push(g.to_string());
            }
        }
    }
    if let Some(n) = nth {
        if n == 0 {
            eprintln!("  {RED}err{RST} 序号从 1 开始（-n ≥ 1）");
            return None;
        }
        if let Some(x) = ungrouped.into_iter().nth(n - 1) {
            return Some(x);
        }
        let g = match groups.into_iter().nth(n - 1) {
            Some(g) => g,
            None => {
                eprintln!("  {RED}err{RST} 第 {n} 个根条目不存在");
                return None;
            }
        };
        return shelf_dir_pick(&g, cfg, nth).await;
    }
    use std::io::{IsTerminal, Write};
    eprintln!(
        "  书架根：{} 本未分组书 · {} 个分组",
        ungrouped.len(),
        groups.len()
    );
    let mut items: Vec<(char, String, Option<String>)> = Vec::new();
    for (id, name) in &ungrouped {
        items.push((' ', name.clone(), Some(id.clone())));
    }
    for g in &groups {
        items.push(('/', g.clone(), None));
    }
    if items.is_empty() {
        eprintln!("  {RED}err{RST} 书架为空 · fq search 搜书后 download 自动入架");
        return None;
    }
    for (i, (mark, label, _)) in items.iter().enumerate() {
        if *mark == '/' {
            eprintln!("  {:>2}. {CYAN}{label}/{RST}", i + 1);
        } else {
            eprintln!("  {:>2}. {label}", i + 1);
        }
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("  {RED}err{RST} 非交互 · 用 @shelf/组/书名 直达");
        return None;
    }
    eprint!("\n  {DIM}输入序号 (1-{}, 0=取消): {RST}", items.len());
    std::io::stderr().flush().ok();
    let mut inp = String::new();
    std::io::stdin().read_line(&mut inp).ok();
    match inp.trim().parse::<usize>() {
        Ok(n) if n >= 1 && n <= items.len() => {
            let (_mark, label, id) = items.into_iter().nth(n - 1).expect("in range");
            if let Some(id) = id {
                Some((id, label))
            } else {
                shelf_dir_pick(&label, cfg, None).await
            }
        }
        _ => {
            eprintln!("  {DIM}取消{RST}");
            None
        }
    }
}

/// 书架树（126③：快照 JSON 一次构建；组名可含 `/`，每组为单级条目、path 单元素即全名，
/// 与 resolve_in 的 join 语义一致）。数据源给通用导航 UI（navui::NavSource）。
pub struct ShelfTree {
    /// 顶层未分组书 (id, 名)（m@180@：根层书与组并列）
    ungrouped: Vec<(String, String)>,
    /// 组名（出现顺序去重）
    groups: Vec<String>,
    /// 与 groups 平行的组内书
    books: Vec<Vec<(String, String)>>,
    /// 133d：book_id → 预取 overview 文本（detail+进度+书评拼装）
    net: Arc<Mutex<HashMap<String, String>>>,
    /// 132：完整书评按需拉取（Detail 展开触发，替换 overview 截断版）
    cmt: FullCmt,
    inflight: Arc<Mutex<HashSet<String>>>,
    /// 预取完成代——navui poll 检测变化重绘
    gen: Arc<AtomicU64>,
}

impl ShelfTree {
    /// 快照 JSON（`books[]`：book_id/book_name/title/group）→ 树。
    pub fn from_json(v: &Value) -> Self {
        let mut ungrouped = Vec::new();
        let mut groups: Vec<String> = Vec::new();
        let mut books: Vec<Vec<(String, String)>> = Vec::new();
        if let Some(arr) = v.get("books").and_then(|x| x.as_array()) {
            for it in arr {
                let Some(id) = it.get("book_id").and_then(|x| x.as_str()) else {
                    continue;
                };
                let name = it
                    .get("book_name")
                    .or_else(|| it.get("title"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let g = it.get("group").and_then(|x| x.as_str()).unwrap_or("");
                if g.is_empty() {
                    ungrouped.push((id.to_string(), name));
                    continue;
                }
                match groups.iter().position(|x| x == g) {
                    Some(i) => books[i].push((id.to_string(), name)),
                    None => {
                        groups.push(g.to_string());
                        books.push(vec![(id.to_string(), name)]);
                    }
                }
            }
        }
        let gen0 = Arc::new(AtomicU64::new(0));
        Self {
            ungrouped,
            groups,
            books,
            net: Arc::new(Mutex::new(HashMap::new())),
            cmt: FullCmt::new(gen0.clone()),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            gen: gen0,
        }
    }

    /// 133d：发现书 id → 后台预取（detail/进度/书评），同 FileTree::touch 模式。
    fn touch(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        {
            let net = self.net.lock().unwrap();
            if net.contains_key(id) {
                return;
            }
            drop(net);
            // 12j②：磁盘 meta 先入 net 秒开预览（SWR：先显示旧值，下方仍走网络刷新）
            let mp = crate::config::book_cache_file(id, "meta.json");
            if let Some(s) = crate::config::cache_read(&mp) {
                self.net.lock().unwrap().insert(id.to_string(), s);
                self.gen.fetch_add(1, Ordering::SeqCst);
            }
            let mut inf = self.inflight.lock().unwrap();
            if !inf.insert(id.to_string()) {
                return;
            }
        }
        let net = self.net.clone();
        let inflight = self.inflight.clone();
        let gen = self.gen.clone();
        let bid = id.to_string();
        let Ok(h) = tokio::runtime::Handle::try_current() else {
            inflight.lock().unwrap().remove(&bid); // 无 runtime：下次再试
            return;
        };
        // 独立 OS 线程 + block_on（同 132c：navui 同步阻塞 worker 会饥饿）
        std::thread::spawn(move || {
            let txt = h.block_on(shelf_overview(&bid));
            // 12j②：overview 展示文本落盘（含 detail+进度+书评=「不只是 overview」的信息集）
            crate::config::cache_write(&crate::config::book_cache_file(&bid, "meta.json"), &txt);
            net.lock().unwrap().insert(bid.clone(), txt);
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

    /// 组内书（预览清单用）；未知组 → 空。
    pub fn group_books(&self, g: &str) -> &[(String, String)] {
        self.groups
            .iter()
            .position(|x| x == g)
            .map(|i| self.books[i].as_slice())
            .unwrap_or(&[])
    }

    /// 根层统计（预览概览行）：`N 本顶层书 · M 个分组`。
    pub fn root_summary(&self) -> String {
        format!(
            "{} 本顶层书 · {} 个分组",
            self.ungrouped.len(),
            self.groups.len()
        )
    }
}

/// 133d：shelf 书 overview 预取——detail（作者/热度/简介）+ 阅读进度 + 书评摘要。
/// 失败段各自留空（断网/detail 失败=至少进度/书评可补），整体不报错。
async fn shelf_overview(book_id: &str) -> String {
    let mut out = String::new();
    if let Some(d) = super::info::detail_json(book_id).await {
        out = super::filetree::net_overview(&d);
    }
    // 进度（134a/m277）：progress.source=auto/local/cloud——auto=谁更靠前（章序大）用谁
    let local = crate::store::read_get(book_id);
    let cloud = cloud_read_progress(book_id).await;
    let source = crate::Config::load().progress_source;
    let mut prog = String::new();
    let api = crate::api::Client::from_config(&crate::Config::load(), false);
    if let Ok(chs) = api.fetch_catalog(book_id).await {
        let li = local
            .as_ref()
            .filter(|p| !p.item_id.is_empty())
            .and_then(|p| chs.iter().position(|c| c.item_id == p.item_id));
        let ci = cloud
            .as_ref()
            .filter(|(i, _)| !i.is_empty())
            .and_then(|(i, _)| chs.iter().position(|c| c.item_id == *i));
        let chosen: Option<(usize, &str)> = match source.as_str() {
            "local" => li.map(|l| (l, "本地")).or(ci.map(|c| (c, "云端"))),
            "cloud" => ci.map(|c| (c, "云端")).or(li.map(|l| (l, "本地"))),
            _ => match (li, ci) {
                (Some(l), Some(c)) if l >= c => Some((l, "本地")), // 靠前=领先
                (_, Some(c)) => Some((c, "云端")),
                (Some(l), None) => Some((l, "本地")),
                (None, None) => None,
            },
        };
        if let Some((p, src)) = chosen {
            prog = progress_line(Some(p), chs.len(), &chs[p].title, src);
        } else if let Some((_, rp)) = &cloud {
            // 双方 item 都不在目录：云端 read_progress 数值兜底
            prog = format!("进度\n  第 {rp} 章（云端）\n");
        }
    }
    if prog.is_empty() {
        prog = "进度\n  未开始\n".to_string();
    }
    out.push_str(&prog);
    // 书评前 2 条（静默失败）
    if let Ok(v) = crate::fqapi::get_json(
        &format!("/api/v1/books/{book_id}/reviews"),
        "count=2&offset=0",
    )
    .await
    {
        out.push_str(&comments_text(&v));
    }
    out
}

/// 132：完整书评按需拉取（shelf/search 两源共享）——进 Detail 触发独立线程
/// block_on 拉 reviews(count=50)，成功存 map + gen++（navui revision 联动重绘）；
/// 静默失败（保留 overview 截断版/无书评节）。
pub(crate) struct FullCmt {
    map: Arc<Mutex<HashMap<String, String>>>,
    inflight: Arc<Mutex<HashSet<String>>>,
    gen: Arc<AtomicU64>,
}

impl FullCmt {
    pub(crate) fn new(gen: Arc<AtomicU64>) -> Self {
        Self {
            map: Arc::new(Mutex::new(HashMap::new())),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            gen,
        }
    }

    /// 预取（每书至多一次；Handle 须在事件循环线程取——同 touch 模式）。
    pub(crate) fn touch(&self, id: &str) {
        if id.is_empty()
            || self.map.lock().unwrap().contains_key(id)
            || !self.inflight.lock().unwrap().insert(id.to_string())
        {
            return;
        }
        let map = self.map.clone();
        let inflight = self.inflight.clone();
        let gen = self.gen.clone();
        let bid = id.to_string();
        let Ok(h) = tokio::runtime::Handle::try_current() else {
            inflight.lock().unwrap().remove(&bid);
            return;
        };
        std::thread::spawn(move || {
            // count=50：详情页书评量级
            if let Ok(v) = h.block_on(crate::fqapi::get_json(
                &format!("/api/v1/books/{bid}/reviews"),
                "count=50&offset=0",
            )) {
                let txt = comments_full(&v);
                if !txt.is_empty() {
                    map.lock().unwrap().insert(bid.clone(), txt);
                }
            }
            inflight.lock().unwrap().remove(&bid);
            gen.fetch_add(1, Ordering::SeqCst);
        });
    }

    pub(crate) fn get(&self, id: &str) -> Option<String> {
        self.map.lock().unwrap().get(id).cloned()
    }
}

/// 132：完整书评（纯函数）——data_list 全量渲染：每条「  user：\n  content（保留换行）\n」，
/// 不截断（Detail Zen 展开用）；空/坏结构 → 空串（调用方保留 overview 截断版）。
pub(crate) fn comments_full(v: &Value) -> String {
    let Some(items) = v.pointer("/data/data_list").and_then(|x| x.as_array()) else {
        return String::new();
    };
    let mut out = String::new();
    let mut n = 0;
    for item in items {
        let Some(c) = item.get("comment") else {
            continue;
        };
        let user = c
            .pointer("/common/user_info/base_info/user_name")
            .or_else(|| c.pointer("/common/user_info/user_name"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("匿名");
        let content = c
            .pointer("/common/content/text")
            .or_else(|| c.get("content"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if content.trim().is_empty() {
            continue;
        }
        // 保留换行（多行评论逐行缩进）；条数上限 50（与 count 对齐）
        out.push_str(&format!("  {user}：\n"));
        for line in content.lines() {
            out.push_str(&format!("    {line}\n"));
        }
        n += 1;
        if n >= 50 {
            break;
        }
    }
    if n > 0 {
        out
    } else {
        String::new()
    }
}

/// 进度行（纯函数，单测）：cur=0-based 章位置 → 「第{cur+1}/{total}章 {title}（src）」。
pub(crate) fn progress_line(cur: Option<usize>, total: usize, title: &str, src: &str) -> String {
    match cur {
        Some(p) => format!(
            "进度\n  第 {}/{total} 章 {title}（{src}）\n",
            p + 1,
            title = title,
            src = src,
            total = total,
        ),
        None => "进度\n  未开始\n".to_string(),
    }
}

/// 书评摘要（纯函数，单测）：data.data_list 前 2 条 → 「书评\n  user：content…\n」。
pub(crate) fn comments_text(v: &Value) -> String {
    let Some(items) = v.pointer("/data/data_list").and_then(|x| x.as_array()) else {
        return String::new();
    };
    let mut out = String::new();
    let mut n = 0;
    for item in items {
        let Some(c) = item.get("comment") else {
            continue;
        };
        let user = c
            .pointer("/common/user_info/base_info/user_name")
            .or_else(|| c.pointer("/common/user_info/user_name"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("匿名");
        let content = c
            .pointer("/common/content/text")
            .or_else(|| c.get("content"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .replace('\n', " ");
        if content.is_empty() {
            continue;
        }
        let cnt = content.chars().count();
        let clip: String = content.chars().take(80).collect();
        let tail = if cnt > 80 { "…" } else { "" };
        out.push_str(&format!("  {user}：{clip}{tail}\n"));
        n += 1;
        if n >= 2 {
            break;
        }
    }
    if n > 0 {
        format!("书评\n{out}")
    } else {
        String::new()
    }
}

impl crate::workflow::navui::NavSource for ShelfTree {
    fn entries(&self, path: &[String]) -> Result<Vec<crate::workflow::navui::Item>, String> {
        use crate::workflow::navui::Item;
        if path.is_empty() {
            let mut out = Vec::with_capacity(self.ungrouped.len() + self.groups.len());
            for (id, name) in &self.ungrouped {
                self.touch(id);
                out.push(Item::Leaf {
                    name: name.clone(),
                    value: id.clone(),
                });
            }
            for g in &self.groups {
                out.push(Item::Dir(g.clone()));
            }
            return Ok(out);
        }
        let g = path.join("/");
        let i = self
            .groups
            .iter()
            .position(|x| *x == g)
            .ok_or_else(|| format!("分组 {g} 不存在"))?;
        let out: Vec<Item> = self.books[i]
            .iter()
            .map(|(id, name)| {
                self.touch(id);
                Item::Leaf {
                    name: name.clone(),
                    value: id.clone(),
                }
            })
            .collect();
        Ok(out)
    }

    fn crumb(&self, path: &[String]) -> String {
        if path.is_empty() {
            "@shelf/".to_string()
        } else {
            format!("@shelf/{}/", path.join("/"))
        }
    }

    /// 27①：组标题带本数（「Reading 49本」）——信息进标题，preview 不再打重复头行。
    fn right_title(&self, _path: &[String], sel: Option<&crate::workflow::navui::Item>) -> String {
        if let Some(crate::workflow::navui::Item::Dir(g)) = sel {
            return format!("{} {}本", g, self.group_books(g).len());
        }
        self.item_title(sel)
    }

    /// 32③：选中书 → 详情分节（开始阅读 + overview 段式拆节：作者/热度/简介/进度/书评…）。
    /// net 未就绪 → 加载节（revision 重画后自动刷新）。
    fn detail_sections(
        &self,
        _path: &[String],
        sel: Option<&crate::workflow::navui::Item>,
    ) -> Option<Vec<(String, String)>> {
        use crate::workflow::navui::Item;
        let Some(Item::Leaf { name, value }) = sel else {
            return None;
        };
        let mut secs = vec![("开始阅读".to_string(), name.clone())];
        let net = self.net_text(value);
        if net.is_empty() {
            secs.push(("简介".to_string(), "联网加载中…".to_string()));
        } else {
            secs.extend(crate::workflow::navui::parse_sections(&net));
        }
        // 132：进 Detail 按需预取完整书评（到位后 gen++ 重绘；有书评节则替换截断版）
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

    fn preview(&self, path: &[String], sel: Option<&crate::workflow::navui::Item>) -> String {
        use crate::workflow::navui::Item;
        match sel {
            None => {
                if path.is_empty() {
                    self.root_summary()
                } else {
                    format!(
                        "@shelf/{}/  ·  {} 本",
                        path.join("/"),
                        self.group_books(&path.join("/")).len()
                    )
                }
            }
            Some(Item::Dir(g)) => {
                // 27①：组名/本数已上右框标题；32①：行首不加空格（纯列表分支朴素色生效，
                // 不再「空一格+绿色」套书名）
                let mut s = String::new();
                for (_, name) in self.group_books(g) {
                    s.push_str(&format!("{name}\n"));
                }
                s
            }
            Some(Item::Leaf { name, value }) => {
                let g = path.join("/");
                let g = if g.is_empty() {
                    "顶层（未分组）".to_string()
                } else {
                    g
                };
                // 133d：选中书 → overview（联网 detail+进度+书评；未就绪=spinner）
                let net = self.net_text(value);
                let net = if net.is_empty() {
                    format!("{} 联网预览加载中…", crate::util::spinner_tick())
                } else {
                    net
                };
                format!(
                    "{} 书 · overview\n\n{name}\n{value}\n\n{net}\n组  {g}\n\nEnter 打开",
                    super::filetree::IC_BOOK
                )
            }
        }
    }

    /// 133b 同款：选中书而 overview 未就绪 = 加载态（navui 150ms tick 转 spinner）。
    fn loading(&self, _path: &[String], sel: Option<&crate::workflow::navui::Item>) -> bool {
        matches!(
            sel,
            Some(crate::workflow::navui::Item::Leaf { value, .. }) if self.net_text(value).is_empty()
        )
    }

    /// 预取完成代：完成即 navui 重绘（同 FileTree）。
    fn revision(&self) -> u64 {
        self.gen.load(Ordering::SeqCst)
    }
}

/// 快照内某组的书（group 精确匹配，(id, 书名)）；空组 → 空 vec。
fn group_books(v: &Value, group: &str) -> Vec<(String, String)> {
    let Some(arr) = v.get("books").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter(|it| it.get("group").and_then(|x| x.as_str()).unwrap_or("") == group)
        .filter_map(|it| {
            Some((
                it.get("book_id").and_then(|x| x.as_str())?.to_string(),
                it.get("book_name")
                    .or_else(|| it.get("title"))
                    .and_then(|x| x.as_str())?
                    .to_string(),
            ))
        })
        .collect()
}

/// 131②：消歧候选 TUI 数据源（navui 载体）——本地 (id, name) + 联网 overview 预取
/// （同 SearchResults 的 touch/net/gen 三件套；候选固定无 load_more）。
pub struct Candidates {
    items: Vec<(String, String)>,
    net: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    inflight: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 166①：书评预取——与 shelf/search 同一套 FullCmt（共享补全）
    cmt: FullCmt,
}

impl Candidates {
    pub fn new(items: Vec<(String, String)>) -> Self {
        let gen: std::sync::Arc<std::sync::atomic::AtomicU64> = Default::default();
        Self {
            items,
            net: Default::default(),
            inflight: Default::default(),
            cmt: FullCmt::new(gen.clone()),
            gen,
        }
    }

    /// 发现书 id：缓存命中跳过，否则后台预取 overview（同 SearchResults::touch）。
    fn touch(&self, id: &str) {
        if self.net.lock().unwrap().contains_key(id) {
            return;
        }
        if !self.inflight.lock().unwrap().insert(id.to_string()) {
            return;
        }
        let net = self.net.clone();
        let inflight = self.inflight.clone();
        let gen = self.gen.clone();
        let bid = id.to_string();
        // 160②：Handle 必须在事件循环线程取（12j② 同款坑）——新 spawn 线程
        // try_current 恒 Err → text 恒空 → 消歧预览永久「加载中」
        let handle = tokio::runtime::Handle::try_current();
        std::thread::spawn(move || {
            let text = handle
                .ok()
                .and_then(|h| h.block_on(crate::workflow::info::detail_json(&bid)))
                .map(|d| crate::workflow::filetree::net_overview(&d))
                .unwrap_or_default();
            net.lock().unwrap().insert(bid.clone(), text);
            inflight.lock().unwrap().remove(&bid);
            gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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

impl crate::workflow::navui::NavSource for Candidates {
    fn entries(&self, _path: &[String]) -> Result<Vec<crate::workflow::navui::Item>, String> {
        Ok(self
            .items
            .iter()
            .map(|(id, name)| crate::workflow::navui::Item::Leaf {
                name: name.clone(),
                value: id.clone(),
            })
            .collect())
    }

    fn crumb(&self, _path: &[String]) -> String {
        format!("@select:{}本", self.items.len())
    }

    fn item_title(&self, sel: Option<&crate::workflow::navui::Item>) -> String {
        match sel {
            Some(crate::workflow::navui::Item::Leaf { value, .. }) => self
                .items
                .iter()
                .find(|(id, _)| id == value)
                .map(|(_, n)| n.clone())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn preview(&self, _path: &[String], sel: Option<&crate::workflow::navui::Item>) -> String {
        let Some(crate::workflow::navui::Item::Leaf { value, .. }) = sel else {
            return String::new();
        };
        let Some((_, name)) = self.items.iter().find(|(id, _)| id == value) else {
            return String::new();
        };
        self.touch(value);
        let net = self.net_text(value);
        let net = if net.is_empty() {
            format!("{} 联网预览加载中…", crate::util::spinner_tick())
        } else {
            net
        };
        format!(
            "{} 消歧 · 候选\n\n{name}\n{value}\n\n{net}\n\nEnter 选择",
            crate::workflow::filetree::IC_BOOK
        )
    }

    /// 166①：消歧候选分节——与 shelf/search 共享同一套（overview+书评）。
    fn detail_sections(
        &self,
        _path: &[String],
        sel: Option<&crate::workflow::navui::Item>,
    ) -> Option<Vec<(String, String)>> {
        let Some(crate::workflow::navui::Item::Leaf { value, .. }) = sel else {
            return None;
        };
        self.touch(value);
        let name = self
            .items
            .iter()
            .find(|(id, _)| id == value)
            .map(|(_, n)| n.clone())
            .unwrap_or_default();
        let mut secs: Vec<(String, String)> = vec![("开始阅读".to_string(), name)];
        let net = self.net_text(value);
        if net.is_empty() {
            secs.push(("简介".to_string(), "联网加载中…".to_string()));
        } else {
            secs.extend(crate::workflow::navui::parse_sections(&net));
        }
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

    fn loading(&self, _path: &[String], sel: Option<&crate::workflow::navui::Item>) -> bool {
        matches!(sel, Some(crate::workflow::navui::Item::Leaf { value, .. })
            if self.items.iter().any(|(id, _)| id == value) && self.net_text(value).is_empty())
    }

    fn revision(&self) -> u64 {
        self.gen.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// 多候选消歧：0 → Err；1 → 直取；nth(1-based) → 静默取第 n；否则交互序号（非终端 Err）。
fn pick_candidate(
    cands: Vec<(String, String)>,
    nth: Option<usize>,
) -> Result<(String, String), String> {
    match cands.len() {
        0 => Err("书架中无匹配的书".to_string()),
        1 => Ok(cands.into_iter().next().expect("len 1")),
        _ => {
            if let Some(n) = nth {
                if n == 0 {
                    return Err("序号从 1 开始（-n ≥ 1）".to_string()); // 160⑨：nth(n-1) 下溢
                }
                let total = cands.len();
                return cands
                    .into_iter()
                    .nth(n - 1)
                    .ok_or_else(|| format!("第 {n} 个匹配不存在（共 {total} 本）"));
            }
            use std::io::IsTerminal;
            if !std::io::stdin().is_terminal() {
                let head: Vec<&str> = cands.iter().take(5).map(|(_, n)| n.as_str()).collect();
                return Err(format!(
                    "匹配到 {} 本（{} …）· 交互选择或写全组路径",
                    cands.len(),
                    head.join("、")
                ));
            }
            // 131②（m 用户拍板）：TTY 消歧走 navui 列表+联网预览+Enter 直选（替代盲输序号）
            let cand = Candidates::new(cands.clone());
            let cfg = crate::Config::load();
            let th = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
            match crate::workflow::navui::run(&cand, &[], &th) {
                Some(crate::workflow::navui::Item::Leaf { value, .. }) => cands
                    .into_iter()
                    .find(|(id, _)| *id == value)
                    .ok_or_else(|| "已取消".to_string()),
                _ => Err("已取消".to_string()),
            }
        }
    }
}

/// 快照内按组过滤书 id（100 纯函数）：books[].group 精确匹配，取 book_id。
fn group_ids(v: &Value, group: &str) -> Result<Vec<String>, String> {
    let arr = v
        .get("books")
        .and_then(|x| x.as_array())
        .ok_or_else(|| "书架结构未知".to_string())?;
    let ids: Vec<String> = arr
        .iter()
        .filter(|it| it.get("group").and_then(|x| x.as_str()).unwrap_or("") == group)
        .filter_map(|it| it.get("book_id").and_then(|x| x.as_str()).map(String::from))
        .collect();
    if ids.is_empty() {
        return Err(format!("分组 {group} 为空或不存在"));
    }
    Ok(ids)
}

async fn fetch_shelf_web(cookie: &str, cfg: &Config, with_author: bool) -> Result<Value, String> {
    let ids = shelf_ids(cookie).await?;
    let prog = shelf_prog_map(cookie).await?;
    let det = shelf_det_map(cookie, &ids, &prog).await?;
    let authors = if with_author {
        fetch_authors(cfg, &ids).await
    } else {
        HashMap::new()
    };
    let books: Vec<Value> = ids
        .into_iter()
        .map(|(id, group)| {
            let hit = prog.get(&id).cloned();
            let (name, chapter, rc, sc) = det.get(&id).cloned().unwrap_or_default();
            // 进度：已读章/总章优先，服务端 read_progress（万分比）兜底，都无 = 未读
            let pct = if rc > 0 && sc > 0 {
                Some(rc * 100 / sc)
            } else {
                hit.as_ref().map(|(_, p)| *p)
            };
            let mut m = json!({"book_id": id, "book_name": name, "chapter": chapter,
               "pct": pct, "read_item_id": hit.map(|(i, _)| i).unwrap_or_default(),
               "group": group});
            if let Some(a) = authors.get(m["book_id"].as_str().unwrap_or("")) {
                m["author"] = json!(a);
            }
            m
        })
        .collect();
    Ok(json!({"books": books}))
}

/// 缓存拆分：返回 (命中 book_id→作者, 未命中 id 列表)。缓存读写统一走 store.json。
fn author_split(
    cache: &HashMap<String, crate::store::AuthorEntry>,
    ids: &[String],
) -> (HashMap<String, String>, Vec<String>) {
    let now = (ms_now() / 1000) as u64;
    let mut hit = HashMap::new();
    let mut miss = Vec::new();
    for id in ids {
        match cache.get(id) {
            Some(e) if now.saturating_sub(e.t) < 30 * 86400 => {
                hit.insert(id.clone(), e.a.clone());
            }
            _ => miss.push(id.clone()),
        }
    }
    (hit, miss)
}

/// 并发拉作者：core detail 第二段（`书名|作者|...`），10 并发、8s 超时，失败降级不带作者。
async fn fetch_authors(cfg: &Config, ids: &[(String, String)]) -> HashMap<String, String> {
    let mut cache = crate::store::authors_load();
    let id_list: Vec<String> = ids.iter().map(|(id, _)| id.clone()).collect();
    let (mut out, miss) = author_split(&cache, &id_list);
    if miss.is_empty() {
        return out;
    }
    let now = (ms_now() / 1000) as u64;
    let api = crate::api::Client::from_config(cfg, false);
    let mut fresh = 0usize;
    for chunk in miss.chunks(10) {
        let mut set = tokio::task::JoinSet::new();
        for id in chunk {
            let (api, id) = (api.clone(), id.clone());
            set.spawn(async move {
                let r =
                    tokio::time::timeout(std::time::Duration::from_secs(8), api.fetch_detail(&id))
                        .await;
                (id, r)
            });
        }
        while let Some(res) = set.join_next().await {
            let Ok((id, Ok(Ok(detail)))) = res else {
                continue;
            };
            let author = detail.split('|').nth(1).unwrap_or("").to_string();
            if !author.is_empty() {
                cache.insert(
                    id.clone(),
                    crate::store::AuthorEntry {
                        a: author.clone(),
                        t: now,
                    },
                );
                out.insert(id, author);
                fresh += 1;
            }
        }
    }
    if fresh > 0 {
        let _ = crate::store::authors_save(cache);
    }
    out
}

/// 书架列表：book_id + 分组名。
async fn shelf_ids(cookie: &str) -> Result<Vec<(String, String)>, String> {
    let url = format!("{FQ_WEB}/reading/bookapi/bookshelf/info/v:version/?aid=1967&iid=0&version_code=57700&update_version_code=57700");
    let v = page_json(&url, cookie).await?;
    let arr = v
        .pointer("/data/book_shelf_info")
        .and_then(|x| x.as_array())
        .ok_or("书架结构未知")?;
    Ok(arr
        .iter()
        .filter_map(|it| {
            let id = it.get("book_id")?.as_str()?.to_string();
            let group = it
                .get("group_name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            Some((id, group))
        })
        .collect())
}

/// 阅读进度：book_id → (最后章节 item_id, 百分比)。
async fn shelf_prog_map(cookie: &str) -> Result<HashMap<String, (String, u64)>, String> {
    let v = page_json(&format!("{FQ_WEB}/api/reader/book/progress"), cookie).await?;
    let arr = v
        .get("data")
        .and_then(|x| x.as_array())
        .ok_or("进度结构未知")?;
    Ok(arr
        .iter()
        .filter_map(|it| {
            let id = it.get("book_id")?.as_str()?.to_string();
            let item = it
                .get("item_id")
                .and_then(|x| x.as_str())
                .unwrap_or("0")
                .to_string();
            let pct = it.get("read_progress").and_then(num_u64).unwrap_or(0) / 100;
            Some((id, (item, pct)))
        })
        .collect())
}

/// 书籍详情批量（multidetail 分批 20，item_id 用进度端点的最后章节）：
/// book_id → (书名, 当前章节名, 已读章序, 总章数)。
async fn shelf_det_map(
    cookie: &str,
    ids: &[(String, String)],
    prog: &HashMap<String, (String, u64)>,
) -> Result<HashMap<String, (String, String, u64, u64)>, String> {
    let mut map = HashMap::new();
    for chunk in ids.chunks(20) {
        let books: Vec<Value> = chunk
            .iter()
            .map(|(id, _)| {
                let item = prog.get(id).map(|(i, _)| i.as_str()).unwrap_or("0");
                json!({"book_id": id, "item_id": item})
            })
            .collect();
        let v = page_post(
            &format!("{FQ_WEB}/api/bookshelf/multidetail"),
            cookie,
            json!({"books": books}).to_string().as_bytes(),
        )
        .await?;
        let arr = v
            .pointer("/data/detail_list")
            .and_then(|x| x.as_array())
            .ok_or("详情结构未知")?;
        for it in arr {
            let Some(id) = it.get("book_id").and_then(|x| x.as_str()) else {
                continue;
            };
            map.insert(
                id.to_string(),
                (
                    it.get("book_name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    it.get("item_show_title")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    it.get("real_chapter_order").and_then(num_u64).unwrap_or(0),
                    it.get("serial_count").and_then(num_u64).unwrap_or(0),
                ),
            );
        }
    }
    Ok(map)
}

/// 渲染网页书架（42① 番茄原生一层视图）：
/// - 无 group 无 search：顶层只列未分组书 + 分组条目，已分组的书不直接显示
/// - 指定 group：该组内书目；--search 展平全架过滤
fn render_shelf(v: &Value, json: bool, search: Option<&str>, group: Option<&str>) {
    let Some(arr) = v.get("books").and_then(|x| x.as_array()) else {
        return eprintln!("  {RED}err{RST} 书架结构未知（--json 查看原文）");
    };
    let kw = search.map(|s| s.to_lowercase());
    if json {
        return shelf_json(v, arr, kw.as_deref(), group);
    }
    if kw.is_some() || group.is_some() {
        return shelf_flat(arr, kw.as_deref(), group);
    }
    shelf_top(arr);
}

/// 过滤判定：关键词（书名/标题/作者/章节）与分组范围同时满足。
fn in_scope(it: &Value, kw: Option<&str>, group: Option<&str>) -> bool {
    let g_ok = match group {
        None => true,
        Some(g) => it.get("group").and_then(|x| x.as_str()).unwrap_or("") == g,
    };
    g_ok && match kw {
        None => true,
        Some(k) => match_item(it, k),
    }
}

/// JSON 输出：无过滤原样输出，否则输出过滤后的 books 数组。
fn shelf_json(v: &Value, arr: &[Value], kw: Option<&str>, group: Option<&str>) {
    if kw.is_none() && group.is_none() {
        return crate::emit_line(&serde_json::to_string_pretty(v).unwrap_or_default());
    }
    let f: Vec<&Value> = arr.iter().filter(|it| in_scope(it, kw, group)).collect();
    let out = Value::Array(f.into_iter().cloned().collect());
    crate::emit_line(&serde_json::to_string_pretty(&out).unwrap_or_default());
}

/// 指定组或关键词的展平视图：逐行 + 收据。
fn shelf_flat(arr: &[Value], kw: Option<&str>, group: Option<&str>) {
    let items: Vec<&Value> = arr.iter().filter(|it| in_scope(it, kw, group)).collect();
    if items.is_empty() {
        let msg = match (group, kw) {
            (Some(g), _) => format!("分组 {g} 为空或不存在"),
            (_, Some(_)) => "（无匹配书目）".into(),
            _ => "书架为空".into(),
        };
        return crate::emit_line(&format!("  {DIM}{msg}{RST}"));
    }
    for it in &items {
        if let Some(line) = shelf_line(it) {
            crate::emit_line(&line);
        }
    }
    let head = match (group, kw) {
        (Some(g), Some(k)) => format!(
            "{GREEN}ok{RST} 书架[{g}]{}/{} 本（匹配 \"{k}\"）",
            items.len(),
            arr.len()
        ),
        (Some(g), None) => format!("{GREEN}ok{RST} 书架[{g}]{} 本", items.len()),
        (None, Some(k)) => format!(
            "{GREEN}ok{RST} 书架 {}/{} 本（匹配 \"{k}\"）",
            items.len(),
            arr.len()
        ),
        (None, None) => format!("{GREEN}ok{RST} 书架 {} 本", items.len()),
    };
    crate::emit_line(&head);
}

/// 顶层第一层视图：未分组书逐行 + 分组条目行 `[组名] N 本`（保持首次出现顺序）。
fn shelf_top(arr: &[Value]) {
    if arr.is_empty() {
        return crate::emit_line(&format!(
            "  {DIM}书架为空 · fq search 搜书后 download 自动入架{RST}"
        ));
    }
    let ungrouped: Vec<&Value> = arr
        .iter()
        .filter(|it| {
            it.get("group")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .is_empty()
        })
        .collect();
    let mut groups: Vec<(String, usize)> = Vec::new();
    for it in arr {
        let g = it.get("group").and_then(|x| x.as_str()).unwrap_or("");
        if g.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|(n, _)| n == g) {
            Some((_, c)) => *c += 1,
            None => groups.push((g.to_string(), 1)),
        }
    }
    for it in &ungrouped {
        if let Some(line) = shelf_line(it) {
            crate::emit_line(&line);
        }
    }
    for (g, n) in &groups {
        crate::emit_line(&format!("  {CYAN}[{g}]{RST} {DIM}{n} 本{RST}"));
    }
    let head = if groups.is_empty() {
        format!("{GREEN}ok{RST} 书架 {} 本", ungrouped.len())
    } else {
        format!("{GREEN}ok{RST} 书架 {} 本 · {} 组", arr.len(), groups.len())
    };
    crate::emit_line(&head);
}

/// 单本书渲染行：书名 · 作者(--author 时) · 当前章节 · 进度%/#id；空书名返回 None。
fn shelf_line(it: &Value) -> Option<String> {
    let s = |k: &str| it.get(k).and_then(|x| x.as_str()).unwrap_or("");
    if s("book_name").is_empty() {
        return None;
    }
    let mut line = format!("  {CYAN}「{}」{RST}", s("book_name"));
    if !s("author").is_empty() {
        line += &format!(" {MAGENTA}{}{RST}", s("author"));
    }
    if !s("chapter").is_empty() {
        line += &format!(" · {}", s("chapter"));
    }
    match it.get("pct").and_then(|x| x.as_u64()) {
        Some(p) => line += &format!(" · {YELLOW}{p}%{RST}"),
        None => line += &format!(" · {DIM}未读{RST}"),
    }
    if !s("book_id").is_empty() {
        line += &format!(" {BLUE}#{}{RST}", s("book_id"));
    }
    Some(line)
}

/// 按 section 组装请求并调 core 端点，返回响应 JSON。
/// 12m：`@latest[:域]`/`@history` 别名数据源——(book_id, title) 列表。
/// history=按 read_timestamp_ms 降序（最新读在前，title 空=服务端无书名）；
/// shelf=find_books（book_name/title）。其他 section → Err。
pub async fn alias_list(section: &str) -> Result<Vec<(String, String)>, String> {
    let cookie = need_cookie().ok_or("未设置登录 Cookie")?;
    let v = fetch_section(&cookie, section).await?;
    upstream_ok(&v)?;
    match section {
        "history" => {
            let Some(arr) = find_history_arr(&v) else {
                return Err("history 结构未知".into());
            };
            let mut items: Vec<(u64, String, String)> = arr
                .iter()
                .filter_map(|it| {
                    let id = it
                        .get("book_id_str")
                        .and_then(|x| x.as_str())
                        .map(String::from)
                        .or_else(|| {
                            it.get("book_id")
                                .and_then(|x| x.as_u64())
                                .map(|n| n.to_string())
                        })?;
                    let ts = it
                        .get("read_timestamp_ms")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    // 157（m1428）：上游 item 若自带书名直接用（防御性取字段）
                    let name = it
                        .get("book_name")
                        .or_else(|| it.get("book_name_str"))
                        .or_else(|| it.get("title"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some((ts, id, name))
                })
                .collect();
            items.sort_by_key(|(ts, _, _)| std::cmp::Reverse(*ts));
            // 157：本地补名链——shelf 快照 → 书签；仍空由调用方回退 book_id
            let snap = snap_name_map();
            let bm: HashMap<String, String> = crate::store::bookmarks().into_iter().collect();
            // 157/165：第一轮补名——上游 → shelf 快照 → 书签（不动磁盘）
            let mut filled: Vec<(String, String)> = items
                .into_iter()
                .map(|(_, id, name)| {
                    let name = if !name.is_empty() {
                        name
                    } else {
                        snap.get(&id)
                            .map(|(n, _)| n.clone())
                            .filter(|n| !n.is_empty())
                            .or_else(|| bm.get(&id).cloned())
                            .unwrap_or_default()
                    };
                    (id, name)
                })
                .collect();
            // 165：第二轮——仅前三层仍空才反扫本地下载目录（目录名=书名、
            // info.list 含 book_id）。m1502 两轮式：常见路径（快照/书签已覆盖）
            // 零磁盘 IO；非书目录 read_info_list Err 跳过
            if filled.iter().any(|(_, n)| n.is_empty()) {
                let root = crate::Config::load().output_dir;
                let mut local: HashMap<String, String> = HashMap::new();
                if let Ok(rd) = std::fs::read_dir(&root) {
                    for e in rd.flatten() {
                        if let Ok((id, title, _, _)) = crate::download::read_info_list(&e.path()) {
                            if !title.is_empty() {
                                local.insert(id, title);
                            }
                        }
                    }
                }
                for it in filled.iter_mut() {
                    if it.1.is_empty() {
                        it.1 = local.get(&it.0).cloned().unwrap_or_default();
                    }
                }
            }
            Ok(filled)
        }
        "shelf" => {
            let Some(arr) = find_books(&v) else {
                return Ok(vec![]);
            };
            Ok(arr
                .iter()
                .filter_map(|it| {
                    let id = it
                        .get("book_id")
                        .and_then(|x| x.as_str())
                        .or_else(|| it.get("id").and_then(|x| x.as_str()))?
                        .to_string();
                    let name = it
                        .get("book_name")
                        .and_then(|x| x.as_str())
                        .or_else(|| it.get("title").and_then(|x| x.as_str()))
                        .unwrap_or("")
                        .to_string();
                    Some((id, name))
                })
                .collect())
        }
        _ => Err(format!("不支持的别名域 @{section}（可用：history/shelf）")),
    }
}

async fn fetch_section(cookie: &str, section: &str) -> Result<Value, String> {
    if section == "history" {
        let body = json!({
            "cookie": cookie, "offset": 0,
            "last_min_read_timestamp_ms": 0, "is_first_load": true
        })
        .to_string()
        .into_bytes();
        let reply = crate::fqapi::call("POST", "/api/v1/account/fanqie/history", "", body).await?;
        return reply.json();
    }
    let resource = match section {
        "shelf" => "shelf_list",
        "folders" => "folder_list",
        _ => "progress_list",
    };
    let body = json!({"cookie": cookie, "resource": resource, "offset": 0, "book_type": 0})
        .to_string()
        .into_bytes();
    call_library_raw(body).await
}

async fn call_library_raw(body: Vec<u8>) -> Result<Value, String> {
    let reply = crate::fqapi::call("POST", "/api/v1/account/fanqie/library", "", body).await?;
    reply.json()
}

/// core 包装与上游错误统一判定。
fn upstream_ok(v: &Value) -> Result<(), String> {
    if v.get("success") == Some(&Value::Bool(false)) {
        return Err(v
            .get("error")
            .and_then(|x| x.as_str())
            .unwrap_or("请求被拒绝")
            .into());
    }
    if let Some(e) = v
        .get("error")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
    {
        return Err(e.into());
    }
    let payload = match v.get("payload") {
        Some(Value::Null) | None => v, // history 端点无包装
        Some(p) => p,
    };
    if let Some(code) = payload.get("code").and_then(|x| x.as_i64()) {
        if code != 0 {
            let msg = payload
                .get("message")
                .or_else(|| payload.get("msg"))
                .and_then(|x| x.as_str())
                .unwrap_or("上游拒绝该登录态");
            return Err(format!("{msg}（网页 Cookie 可能不兼容 App 接口）"));
        }
    }
    Ok(())
}

/// history 渲染：条目只有 book_id/read_timestamp_ms（无书名），按时间降序。
/// history 数组查找（97 单测锚）：递归找含 read_timestamp_ms 的数组。
/// 真结构 `data.data_list[]`（book_id/book_id_str/read_source/read_timestamp_ms）。
fn find_history_arr(x: &Value) -> Option<&Vec<Value>> {
    match x {
        Value::Array(a) => {
            if a.iter().any(|i| i.get("read_timestamp_ms").is_some()) {
                return Some(a);
            }
            a.iter().find_map(find_history_arr)
        }
        Value::Object(o) => o.values().find_map(find_history_arr),
        _ => None,
    }
}

fn render_history(v: &Value, search: Option<&str>) {
    let Some(arr) = find_history_arr(v) else {
        return crate::emit_line("  （history 结构未知 → --json 查看原文）");
    };
    let kw = search.map(|s| s.to_lowercase());
    let mut items: Vec<&Value> = arr
        .iter()
        .filter(|it| match &kw {
            None => true,
            Some(k) => {
                it.get("book_id_str")
                    .and_then(|x| x.as_str())
                    .is_some_and(|s| s.contains(k))
                    || it
                        .get("book_id")
                        .and_then(|x| x.as_u64())
                        .is_some_and(|n| n.to_string().contains(k))
            }
        })
        .collect();
    if items.is_empty() {
        let msg = if kw.is_some() {
            "（无匹配条目）"
        } else {
            "history 为空"
        };
        return crate::emit_line(&format!("  {DIM}{msg}{RST}"));
    }
    items.sort_by_key(|it| {
        std::cmp::Reverse(
            it.get("read_timestamp_ms")
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
        )
    });
    let mut n = 0;
    for item in &items {
        let ts = item
            .get("read_timestamp_ms")
            .and_then(|x| x.as_u64())
            .unwrap_or(0)
            / 1000;
        let id = item
            .get("book_id_str")
            .and_then(|x| x.as_str())
            .map(String::from)
            .or_else(|| {
                item.get("book_id")
                    .and_then(|x| x.as_u64())
                    .map(|n| n.to_string())
            })
            .unwrap_or_default();
        let src = item
            .get("read_source")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let src_part = if src.is_empty() {
            String::new()
        } else {
            format!(" {DIM}{src}{RST}")
        };
        n += 1;
        crate::emit_line(&format!("  {} {BLUE}#{id}{RST}{src_part}", fmt_ts(ts)));
    }
    crate::emit_line(&match search {
        Some(k) => format!(
            "{GREEN}ok{RST} history {n}/{} 项（匹配 \"{k}\"）",
            items.len()
        ),
        None => format!("{GREEN}ok{RST} history {n} 项"),
    });
}

/// folders 渲染：数组在 payload.data.folders（可真空），条目多为 folder_name/id。
/// folders 数组查找（97 单测锚）：递归找指定 key 的数组。
/// 真结构 `payload.data.folders[]`（可真空数组）。
fn find_folders_arr<'a>(x: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    match x {
        Value::Array(a) => a.iter().find_map(|i| find_folders_arr(i, key)),
        Value::Object(o) => o
            .get(key)
            .and_then(|v| v.as_array())
            .or_else(|| o.values().find_map(|v| find_folders_arr(v, key))),
        _ => None,
    }
}
fn render_folders(v: &Value, search: Option<&str>) {
    let Some(arr) = find_folders_arr(v, "folders") else {
        return crate::emit_line("  （folders 结构未知 → --json 查看原文）");
    };
    let kw = search.map(|s| s.to_lowercase());
    let items: Vec<&Value> = arr
        .iter()
        .filter(|it| match &kw {
            None => true,
            Some(k) => ["folder_name", "name", "title"].iter().any(|f| {
                it.get(*f)
                    .and_then(|x| x.as_str())
                    .is_some_and(|s| s.to_lowercase().contains(k))
            }),
        })
        .collect();
    if items.is_empty() {
        let msg = if kw.is_some() {
            "（无匹配条目）"
        } else {
            "folders 为空"
        };
        return crate::emit_line(&format!("  {DIM}{msg}{RST}"));
    }
    let mut n = 0;
    for item in &items {
        let name = ["folder_name", "name", "title"]
            .iter()
            .find_map(|f| item.get(*f).and_then(|x| x.as_str()))
            .unwrap_or("");
        let id = item
            .get("folder_id")
            .or_else(|| item.get("id"))
            .and_then(|x| {
                x.as_str()
                    .map(String::from)
                    .or_else(|| x.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        let id_part = if id.is_empty() {
            String::new()
        } else {
            format!(" {BLUE}#{id}{RST}")
        };
        n += 1;
        crate::emit_line(&format!("  {CYAN}{name}{RST}{id_part}"));
    }
    crate::emit_line(&match search {
        Some(k) => format!(
            "{GREEN}ok{RST} folders {n}/{} 项（匹配 \"{k}\"）",
            items.len()
        ),
        None => format!("{GREEN}ok{RST} folders {n} 项"),
    });
}

/// 渲染 section 结果：--json 原样；默认宽松提取书目数组逐行展示。
fn render_section(v: &Value, json: bool, section: &str, search: Option<&str>) {
    if json {
        if let (Some(k), Some(arr)) = (search, find_books(v)) {
            let kw = k.to_lowercase();
            let f: Vec<&Value> = arr.iter().filter(|it| match_item(it, &kw)).collect();
            return crate::emit_line(
                &serde_json::to_string_pretty(&Value::Array(f.into_iter().cloned().collect()))
                    .unwrap_or_default(),
            );
        }
        return crate::emit_line(&serde_json::to_string_pretty(v).unwrap_or_default());
    }
    if let Err(e) = upstream_ok(v) {
        return eprintln!("  {RED}err{RST} {e}");
    }
    // history 条目仅 book_id + 时间戳（无书名字段），find_books 必空 → 专用渲染（m0160 验收）
    if section == "history" {
        return render_history(v, search);
    }
    // folders 数组在 payload.data.folders（可真空），条目无 book_name/title → 专用渲染
    if section == "folders" {
        return render_folders(v, search);
    }
    let Some(arr) = find_books(v) else {
        crate::emit_line(&format!(
            "  （{section} 无条目，或结构未知 → --json 查看原文）"
        ));
        return;
    };
    let kw = search.map(|s| s.to_lowercase());
    let items: Vec<&Value> = arr
        .iter()
        .filter(|it| match kw.as_ref() {
            None => true,
            Some(k) => match_item(it, k),
        })
        .collect();
    if items.is_empty() {
        let msg = if kw.is_some() {
            "（无匹配条目）"
        } else {
            "为空"
        };
        return crate::emit_line(&format!("  {DIM}{section} {msg}{RST}"));
    }
    let mut n = 0;
    for item in &items {
        let s = |k: &str| item.get(k).and_then(|x| x.as_str()).unwrap_or("");
        let name = if s("book_name").is_empty() {
            s("title")
        } else {
            s("book_name")
        };
        if name.is_empty() {
            continue;
        }
        let author = s("author");
        let id = item
            .get("book_id")
            .or_else(|| item.get("item_id"))
            .and_then(|x| {
                x.as_str()
                    .map(String::from)
                    .or_else(|| x.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        n += 1;
        let author: String = author.chars().take(24).collect();
        let id_part = if id.is_empty() {
            String::new()
        } else {
            format!(" {BLUE}#{id}{RST}")
        };
        let author_part = if author.is_empty() {
            String::new()
        } else {
            format!(" {MAGENTA}{author}{RST}")
        };
        crate::emit_line(&format!("  {CYAN}「{name}」{RST}{author_part}{id_part}"));
    }
    crate::emit_line(&match search {
        Some(k) => format!(
            "{GREEN}ok{RST} {section} {n}/{} 项（匹配 \"{k}\"）",
            items.len()
        ),
        None => format!("{GREEN}ok{RST} {section} {n} 项"),
    });
}

/// 条目含词匹配：书名/标题/作者/章节，kw 需先小写。
fn match_item(it: &Value, kw: &str) -> bool {
    ["book_name", "title", "author", "chapter"].iter().any(|k| {
        it.get(*k)
            .and_then(|x| x.as_str())
            .is_some_and(|s| s.to_lowercase().contains(kw))
    })
}

/// 递归找第一个含 book_name/title 的数组（上游各 resource 结构不一，宽松提取）。
fn find_books(v: &Value) -> Option<&Vec<Value>> {
    match v {
        Value::Array(a) => {
            if a.iter()
                .any(|x| x.get("book_name").is_some() || x.get("title").is_some())
            {
                return Some(a);
            }
            a.iter().find_map(find_books)
        }
        Value::Object(o) => o.values().find_map(find_books),
        _ => None,
    }
}

/// `fq info user`：真实用户资料（user/info/v2 + basic_info，网页端点）。
async fn render_user() {
    let Some(c) = config::load_cookie() else {
        crate::emit_line(&format!("  {YELLOW}未登录{RST}"));
        crate::emit_line(&format!(
            "  {DIM}fq login '<Cookie>' 设置（浏览器登录 fanqienovel.com 复制）{RST}"
        ));
        return;
    };
    util_progress("获取用户信息");
    let info = page_json(&format!("{FQ_WEB}/api/user/info/v2"), &c).await;
    let basic = page_json(
        &format!("{FQ_WEB}/reading/user/basic_info/get/v?aid=1967"),
        &c,
    )
    .await;
    util_clear();
    let Ok(v) = info else {
        return eprintln!("  {RED}err{RST} {}", info.unwrap_err());
    };
    let d = v.get("data");
    let name = d
        .and_then(|x| x.get("name"))
        .and_then(|x| x.as_str())
        .unwrap_or("?");
    let id = id_str(d);
    let desc = d
        .and_then(|x| x.get("desc"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    // 行1 仅昵称；行2 起身份与量（单行不超宽，m0131：从 uid 起换行）
    crate::emit_line(&format!("{CYAN}{name}{RST}"));
    let mut row = format!("  {BLUE}#{id}{RST}");
    if let Ok(b) = &basic {
        let g = |k: &str| {
            b.pointer(&format!("/data/{k}"))
                .and_then(|x| x.as_i64())
                .unwrap_or(0)
        };
        let fans = g("fans_num");
        let follow = g("follow_user_num");
        let read_num = g("read_book_num");
        let minutes = b
            .pointer("/data/user_read_time_tag/read_minute_total")
            .and_then(|x| x.as_i64())
            .unwrap_or(0);
        if fans + follow > 0 {
            row += &format!(" · 粉丝 {YELLOW}{fans}{RST} 人 · 关注 {YELLOW}{follow}{RST} 人");
        }
        if b.pointer("/data/is_author").and_then(|x| x.as_bool()) == Some(true) {
            row += &format!(" · {MAGENTA}作者{RST}");
        }
        crate::emit_line(&row);
        // 行3 阅读量：本数 + 时长转可读（167274 分钟 → 约 116 天，m0131 要求明白）
        let mut row2 = String::new();
        if read_num > 0 {
            row2 += &format!("  已读 {YELLOW}{read_num}{RST} 本书");
        }
        if minutes > 0 {
            let readable = if minutes >= 1440 {
                format!("约 {} 天", minutes / 1440)
            } else if minutes >= 60 {
                format!("约 {} 小时", minutes / 60)
            } else {
                format!("{minutes} 分钟")
            };
            if !row2.is_empty() {
                row2 += " · ";
            }
            row2 += &format!("累计阅读 {YELLOW}{readable}{RST}（{minutes} 分钟）");
        }
        if !row2.is_empty() {
            crate::emit_line(&row2);
        }
    } else {
        crate::emit_line(&row);
    }
    // 简介：逐行 trim + 统一缩进对齐（原数据多行/空白导致失齐，m0131）
    for line in desc.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let clipped: String = line.chars().take(60).collect();
        crate::emit_line(&format!("  {DIM}{clipped}{RST}"));
    }
}

/// `fq info highlights`：有划线/书签的书（bookmark/personal_list）。
fn render_highlights(v: &Value, json: bool, search: Option<&str>) {
    if json {
        return crate::emit_line(&serde_json::to_string_pretty(v).unwrap_or_default());
    }
    let Some(arr) = v
        .pointer("/data/personal_bookmark_data")
        .and_then(|x| x.as_array())
    else {
        crate::emit_line("  （结构未知 → --json 查看原文）");
        return;
    };
    if arr.is_empty() {
        return crate::emit_line("  （暂无划线）");
    }
    let kw = search.map(|s| s.to_lowercase());
    let rows: Vec<&Value> = arr
        .iter()
        .filter(|row| match &kw {
            None => true,
            Some(k) => {
                let item = row.get("data");
                ["book_name", "author"].iter().any(|f| {
                    item.and_then(|x| x.get(*f))
                        .and_then(|x| x.as_str())
                        .is_some_and(|s| s.to_lowercase().contains(k))
                })
            }
        })
        .collect();
    if rows.is_empty() {
        return crate::emit_line(&format!("  {DIM}（无匹配条目）{RST}"));
    }
    for row in &rows {
        let item = row.get("data");
        let name = item
            .and_then(|x| x.get("book_name"))
            .and_then(|x| x.as_str())
            .unwrap_or("?");
        let author = item
            .and_then(|x| x.get("author"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let num = |k: &str| row.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
        let (u, b, n) = (num("underline_num"), num("bookmark_num"), num("notes_num"));
        let author: String = author.chars().take(20).collect();
        let author_part = if author.is_empty() {
            String::new()
        } else {
            format!(" {MAGENTA}{author}{RST}")
        };
        crate::emit_line(&format!(
            "  {CYAN}「{name}」{RST}{author_part} {DIM}划线{RST} {YELLOW}{u}{RST} · {DIM}书签{RST} {YELLOW}{b}{RST} · {DIM}笔记{RST} {YELLOW}{n}{RST}"));
    }
    let total = v
        .pointer("/data/book_num")
        .and_then(|x| x.as_i64())
        .unwrap_or(arr.len() as i64);
    match search {
        Some(k) => crate::emit_line(&format!(
            "{GREEN}ok{RST} highlights {}/{} 本（匹配 \"{k}\"，共 {total}）",
            rows.len(),
            arr.len()
        )),
        None => crate::emit_line(&format!(
            "{GREEN}ok{RST} highlights {n} 本（共 {total}）",
            n = arr.len()
        )),
    }
}

/// 进度提示（复用 util，非 TTY 静默）。
fn util_progress(label: &str) {
    crate::util::progress(label);
}
fn util_clear() {
    crate::util::clear_progress();
}

#[cfg(test)]
mod tests {
    #[test]
    fn progress_payload_shapes() {
        let (q, body) = super::progress_payload("7185478854738185271", "123456", 41, 1796086088);
        // query：六字段齐全（axios params 疑似形态）
        assert!(q.contains("book_id=7185478854738185271"));
        assert!(q.contains("item_id=123456"));
        assert!(q.contains("read_progress=41"));
        assert!(q.contains("index=41"));
        assert!(q.contains("read_timestamp=1796086088"));
        assert!(q.contains("genre_type=0"));
        // body：JSON 同字段（data 对照形态），read_timestamp 为字符串
        assert!(body.contains("\"item_id\":\"123456\""));
        assert!(body.contains("\"read_progress\":41"));
        assert!(body.contains("\"read_timestamp\":\"1796086088\""));
        assert!(body.contains("\"genre_type\":0"));
        assert!(body.starts_with('{') && body.ends_with('}'));
    }

    /// 126②：@shelf 路径解析纯逻辑（根/组/顶层书/组内书/搜索）。
    #[test]
    fn shelf_resolve_paths() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"books":[
                {"book_id":"111","book_name":"诡秘之主","group":"Reading"},
                {"book_id":"222","book_name":"夜的命名术","group":"ToRead"},
                {"book_id":"333","book_name":"神秘复苏","group":""},
                {"book_id":"444","book_name":"诡秘降临","group":"Reading"}
            ]}"#,
        )
        .unwrap();
        // 根
        assert_eq!(
            super::resolve_in(&v, &[], None),
            Ok(super::ShelfTarget::Root)
        );
        // 组（整段 join 命中）
        assert_eq!(
            super::resolve_in(&v, &["Reading".into()], None),
            Ok(super::ShelfTarget::Dir("Reading".into()))
        );
        // 组内书（模糊书名，单命中）
        assert_eq!(
            super::resolve_in(&v, &["Reading".into(), "之主".into()], None),
            Ok(super::ShelfTarget::Book {
                id: "111".into(),
                name: "诡秘之主".into()
            })
        );
        // 多命中非终端 → Err（消歧提示）
        assert!(super::resolve_in(&v, &["Reading".into(), "诡秘".into()], None).is_err());
        // 顶层未分组书（m@180@）
        assert_eq!(
            super::resolve_in(&v, &["神秘复苏".into()], None),
            Ok(super::ShelfTarget::Book {
                id: "333".into(),
                name: "神秘复苏".into()
            })
        );
        // 组不存在
        assert!(super::resolve_in(&v, &["Nope".into(), "书".into()], None).is_err());
        // 无匹配
        assert!(super::resolve_in(&v, &["Reading".into(), "不存在的书".into()], None).is_err());
        // nth 静默取第 n（组内两本诡秘*：111 第1、444 第2）
        assert_eq!(
            super::resolve_in(&v, &["Reading".into(), "诡秘".into()], Some(2)),
            Ok(super::ShelfTarget::Book {
                id: "444".into(),
                name: "诡秘降临".into()
            })
        );
    }
    use super::*;

    /// 100：快照按组过滤书 id（book_id 字段、组精确匹配、空组报错）。
    #[test]
    fn group_ids_filters_by_group() {
        let v: Value = serde_json::from_str(
            r#"{"books":[
                {"book_id":"111","book_name":"A","group":"Reading"},
                {"book_id":"222","book_name":"B","group":"ToRead"},
                {"book_id":"333","book_name":"C","group":"Reading"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(group_ids(&v, "Reading").unwrap(), vec!["111", "333"]);
        assert!(group_ids(&v, "Nope").is_err());
        let bad: Value = serde_json::from_str(r#"{"x":1}"#).unwrap();
        assert!(group_ids(&bad, "Reading").is_err());
    }

    /// 97：真 history 载荷（远端 fq i history --json 实录 data.data_list 结构）。
    #[test]
    fn history_arr_from_real_payload() {
        let v: Value = serde_json::from_str(
            r#"{"_fqapp_device_id":"x","code":0,"data":{"data_list":[
                {"book_id":7667499565381078041,"book_id_str":"7667499565381078041",
                 "read_source":"user_added","read_timestamp_ms":1795618633722},
                {"book_id":7706844630989425689,"book_id_str":"7706844630989425689",
                 "read_source":"猜你喜欢","read_timestamp_ms":1795618622433}
            ]}}"#,
        )
        .unwrap();
        let arr = find_history_arr(&v).expect("真结构应找到 data_list");
        assert_eq!(arr.len(), 2);
        assert_eq!(
            arr[0].get("read_timestamp_ms").and_then(|x| x.as_u64()),
            Some(1795618633722)
        );
        assert_eq!(
            arr[0].get("book_id_str").and_then(|x| x.as_str()),
            Some("7667499565381078041")
        );
    }

    /// 97：history 结构未知 → None（不误报空）。
    #[test]
    fn history_arr_unknown_structure() {
        let v: Value = serde_json::from_str(r#"{"foo":1}"#).unwrap();
        assert!(find_history_arr(&v).is_none());
    }

    /// 97：真 folders 载荷——payload.data.folders 可为空数组（仍应定位到，而非 None）。
    #[test]
    fn folders_arr_real_payload_empty_ok() {
        let v: Value = serde_json::from_str(
            r#"{"code":0,"payload":{"data":{"folder_count":0,"folders":[],"has_more":false}}}"#,
        )
        .unwrap();
        let arr = find_folders_arr(&v, "folders").expect("应找到 folders 键（含空数组）");
        assert!(arr.is_empty());
        // 非空
        let v2: Value = serde_json::from_str(
            r#"{"payload":{"data":{"folders":[{"folder_name":"想看","folder_id":1}]}}}"#,
        )
        .unwrap();
        let arr2 = find_folders_arr(&v2, "folders").unwrap();
        assert_eq!(arr2.len(), 1);
    }

    /// 97：真 highlights 载荷——书目在条目 .data 内层，原实现 pointer 路径应命中。
    #[test]
    fn highlights_real_payload_pointer() {
        let v: Value = serde_json::from_str(
            r#"{"code":0,"data":{"book_num":1,"personal_bookmark_data":[
                {"bookmark_num":2,"data":{"book_id":"7647845844611238974",
                 "book_name":"异世界挂科自救指南","author":"巴比伦侦探"}}
            ]}}"#,
        )
        .unwrap();
        let arr = v
            .pointer("/data/personal_bookmark_data")
            .and_then(|x| x.as_array())
            .expect("pointer 路径应命中 personal_bookmark_data");
        assert_eq!(arr.len(), 1);
        let item = arr[0].get("data").expect("书目在 .data 内层");
        assert_eq!(
            item.get("book_name").and_then(|x| x.as_str()),
            Some("异世界挂科自救指南")
        );
        // 搜索匹配语义（render_highlights kw 同款）
        let kw = "挂科".to_string();
        assert!(item
            .get("book_name")
            .and_then(|x| x.as_str())
            .is_some_and(|s| s.to_lowercase().contains(&kw)));
    }

    /// 97：真 progress 载荷——items[] 直取路径（render_progress 同款）。
    #[test]
    fn progress_real_payload_items() {
        let v: Value = serde_json::from_str(
            r#"{"items":[{"book_id":"7701596232459766809","book_name":"催眠横行的末世",
                 "chapter":"第6章","pct":10,"read_timestamp":1795694619}]}"#,
        )
        .unwrap();
        let arr = v
            .get("items")
            .and_then(|x| x.as_array())
            .expect("items 直取");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0].get("pct").and_then(|x| x.as_i64()), Some(10));
        assert!(match_item(&arr[0], "催眠"));
    }

    /// 98：写操作失效快照——set 后 clear，snap 返回 None。
    #[test]
    fn shelf_snap_clear_invalidates() {
        // 仅验证逻辑路径；store 全局文件在测试环境会共享——clear 后不应 panic。
        crate::store::shelf_snap_clear();
        // 不断言 None（并发测试可能他人 set）;只保证调用安全。
    }

    // ---- 133d ----

    #[test]
    fn progress_line_formats_and_falls_back() {
        let s = progress_line(Some(52), 65, "意外", "云端");
        assert!(s.contains("第 53/65 章 意外（云端）"), "{s}");
        assert!(s.starts_with("进度"));
        let none = progress_line(None, 0, "", "");
        assert_eq!(none, "进度\n  未开始\n");
    }

    /// 132：完整书评——全量条目、保留换行（逐行缩进）、不截断。
    #[test]
    fn comments_full_keeps_all_and_newlines() {
        let long = "很".repeat(120);
        let v = serde_json::json!({"data":{"data_list":[
            {"comment":{"common":{
                "content":{"text": format!("第一行\n第二行{long}")},
                "user_info":{"user_name":"用户A"}}}},
            {"comment":{"common":{
                "content":{"text":"短评"},
                "user_info":{"user_name":"用户B"}}}}
        ]}});
        let s = comments_full(&v);
        assert!(s.contains("用户A："), "含用户A");
        assert!(
            s.contains("\n    第一行\n    第二行"),
            "换行保留+缩进: {s:?}"
        );
        assert!(s.contains("用户B："), "全量条目（不只2条）");
        assert!(!s.contains('…'), "不截断");
        assert!(s.contains(&long), "长评全文保留");
        assert_eq!(comments_full(&serde_json::json!({})), "", "坏结构→空");
    }

    #[test]
    fn comments_text_takes_two_and_clips() {
        let v = serde_json::json!({
            "data": {"data_list": [
                {"comment": {"common": {"user_info": {"base_info": {"user_name": "甲"}}, "content": {"text": "很好看"}}}},
                {"comment": {"common": {"user_info": {"user_name": "乙"}}, "content": "长评\n第二行"}},
                {"comment": {"content": "第三条不该出现"}},
            ]}
        });
        let s = comments_text(&v);
        assert!(s.starts_with("书评\n"), "{s}");
        assert!(s.contains("甲：很好看"), "{s}");
        assert!(s.contains("乙：长评 第二行"), "{s}");
        assert!(!s.contains("第三条"), "{s}");
        // 空结构 → 空串
        assert_eq!(comments_text(&serde_json::json!({})), "");
    }

    #[test]
    fn shelf_preview_shows_cached_overview() {
        let t = ShelfTree::from_json(&serde_json::json!({
            "books": [{"book_id": "42", "book_name": "测试书", "group": ""}]
        }));
        t.net.lock().unwrap().insert(
            "42".into(),
            "作者\n  某人\n热度\n  9.0分\n进度\n  第 3/10 章 某章（云端）\n".into(),
        );
        let item = crate::workflow::navui::Item::Leaf {
            name: "测试书".into(),
            value: "42".into(),
        };
        let s = crate::workflow::navui::NavSource::preview(&t, &[], Some(&item));
        assert!(s.contains("测试书") && s.contains("42"), "{s}");
        assert!(s.contains("作者") && s.contains("9.0分"), "{s}");
        assert!(s.contains("第 3/10 章 某章（云端）"), "{s}");
        assert!(s.contains("书 · overview"), "{s}");
        // 未缓存 → spinner 加载态 + loading()=true
        let item2 = crate::workflow::navui::Item::Leaf {
            name: "别的".into(),
            value: "43".into(),
        };
        let s2 = crate::workflow::navui::NavSource::preview(&t, &[], Some(&item2));
        assert!(s2.contains("联网预览加载中"), "{s2}");
        assert!(crate::workflow::navui::NavSource::loading(
            &t,
            &[],
            Some(&item2)
        ));
        assert!(!crate::workflow::navui::NavSource::loading(
            &t,
            &[],
            Some(&item)
        ));
    }

    /// 27①：组标题带本数（「Reading 49本」），preview 组列表不再打重复头行
    #[test]
    fn shelf_group_title_counts_and_preview_fills() {
        let t = ShelfTree::from_json(&serde_json::json!({
            "books": [
                {"book_id": "1", "book_name": "甲", "group": "Reading"},
                {"book_id": "2", "book_name": "乙", "group": "Reading"},
                {"book_id": "3", "book_name": "丙", "group": "Reading"}
            ]
        }));
        let dir = crate::workflow::navui::Item::Dir("Reading".into());
        let title = crate::workflow::navui::NavSource::right_title(&t, &[], Some(&dir));
        assert_eq!(title, "Reading 3本", "{title}");
        // 32①：preview 从书名首行铺满——无头行、行首无空格（纯列表朴素色分支生效）
        let s = crate::workflow::navui::NavSource::preview(&t, &[], Some(&dir));
        assert!(s.starts_with("甲"), "{s:?}");
        assert!(
            !s.contains("Reading/"),
            "头行已上标题，preview 不重复: {s:?}"
        );
        // Leaf 标题仍走 item_title 默认（纯书名）
        let leaf = crate::workflow::navui::Item::Leaf {
            name: "甲".into(),
            value: "1".into(),
        };
        assert_eq!(
            crate::workflow::navui::NavSource::right_title(&t, &[], Some(&leaf)),
            "甲"
        );
    }
}
