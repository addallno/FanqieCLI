//! Comments endpoints. Port of book_reviews.go, idea_list.go,
//! book_comments_legacy.go, comment_replies.go and chapter_summary.go.

use futures::future::BoxFuture;
use serde_json::{json, Value};

use crate::endpoints::base::{
    dragon_read_headers, dragon_read_json_headers, reading724_params, Upstream, UpstreamMode,
    UpstreamRequestSpec, HOST_FQNOVEL,
};
use crate::endpoints::util::{clean_item_ids, default_val, int_default};
use crate::endpoints::{Ctx, Params, Server};
use crate::error::{ApiError, ApiResult};

const BOOK_REVIEWS_PATH: &str = "/novel/commentapi/comment/list/";
const IDEA_COMMENT_LIST_PATH: &str = "/reading/ugc/idea/comment_list/v";
const COMMENT_REPLIES_PATH: &str = "/novel/commentapi/reply/list/";
const CHAPTER_SUMMARY_PATH: &str = "/reading/reader/item_summary/mget/v";
const COMMENT_ADD_PATH: &str = "/novel/commentapi/comment/add/v1/";
const COMMENT_REPLY_ADD_PATH: &str = "/novel/commentapi/reply/add/v1/";
/// 官方评论点赞（`UgcApiService.java:443`）。
const COMMENT_DIGG_PATH: &str = "/reading/ugc/novel_comment/digg/v";

const BOOK_COMMENTS_LEGACY_HOST: &str = "https://api3-normal-sinfonlineb.fqnovel.com";
const BOOK_COMMENTS_LEGACY_PATH: &str = "/reading/ugc/novel_comment/book/v/";

/// Go's url.PathEscape (encodePathSegment): the unreserved set plus the
/// reserved bytes 0x24 0x26 0x2B 0x3A 0x3D 0x40 (dollar, ampersand, plus,
/// colon, equals, at) are left verbatim; slash, semicolon, comma, question
/// mark and everything else (including non-ASCII bytes) are percent-encoded
/// with uppercase hex.
fn go_path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | 0x24
            | 0x26
            | 0x2B
            | 0x3A
            | 0x3D
            | 0x40 => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// reading724LargeScreenParams(): same bag with the large-screen resolution.
fn reading724_large_screen_params() -> Vec<(String, String)> {
    let mut params = reading724_params();
    set_param(&mut params, "resolution", "1280*2772");
    params
}

/// Go's url.Values.Set: replace every existing value for the key.
fn set_param(params: &mut Vec<(String, String)>, key: &str, value: &str) {
    params.retain(|(k, _)| k != key);
    params.push((key.to_string(), value.to_string()));
}

/// Go's splitCSV: parse a comma separated id list, dropping blanks.
fn split_csv(value: &str) -> Vec<String> {
    if value.trim().is_empty() {
        return Vec::new();
    }
    value
        .split(',')
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_string())
        .collect()
}

/// `novel_comment/book` 端点的官方查询参数集（legacy 与 reviews 共用）。
///
/// 参数名来自官方客户端 GET 序列化（APK `GetCommentByBookIdRequest`）与
/// fq 既有 `book_comments_legacy` 实测可通的组合。
fn book_comment_query(book_id: String, count: String, offset: String) -> Vec<(String, String)> {
    vec![
        ("app_name".to_string(), "novelapp".to_string()),
        ("channel".to_string(), "0".to_string()),
        ("book_id".to_string(), book_id),
        ("device_type".to_string(), "Honor10".to_string()),
        ("aid".to_string(), "1967".to_string()),
        ("version_name".to_string(), "5.1.5.32".to_string()),
        ("count".to_string(), count),
        ("os_version".to_string(), "9.3.5".to_string()),
        ("device_platform".to_string(), "android".to_string()),
        ("version_code".to_string(), "515".to_string()),
        ("device_id".to_string(), "{device_id}".to_string()),
        ("offset".to_string(), offset),
    ]
}

/// The official playlet (short-drama) comment parameter set.
///
/// Values come from the official client's `gx1.m` constructor
/// (J:gx1/m.java:168-181) and the enums it reads:
/// `UgcCommentSourceEnum.NovelBookComment=1`,
/// `UgcCommentChannelEnum.NovelPlayletCommentInnerList=34`,
/// `UgcRelativeType.Book=1`, `UgcCommentGroupTypeOutter.Book=2`,
/// `UgcSortEnum.SmartHot=1`. A short-drama review has no `item_id`/`series_id`
/// request field: the series id travels as path `group_id` and
/// `business_param.book_id`.
struct PlayletCommentBody {
    series_id: String,
    sort: i64,
    count: i64,
    cursor: String,
    need_count: bool,
    tag: String,
    insert_ids: Vec<String>,
}

fn playlet_comment_body(p: &PlayletCommentBody) -> ApiResult<Vec<u8>> {
    let mut business = json!({
        "book_id": p.series_id,
        "need_count": p.need_count,
    });
    if !p.tag.is_empty() {
        business["tag"] = json!(p.tag);
    }
    if !p.insert_ids.is_empty() {
        business["insert_comment_ids"] = json!(p.insert_ids);
    }

    let mut body = json!({
        "business_param": business,
        "comment_source": 1,
        "comment_type": 2,
        "count": p.count,
        "group_id": p.series_id,
        "group_type": 1,
        "server_channel": 34,
        "sort": p.sort,
    });
    if !p.cursor.is_empty() {
        body["cursor"] = json!(p.cursor);
    }
    serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))
}

/// The official playlet danmaku (弹幕) parameter set.
///
/// `DanmakuRequestHelper.java:314-329`: danmaku reuses the comment list
/// endpoint with the **video id** as `group_id`, `group_type=30`
/// (SeriesVideo), `comment_source=601`, `server_channel=1000`,
/// `comment_type=20` and `count=90`. `start_offset_time` and
/// `playlet_item_duration` are **milliseconds** — the official code multiplies
/// the duration by 1000 before sending it.
struct PlayletDanmakuBody {
    vid: String,
    series_id: String,
    start_offset_ms: i64,
    duration_ms: i64,
    cursor: String,
}

fn playlet_danmaku_body(p: &PlayletDanmakuBody) -> ApiResult<Vec<u8>> {
    let mut body = json!({
        "business_param": {
            "book_id": p.series_id,
            "playlet_item_duration": p.duration_ms,
            "start_offset_time": p.start_offset_ms,
        },
        "comment_source": 601,
        "comment_type": 20,
        "count": 90,
        "group_id": p.vid,
        "group_type": 30,
        "server_channel": 1000,
        "sort": 1,
    });
    if !p.cursor.is_empty() {
        body["cursor"] = json!(p.cursor);
    }
    serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))
}

/// `GET /api/v1/books/:book_id/reviews` -> 官方书评列表。
///
/// 上游已迁移（166①，2026-12 APK 逆向定位）：旧
/// `POST /novel/commentapi/comment/list/` 已全量返回 110001，官方客户端改走
/// `GET /reading/ugc/novel_comment/book/v/`（APK `UgcApiService.
/// getCommentByBookIdRxJava`：`@RpcOperation("$GET /reading/ugc/novel_comment/book/v:version/")`，
/// Request=book_id/count/offset/sort/source_type…，Response=`data.comment[]`）。
/// 请求与 `book_comments_legacy` 同源（api3-normal + DeviceSigned），
/// 响应用 `map_book_reviews` 映射回旧 `data.data_list[]` 形状，消费方零改动。
fn handle_book_reviews<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let book_id = params.get_str("book_id");
        if book_id.is_empty() {
            return Err(ApiError::BadRequest("缺少book_id参数".to_string()));
        }
        let count = default_val(&params.get_str("count"), "20");
        let offset = default_val(&params.get_str("offset"), "0");

        let resp = Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                host: BOOK_COMMENTS_LEGACY_HOST.to_string(),
                path: BOOK_COMMENTS_LEGACY_PATH.to_string(),
                params: book_comment_query(book_id, count, offset),
                headers: dragon_read_headers(),
                ..Default::default()
            })
            .await?;
        Ok(map_book_reviews(&resp))
    })
}

/// 新 `novel_comment/book` 响应 → 旧 `data.data_list[]` 形状（166① 修复）。
///
/// 字段对应（APK `GetCommentByBookIdResponse`/`BookComment`/`NovelComment`
/// → 旧 `commentapi` `data_list[].comment`）：
/// - `data.comment[].user_info.user_name` → `comment.common.user_info.base_info.user_name`
/// - `data.comment[].text` → `comment.common.content.text`
/// - `digg_count`/`reply_count` → `comment.stat.*`
///
/// 上游失败（无 `data.comment`，如 110001/网络错）原样透传——消费方读不到
/// `data_list` 按「暂无书评」处理。`extra.book_info` 供 discover 书名行（有则透传）。
fn map_book_reviews(v: &Value) -> Value {
    let Some(items) = v.pointer("/data/comment").and_then(|x| x.as_array()) else {
        return v.clone();
    };
    let data_list: Vec<Value> = items
        .iter()
        .map(|c| {
            let user_name = c
                .pointer("/user_info/user_name")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("匿名");
            let text = c.get("text").and_then(|x| x.as_str()).unwrap_or("");
            json!({
                "comment": {
                    "common": {
                        "user_info": { "base_info": { "user_name": user_name } },
                        "content": { "text": text },
                    },
                    "stat": {
                        "digg_count": c.get("digg_count").cloned().unwrap_or(json!(0)),
                        "reply_count": c.get("reply_count").cloned().unwrap_or(json!(0)),
                    },
                    "comment_id": c.get("comment_id").cloned().unwrap_or(Value::Null),
                    "create_timestamp": c.get("create_timestamp").cloned().unwrap_or(Value::Null),
                    "score": c.get("score").cloned().unwrap_or(Value::Null),
                }
            })
        })
        .collect();

    let mut data = json!({
        "data_list": data_list,
        "comment_cnt": v.pointer("/data/comment_cnt").cloned().unwrap_or(Value::Null),
        "has_more": v.pointer("/data/has_more").cloned().unwrap_or(Value::Null),
        "next_offset": v.pointer("/data/next_offset").cloned().unwrap_or(Value::Null),
    });
    if let Some(book_info) = v.pointer("/data/book_info") {
        data["extra"] = json!({ "book_info": book_info });
    }
    json!({
        "code": v.get("code").cloned().unwrap_or(json!(0)),
        "message": v.get("message").cloned().unwrap_or(Value::Null),
        "data": data,
    })
}

/// `GET /api/v1/series/:series_id/comments` -> 官方短剧剧评列表。
fn handle_playlet_comments<'a>(
    ctx: &'a Ctx,
    params: &'a Params,
) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let series_id = params.get_str("series_id");
        if series_id.is_empty() {
            return Err(ApiError::BadRequest("缺少series_id参数".to_string()));
        }

        // 「首页」与「加载更多」共用一条请求：need_count 只在首页为 true，
        // 官方由 cursor 是否为空推导（gx1/m.java:179/190/245）。
        let cursor = params.get_str("cursor");
        let need_count = match params.get_str("need_count").as_str() {
            "true" => true,
            "false" => false,
            _ => cursor.is_empty(),
        };

        let body = playlet_comment_body(&PlayletCommentBody {
            series_id: series_id.clone(),
            // SmartHot(1) 是官方默认；「最新」传 TimeDesc(3)。
            sort: int_default(&params.get_str("sort"), 1),
            count: int_default(&params.get_str("count"), 10),
            cursor,
            need_count,
            tag: params.get_str("tag"),
            insert_ids: split_csv(&params.get_str("insert_comment_ids")),
        })?;

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                method: Some("POST".to_string()),
                host: HOST_FQNOVEL.to_string(),
                path: format!("{BOOK_REVIEWS_PATH}{}/v1/", go_path_escape(&series_id)),
                params: reading724_params(),
                body: Some(body),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

/// 官方写评论的请求体（`AddCommentRequest` + `gx1/p0` / `hy1/l`）。
///
/// `res` 字段名全部来自 `AddCommentRequest.java:17-47`：
/// `text`、`group_id`、`group_type`、`comment_type`、`commit_source`、
/// `data_type`、`business_param`、`rich_text`，外加 query 上的 `aid`。
///
/// 短剧剧评（`community/impl/comment/playlet/editor/p0.java:211-256`）：
/// `group_id`=seriesId、`group_type=Book(1)`、`comment_type=UserActualComment(0)`、
/// `data_type` 由调用点给（快捷评星用 `FakeBook(3)`，见
/// `kr1/n.java:241`）、`commit_source=NovelPlayletCommentAdd(12)`、
/// `business_param.book_id`=seriesId。
///
/// 弹幕（`hy1/l.java:86-113`）：`group_id`=vid、`group_type=SeriesVideo(30)`、
/// `data_type=Danmaku(20)`、`commit_source=NovelItemDanmakuAdd(1500)`、
/// `business_param.offset` 毫秒、`business_param.shark_param={type:"short_play"}`。
struct PlayletCommentAddBody {
    text: String,
    group_id: String,
    group_type: i64,
    comment_type: i64,
    commit_source: i64,
    data_type: i64,
    book_id: String,
    score: i64,
    offset_ms: i64,
    shark_type: String,
    vid: String,
}

fn playlet_comment_add_body(p: &PlayletCommentAddBody) -> ApiResult<Vec<u8>> {
    let mut business = json!({
        "book_id": p.book_id,
        "score": p.score,
    });
    if p.offset_ms > 0 {
        business["offset"] = json!(p.offset_ms);
    }
    if !p.shark_type.is_empty() {
        business["shark_param"] = json!({ "type": p.shark_type });
    }
    let mut body = json!({
        "business_param": business,
        "comment_type": p.comment_type,
        "commit_source": p.commit_source,
        "data_type": p.data_type,
        "group_id": p.group_id,
        "group_type": p.group_type,
        "text": p.text,
    });
    if !p.vid.is_empty() {
        body["vid"] = json!(p.vid);
    }
    serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))
}

/// 官方热评请求的固定取值（`a13/w.java:563-599`）。
///
/// 热评**没有独立接口字段**：同一次 `comment/list` 返回的列表就是热评来源
/// （客户端按 `dataType` 筛，见 Dart 侧 `hotOf`）。与剧评面板的区别是
/// `comment_source=NovelItemComment(4)`、`comment_type=NewItem(4)`、
/// `group_type=SeriesVideo(30)`、`count=20`，并且**返回的
/// `common_list_info.total` 就是右栏评论计数**（`SeriesCommentView` 读的
/// `du4.a.e()`，见 `a13/w.java:500`）。
struct PlayletHotCommentBody {
    series_id: String,
    vid: String,
    server_channel: i64,
    insert_ids: Vec<String>,
}

fn playlet_hot_comment_body(p: &PlayletHotCommentBody) -> ApiResult<Vec<u8>> {
    // 官方的 group_id/book_id 取 vid 还是剧集 id 由「是不是书场景」决定
    // （`jVar.C()`）；剧集播放页走 SeriesVideo 分支，两者都用 vid。
    let group_id = if p.vid.is_empty() {
        p.series_id.clone()
    } else {
        p.vid.clone()
    };
    let mut business = json!({
        "book_id": group_id,
        "need_count": true,
    });
    if !p.insert_ids.is_empty() {
        business["insert_comment_ids"] = json!(p.insert_ids);
    }
    let body = json!({
        "business_param": business,
        "comment_source": 4,
        "comment_type": 4,
        "count": 20,
        "group_id": group_id,
        "group_type": 30,
        "server_channel": p.server_channel,
        "sort": 1,
    });
    serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))
}

/// `GET /api/v1/videos/:vid/hot-comments?series_id=…` -> 官方热评 + 评论计数。
///
/// `server_channel` 由调用场景决定（`FanqieHotCommentArgsBrick.java:17-29`：
/// 17/26/37/48），场景到 channel 的映射**未取证**，所以由调用方给，缺省 17。
///
/// 官方评论点赞走**独立的 digg 接口**，不是 `do_action`
/// （`com/dragon/read/social/t.java:803-831`：`W(NovelComment)` 与
/// `Z(NovelReply)` 都构 `DiggRequest`）。
///
/// `DiggRequest` 字段（`rpc/model/DiggRequest.java:13-26`）：
/// `book_id`、`comment_id`、`digg_type`、`target_type`、`service_id`。
/// `DiggActionType`：Digg=1 / UnDigg=3（`kmp/reading/model/DiggActionType.java:12-13`）。
/// `DiggTargetType`：Comment=1 / Reply=2 / PlayletComment=5
/// （`kmp/reading/model/DiggTargetType.java:13-17`）。短剧评论该用哪个
/// target_type **未取证**，因此由调用方给，缺省 1。
fn handle_playlet_comment_digg<'a>(
    ctx: &'a Ctx,
    params: &'a Params,
) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let comment_id = params.get_str("comment_id");
        if comment_id.is_empty() {
            return Err(ApiError::BadRequest("缺少comment_id参数".to_string()));
        }
        let liked = params.get_str("liked") != "false";
        let mut body = json!({
            "comment_id": comment_id,
            "digg_type": if liked { 1 } else { 3 },
            "target_type": int_default(&params.get_str("target_type"), 1),
        });
        let book_id = params.get_str("book_id");
        if !book_id.is_empty() {
            body["book_id"] = json!(book_id);
        }

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                method: Some("POST".to_string()),
                host: HOST_FQNOVEL.to_string(),
                path: COMMENT_DIGG_PATH.to_string(),
                params: reading724_params(),
                body: Some(
                    serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))?,
                ),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

/// 官方回复短剧评论（`community/impl/comment/playlet/.../nx1/d.java:217-231`）：
/// `commit_source=NovelPlayletReplyAdd(13)`、`group_type=Book(1)`、
/// `data_type=Book(2)`，并带 `reply_to_comment_id`/`reply_to_user_id`/`reply_to_replyid`。
fn handle_playlet_comment_reply<'a>(
    ctx: &'a Ctx,
    params: &'a Params,
) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let text = params.get_str("text");
        if text.trim().is_empty() {
            return Err(ApiError::BadRequest("缺少text参数".to_string()));
        }
        let series_id = params.get_str("series_id");
        if series_id.is_empty() {
            return Err(ApiError::BadRequest("缺少series_id参数".to_string()));
        }
        let reply_to_comment_id = params.get_str("reply_to_comment_id");
        if reply_to_comment_id.is_empty() {
            return Err(ApiError::BadRequest(
                "缺少reply_to_comment_id参数".to_string(),
            ));
        }

        let mut body = json!({
            "business_param": { "book_id": series_id },
            "commit_source": 13,
            "data_type": 2,
            "group_id": series_id,
            "group_type": 1,
            "reply_to_comment_id": reply_to_comment_id,
            "text": text,
        });
        // 二级回复才带这两个：官方只在有值时序列化。
        for (key, value) in [
            ("reply_to_replyid", params.get_str("reply_to_reply_id")),
            ("reply_to_userid", params.get_str("reply_to_user_id")),
        ] {
            if !value.is_empty() {
                body[key] = json!(value);
            }
        }

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                method: Some("POST".to_string()),
                host: HOST_FQNOVEL.to_string(),
                path: COMMENT_REPLY_ADD_PATH.to_string(),
                params: reading724_params(),
                body: Some(
                    serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))?,
                ),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

/// `POST /api/v1/series/:id/comments/add` -> 官方发评论（剧评或弹幕共用一条上游）。
///
/// 上游是 `POST /novel/commentapi/comment/add/v1/`，`mode` 决定用哪一组枚举：
/// `comment`（默认）= 短剧剧评，`danmaku` = 弹幕。`aid` 走 query
/// （`AddCommentRequest.appID` 标了 `@RpcField(QUERY)`）。
fn handle_playlet_comment_add<'a>(
    ctx: &'a Ctx,
    params: &'a Params,
) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let text = params.get_str("text");
        if text.trim().is_empty() {
            return Err(ApiError::BadRequest("缺少text参数".to_string()));
        }
        let series_id = params.get_str("series_id");
        if series_id.is_empty() {
            return Err(ApiError::BadRequest("缺少series_id参数".to_string()));
        }
        let is_danmaku = params.get_str("mode") == "danmaku";
        let vid = params.get_str("vid");
        if is_danmaku && vid.is_empty() {
            return Err(ApiError::BadRequest("缺少vid参数".to_string()));
        }

        // 弹幕：group_id=vid、group_type=SeriesVideo(30)、data_type=Danmaku(20)、
        // commit_source=NovelItemDanmakuAdd(1500)、book_id 取剧集 id、offset 毫秒。
        // 剧评：group_id=seriesId、group_type=Book(1)、
        // commit_source=NovelPlayletCommentAdd(12)。
        // vid 在弹幕分支里同时要当 group_id 和（剧评分支的）可选字段，
        // 先克隆一份给 body，避免所有权被 group_id 吃掉。
        let vid_for_body = vid.clone();
        let (group_id, group_type, data_type, commit_source, book_id) = if is_danmaku {
            (vid, 30, 20, 1500, series_id)
        } else {
            (
                series_id.clone(),
                1,
                int_default(&params.get_str("data_type"), 2),
                12,
                series_id,
            )
        };

        let body = playlet_comment_add_body(&PlayletCommentAddBody {
            text,
            group_id: group_id.clone(),
            group_type,
            // UgcNovelCommentType.UserActualComment = 0（p0.java:215）。
            comment_type: int_default(&params.get_str("comment_type"), 0),
            commit_source,
            data_type,
            book_id,
            score: int_default(&params.get_str("score"), 0),
            offset_ms: if is_danmaku {
                int_default(&params.get_str("offset"), 0)
            } else {
                0
            },
            shark_type: if is_danmaku {
                "short_play".to_string()
            } else {
                String::new()
            },
            vid: if is_danmaku {
                String::new()
            } else {
                vid_for_body
            },
        })?;

        let mut query = reading724_params();
        set_param(&mut query, "aid", "1967");

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                method: Some("POST".to_string()),
                host: HOST_FQNOVEL.to_string(),
                path: COMMENT_ADD_PATH.to_string(),
                params: query,
                body: Some(body),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

fn handle_playlet_hot_comments<'a>(
    ctx: &'a Ctx,
    params: &'a Params,
) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let series_id = params.get_str("series_id");
        if series_id.is_empty() {
            return Err(ApiError::BadRequest("缺少series_id参数".to_string()));
        }
        let vid = params.get_str("vid");
        let group_id = if vid.is_empty() {
            series_id.clone()
        } else {
            vid.clone()
        };

        let body = playlet_hot_comment_body(&PlayletHotCommentBody {
            series_id,
            vid,
            server_channel: int_default(&params.get_str("server_channel"), 17),
            insert_ids: split_csv(&params.get_str("insert_comment_ids")),
        })?;

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                method: Some("POST".to_string()),
                host: HOST_FQNOVEL.to_string(),
                path: format!("{BOOK_REVIEWS_PATH}{}/v1/", go_path_escape(&group_id)),
                params: reading724_params(),
                body: Some(body),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

/// `GET /api/v1/videos/:vid/danmaku?series_id=…` -> 官方短剧弹幕取数。
///
/// 弹幕没有独立上游 path，它复用短剧评论列表；`group_id` 是 **vid**，
/// `book_id` 才是剧集 id，两者缺一不可，所以 `series_id` 必填。
fn handle_playlet_danmaku<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let vid = params.get_str("vid");
        if vid.is_empty() {
            return Err(ApiError::BadRequest("缺少vid参数".to_string()));
        }
        let series_id = params.get_str("series_id");
        if series_id.is_empty() {
            return Err(ApiError::BadRequest("缺少series_id参数".to_string()));
        }

        // 两端都是毫秒：start_offset_time 直接就是当前进度，
        // playlet_item_duration 由秒 ×1000 得到（DanmakuRequestHelper.java:325-327）。
        let duration_ms = match params.get_str("playlet_item_duration") {
            v if v.is_empty() => 0,
            v => int_default(&v, 0).saturating_mul(1000),
        };

        let body = playlet_danmaku_body(&PlayletDanmakuBody {
            vid: vid.clone(),
            series_id,
            start_offset_ms: int_default(&params.get_str("start_offset_time"), 0),
            duration_ms,
            cursor: params.get_str("cursor"),
        })?;

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                method: Some("POST".to_string()),
                host: HOST_FQNOVEL.to_string(),
                path: format!("{BOOK_REVIEWS_PATH}{}/v1/", go_path_escape(&vid)),
                params: reading724_params(),
                body: Some(body),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

/// `GET /api/v1/chapters/:item_id/reviews` 与 `/paragraphs/:n/reviews` ->
/// 官方段评/章评列表（idea 体系）。
///
/// 上游已迁移（167，2026-12-20 APK 逆向定位）：旧
/// `POST /novel/commentapi/idea/list/` 只回计数 map（infos 全空=内容降级），
/// 官方改走 `GET /reading/ugc/idea/comment_list/v:version/`
/// （APK `UgcApiService.getIdeaCommentListRxJava`，`GetIdeaCommentListRequest`
/// 11 字段含 para_index/count/offset/item_version；响应
/// `data.comments: List<NovelComment>` + `para_src_content` 段落原文）。
///
/// 参数：`item_id`/`para_index`（章评无=0）来自路由；`book_id`、
/// `item_version`（directory 的 version 字段）、`count`/`offset` 由调用方
/// query 透传。响应原样透传（NovelComment 与书评同构）。
fn handle_idea_list<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let item_id = params.get_str("item_id");
        if item_id.is_empty() {
            return Err(ApiError::BadRequest("缺少item_id参数".to_string()));
        }
        let count = default_val(&params.get_str("count"), "10");
        let offset = default_val(&params.get_str("offset"), "0");
        let para_index = default_val(&params.get_str("para_index"), "0");

        let mut query = reading724_params();
        query.push(("item_id".to_string(), item_id));
        query.push(("para_index".to_string(), para_index));
        query.push(("count".to_string(), count));
        query.push(("offset".to_string(), offset));
        if !params.get_str("book_id").is_empty() {
            query.push(("book_id".to_string(), params.get_str("book_id")));
        }
        if !params.get_str("item_version").is_empty() {
            query.push(("item_version".to_string(), params.get_str("item_version")));
        }
        // sort=CommentSortType（Hot1/TimeAsc2/TimeDesc3/ReplyTimeDesc4）；
        // query_type=CommentQueryType（Normal0/Unfold1/Fold2）。缺省不传=服务端默认。
        if !params.get_str("sort").is_empty() {
            query.push(("sort".to_string(), params.get_str("sort")));
        }
        if !params.get_str("query_type").is_empty() {
            query.push(("query_type".to_string(), params.get_str("query_type")));
        }

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                host: BOOK_COMMENTS_LEGACY_HOST.to_string(),
                path: IDEA_COMMENT_LIST_PATH.to_string(),
                params: query,
                headers: dragon_read_headers(),
                ..Default::default()
            })
            .await
    })
}

fn handle_book_comments_legacy<'a>(
    ctx: &'a Ctx,
    params: &'a Params,
) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let book_id = params.get_str("book_id");
        if book_id.is_empty() {
            return Err(ApiError::BadRequest("缺少book_id参数".to_string()));
        }
        let count = default_val(&params.get_str("count"), "10");
        let offset = default_val(&params.get_str("offset"), "0");

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                host: BOOK_COMMENTS_LEGACY_HOST.to_string(),
                path: BOOK_COMMENTS_LEGACY_PATH.to_string(),
                params: book_comment_query(book_id, count, offset),
                headers: dragon_read_headers(),
                ..Default::default()
            })
            .await
    })
}

/// Read-only playlet replies: playlet/detail/page/content/y.java:161-165,1143-1161.
/// The book/paragraph reply route below uses different enums and cannot be reused.
fn handle_playlet_comment_replies<'a>(
    ctx: &'a Ctx,
    params: &'a Params,
) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let comment_id = params.get_str("comment_id");
        let series_id = params.get_str("series_id");
        if comment_id.is_empty() || series_id.is_empty() {
            return Err(ApiError::BadRequest(
                "缺少参数: comment_id / series_id 均为必填".to_string(),
            ));
        }
        let cursor = params.get_str("cursor");
        // 回复型热评/消息中心的定点读：官方 comment_source=1002，
        // business_param 追加 ref_reply_id + insert_reply_ids
        // （`y.java` L():1163-1203；普通列表仍是 NovelBookReply(501)）。
        let ref_reply_id = params.get_str("ref_reply_id");
        let mut business = json!({
            "book_id": series_id,
            "need_count": true,
            "real_level": 3,
        });
        let mut insert_ids = split_csv(&params.get_str("insert_reply_ids"));
        let source = if ref_reply_id.is_empty() {
            501
        } else {
            if insert_ids.is_empty() {
                insert_ids.push(ref_reply_id.clone());
            }
            business["ref_reply_id"] = json!(ref_reply_id);
            business["insert_reply_ids"] = json!(insert_ids);
            1002
        };
        let body = json!({
            "business_param": business,
            "comment_id": comment_id,
            "comment_source": source,
            "comment_type": 2,
            // 官方回复分页每页 5 条（`y.java:97-98` static{o=5;p=5}）。
            "count": int_default(&params.get_str("count"), 5).clamp(1, 50),
            "cursor": cursor,
            "group_id": series_id,
            "group_type": 1,
            "server_channel": 34,
        });
        let body = serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))?;
        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                method: Some("POST".to_string()),
                host: HOST_FQNOVEL.to_string(),
                path: format!("{COMMENT_REPLIES_PATH}{}/v1/", go_path_escape(&comment_id)),
                params: reading724_params(),
                body: Some(body),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

fn handle_comment_replies<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let comment_id = params.get_str("comment_id");
        let group_id = params.get_str("group_id");
        let book_id = params.get_str("book_id");
        if comment_id.is_empty() || group_id.is_empty() || book_id.is_empty() {
            return Err(ApiError::BadRequest(
                "缺少参数: comment_id / group_id / book_id 均为必填".to_string(),
            ));
        }

        let body = json!({
            "aid": 1967,
            "business_param": {
                "book_id": book_id,
                "client_ab_params": "{\"comment_dislike_filter\":\"0\"}",
                "need_count": false,
            },
            "comment_id": comment_id,
            "comment_source": 502,
            "comment_type": 1,
            "compliance_status": 0,
            "count": int_default(&params.get_str("count"), 10),
            "cursor": "",
            "group_id": group_id,
            "group_type": 15,
        });
        let body = serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.to_string()))?;

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                host: HOST_FQNOVEL.to_string(),
                path: format!("{COMMENT_REPLIES_PATH}{}/v1/", go_path_escape(&comment_id)),
                params: reading724_large_screen_params(),
                body: Some(body),
                headers: dragon_read_json_headers(),
                ..Default::default()
            })
            .await
    })
}

fn handle_chapter_summary<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        let item_ids = params.get_str("item_ids");
        if item_ids.is_empty() {
            return Err(ApiError::BadRequest("缺少item_ids参数".to_string()));
        }
        // clean whitespace/stray commas
        let item_ids = clean_item_ids(&item_ids);

        // book_id is optional context in the REST route.
        let book_id = params.get_str("book_id");

        let mut query = reading724_params();
        set_param(&mut query, "item_ids", &item_ids);
        set_param(&mut query, "book_id", &book_id);

        Upstream::new(ctx.up.clone())
            .json(&UpstreamRequestSpec {
                mode: UpstreamMode::DeviceSigned,
                host: HOST_FQNOVEL.to_string(),
                path: CHAPTER_SUMMARY_PATH.to_string(),
                params: query,
                headers: dragon_read_headers(),
                ..Default::default()
            })
            .await
    })
}

pub fn register(s: &mut Server) {
    s.add_route("book_reviews", handle_book_reviews);
    s.add_route("playlet_comments", handle_playlet_comments);
    s.add_route("playlet_comment_replies", handle_playlet_comment_replies);
    s.add_route("playlet_danmaku", handle_playlet_danmaku);
    s.add_route("playlet_hot_comments", handle_playlet_hot_comments);
    s.add_route("playlet_comment_add", handle_playlet_comment_add);
    s.add_route("playlet_comment_digg", handle_playlet_comment_digg);
    s.add_route("playlet_comment_reply", handle_playlet_comment_reply);
    s.add_route("idea_list", handle_idea_list);
    s.add_route("book_comments_legacy", handle_book_comments_legacy);
    s.add_route("comment_replies", handle_comment_replies);
    s.add_route("chapter_summary", handle_chapter_summary);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 166①：新 novel_comment/book 响应 → 旧 data_list 形状（user_name/text/digg 全映射）。
    #[test]
    fn map_book_reviews_maps_new_shape() {
        let v = json!({
            "code": 0,
            "message": "SUCCESS",
            "data": {
                "comment": [{
                    "text": "好看",
                    "digg_count": 42,
                    "reply_count": 7,
                    "comment_id": "c1",
                    "create_timestamp": 1784786839,
                    "score": 10,
                    "user_info": { "user_name": "黑夜听风" }
                }],
                "comment_cnt": 100,
                "has_more": true,
                "next_offset": 20,
                "book_info": null
            }
        });
        let out = map_book_reviews(&v);
        let item = &out["data"]["data_list"][0];
        assert_eq!(
            item["comment"]["common"]["user_info"]["base_info"]["user_name"],
            "黑夜听风"
        );
        assert_eq!(item["comment"]["common"]["content"]["text"], "好看");
        assert_eq!(item["comment"]["stat"]["digg_count"], 42);
        assert_eq!(item["comment"]["stat"]["reply_count"], 7);
        assert_eq!(out["data"]["comment_cnt"], 100);
        assert_eq!(out["data"]["has_more"], true);
        assert_eq!(out["data"]["next_offset"], 20);
    }

    /// 上游失败（110001 形状）原样透传 → 消费方读不到 data_list 按「暂无书评」。
    #[test]
    fn map_book_reviews_passes_upstream_error() {
        let v = json!({"Code": 110001, "Message": "unknown error"});
        let out = map_book_reviews(&v);
        assert_eq!(out, v);
        assert!(out.pointer("/data/data_list").is_none());
    }

    /// 空评论列表 → data_list=[]（《不足50人点评》类书不出错、只显示空）。
    #[test]
    fn map_book_reviews_empty_list() {
        let v = json!({"code": 0, "message": "SUCCESS", "data": {"comment": []}});
        let out = map_book_reviews(&v);
        assert_eq!(out["data"]["data_list"], json!([]));
    }

    /// user_info 缺失/空名 → 「匿名」兜底（与 comments_full 口径一致）。
    #[test]
    fn map_book_reviews_anonymous_fallback() {
        let v = json!({"code": 0, "data": {"comment": [{"text": "x", "user_info": null}]}});
        let out = map_book_reviews(&v);
        assert_eq!(
            out["data"]["data_list"][0]["comment"]["common"]["user_info"]["base_info"]["user_name"],
            "匿名"
        );
    }
}
