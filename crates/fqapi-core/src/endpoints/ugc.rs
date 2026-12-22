//! UGC endpoints — API.md 逆向所得未接端点的统一承载（169）。
//!
//! 读端点 GET：业务参数（路由注入 + 调用方 query）全量透传 query，
//! 上游宽容未知参数；写端点 POST JSON body：参数结构化校验 +
//! 数字感知（纯整数转 JSON Number），**调用方自担副作用**。
//!
//! 端点与字段依据：APK `UgcApiService` `@RpcOperation` 注解与
//! `rpc/model/*Request` 反编译（见仓库根 `API.md`）。

use futures::future::BoxFuture;
use serde_json::Value;

use crate::endpoints::base::{
    dragon_read_headers, dragon_read_json_headers, reading724_params, Upstream, UpstreamMode,
    UpstreamRequestSpec, HOST_FQNOVEL,
};
use crate::endpoints::{Ctx, Params, Server};
use crate::error::{ApiError, ApiResult};

// —— 读端点 ——
const UGC_ITEM_COMMENT_PATH: &str = "/reading/ugc/novel_comment/item/v";
const UGC_PERSON_COMMENT_PATH: &str = "/reading/ugc/person_comment/list/v";
const UGC_PRAISE_LIST_PATH: &str = "/reading/ugc/praise/list/v";
const UGC_PRAISE_STATUS_PATH: &str = "/reading/ugc/praise/status/v";
const UGC_BULLET_PATH: &str = "/reading/ugc/item/bullet/comment/v";
const UGC_IDEA_STATS_PATH: &str = "/reading/ugc/idea/list/v";
const UGC_COMMENT_DETAIL_PATH: &str = "/reading/ugc/novel_comment/book_detail/v";
const UGC_ITEM_REPLY_PATH: &str = "/reading/ugc/reply/item_detail/v";
// —— 写端点 ——
const UGC_COMMENT_ADD_PATH: &str = "/reading/ugc/novel_comment/add/v";
const UGC_COMMENT_DIGG_PATH: &str = "/reading/ugc/novel_comment/digg/v";
const UGC_COMMENT_UPDATE_PATH: &str = "/reading/ugc/novel_comment/update/v";
const UGC_COMMENT_DEL_PATH: &str = "/reading/ugc/novel_comment/del/v";
const UGC_COMMENT_REPORT_PATH: &str = "/reading/ugc/novel_comment/report/v";
const UGC_REPLY_ADD_PATH: &str = "/reading/ugc/reply/add/v";
const UGC_REPLY_DEL_PATH: &str = "/reading/ugc/reply/del/v";

/// GET 通用：reading724 + 业务参数全量透传。
async fn ugc_get(ctx: &Ctx, params: &Params, path: &str) -> ApiResult<Value> {
    let mut query = reading724_params();
    for (k, v) in params.items.iter() {
        if !v.is_empty() {
            query.push((k.clone(), v.clone()));
        }
    }
    Upstream::new(ctx.up.clone())
        .json(&UpstreamRequestSpec {
            mode: UpstreamMode::DeviceSigned,
            method: Some("GET".to_string()),
            host: HOST_FQNOVEL.to_string(),
            path: path.to_string(),
            params: query,
            headers: dragon_read_headers(),
            ..Default::default()
        })
        .await
}

/// body 构造（纯函数，可测）：业务参数 → JSON 对象，纯整数转 Number。
fn build_ugc_body(params: &Params) -> Value {
    let mut map = serde_json::Map::new();
    for (k, v) in params.items.iter() {
        if v.is_empty() {
            continue;
        }
        // 只有 round-trip 一致才算纯整数（"007" 保字符串）。
        let val = match v.parse::<i64>() {
            Ok(n) if &n.to_string() == v => Value::Number(n.into()),
            _ => Value::String(v.clone()),
        };
        map.insert(k.clone(), val);
    }
    Value::Object(map)
}

/// POST 通用：reading724 query + JSON body（数字感知）。
async fn ugc_post(ctx: &Ctx, params: &Params, path: &str) -> ApiResult<Value> {
    let body = serde_json::to_vec(&build_ugc_body(params))
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Upstream::new(ctx.up.clone())
        .json(&UpstreamRequestSpec {
            mode: UpstreamMode::DeviceSigned,
            method: Some("POST".to_string()),
            host: HOST_FQNOVEL.to_string(),
            path: path.to_string(),
            params: reading724_params(),
            body: Some(body),
            headers: dragon_read_json_headers(),
            ..Default::default()
        })
        .await
}

/// 必填校验：任一为空则 BadRequest（错误信息点名第一个缺的）。
fn require(params: &Params, keys: &[&str]) -> Result<(), ApiError> {
    for k in keys {
        if params.get_str(k).is_empty() {
            return Err(ApiError::BadRequest(format!("缺少{k}参数")));
        }
    }
    Ok(())
}

// —— 读端点薄封装 ——

fn h_item_comments<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "item_id"])?;
        ugc_get(ctx, params, UGC_ITEM_COMMENT_PATH).await
    })
}

fn h_person_comments<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["user_id"])?;
        ugc_get(ctx, params, UGC_PERSON_COMMENT_PATH).await
    })
}

fn h_book_praise<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id"])?;
        ugc_get(ctx, params, UGC_PRAISE_LIST_PATH).await
    })
}

fn h_comment_praise<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["comment_id"])?;
        ugc_get(ctx, params, UGC_PRAISE_STATUS_PATH).await
    })
}

fn h_bullets<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["item_id"])?;
        ugc_get(ctx, params, UGC_BULLET_PATH).await
    })
}

fn h_idea_stats<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "item_id"])?;
        ugc_get(ctx, params, UGC_IDEA_STATS_PATH).await
    })
}

fn h_comment_detail<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id"])?;
        // service_id 上游必需（UgcCommentGroupType，缺省 Book=2；段评传 1）。
        let mut p = Params::from_pairs(params.items.clone());
        if p.get_str("service_id").is_empty() {
            p.set("service_id", "2");
        }
        ugc_get(ctx, &p, UGC_COMMENT_DETAIL_PATH).await
    })
}

fn h_item_replies<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id"])?;
        ugc_get(ctx, params, UGC_ITEM_REPLY_PATH).await
    })
}

fn h_messages<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        // msg_kind 由路由注入：comments|replies|item-replies|topic-replies|topics|posts。
        let path = match params.get_str("msg_kind").as_str() {
            "comments" => "/reading/ugc/message/book_comment_reply/v",
            "replies" => "/reading/ugc/message/book_reply_reply/v",
            "item-replies" => "/reading/ugc/message/item_reply/v",
            "topic-replies" => "/reading/ugc/message/topic_reply/v",
            "topics" => "/reading/ugc/message/topic_detail/v",
            "posts" => "/reading/ugc/message/post_comment_reply/v",
            _ => return Err(ApiError::BadRequest("未知消息类型".to_string())),
        };
        ugc_get(ctx, params, path).await
    })
}

// —— 写端点薄封装（调用方自担副作用）——

fn h_comment_add<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        // 书评/段评共用：书评传 score，段评传 comment_pos（para_index/word_pos）。
        require(params, &["book_id", "text"])?;
        ugc_post(ctx, params, UGC_COMMENT_ADD_PATH).await
    })
}

fn h_comment_digg<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id", "digg_type"])?;
        ugc_post(ctx, params, UGC_COMMENT_DIGG_PATH).await
    })
}

fn h_comment_update<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id", "text"])?;
        ugc_post(ctx, params, UGC_COMMENT_UPDATE_PATH).await
    })
}

fn h_comment_delete<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id"])?;
        ugc_post(ctx, params, UGC_COMMENT_DEL_PATH).await
    })
}

fn h_comment_report<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id"])?;
        ugc_post(ctx, params, UGC_COMMENT_REPORT_PATH).await
    })
}

fn h_reply_add<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id", "text"])?;
        ugc_post(ctx, params, UGC_REPLY_ADD_PATH).await
    })
}

fn h_reply_delete<'a>(ctx: &'a Ctx, params: &'a Params) -> BoxFuture<'a, ApiResult<Value>> {
    Box::pin(async move {
        require(params, &["book_id", "comment_id", "reply_id"])?;
        ugc_post(ctx, params, UGC_REPLY_DEL_PATH).await
    })
}

/// 注册 UGC 路由（169）。
pub fn register(s: &mut Server) {
    // 读
    s.add_route("ugc_item_comments", h_item_comments);
    s.add_route("ugc_person_comments", h_person_comments);
    s.add_route("ugc_book_praise", h_book_praise);
    s.add_route("ugc_comment_praise", h_comment_praise);
    s.add_route("ugc_bullets", h_bullets);
    s.add_route("ugc_idea_stats", h_idea_stats);
    s.add_route("ugc_comment_detail", h_comment_detail);
    s.add_route("ugc_item_replies", h_item_replies);
    s.add_route("ugc_messages", h_messages);
    // 写（副作用自担）
    s.add_route("ugc_comment_add", h_comment_add);
    s.add_route("ugc_comment_digg", h_comment_digg);
    s.add_route("ugc_comment_update", h_comment_update);
    s.add_route("ugc_comment_delete", h_comment_delete);
    s.add_route("ugc_comment_report", h_comment_report);
    s.add_route("ugc_reply_add", h_reply_add);
    s.add_route("ugc_reply_delete", h_reply_delete);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_数字感知与空值剔除() {
        let p = Params::from_pairs(vec![
            ("digg_type".into(), "1".into()),
            ("book_id".into(), "7665193065501445145".into()),
            ("comment_id".into(), "7665255343292810009".into()),
            ("score".into(), "9".into()),
            ("text".into(), "好书".into()),
            ("empty".into(), String::new()),
            ("pad".into(), "007".into()),
        ]);
        let body = build_ugc_body(&p);
        assert_eq!(body["digg_type"], Value::Number(1.into()));
        assert_eq!(body["score"], Value::Number(9.into()));
        // 纯整数 id 走 Number（Gson String 字段读 number 返回原文，双向宽容）。
        assert_eq!(body["book_id"], Value::Number(7665193065501445145u64.into()));
        assert_eq!(body["text"], "好书");
        assert!(body.get("empty").is_none(), "空值应剔除");
        assert_eq!(body["pad"], "007", "非 round-trip 整数保字符串");
        let obj = body.as_object().unwrap();
        assert_eq!(obj.len(), 6);
    }

    #[test]
    fn require_点名缺失键() {
        let p = Params::from_pairs(vec![("book_id".into(), "1".into())]);
        assert!(require(&p, &["book_id"]).is_ok());
        let err = require(&p, &["book_id", "comment_id"]).unwrap_err();
        assert!(err.to_string().contains("comment_id"), "应点名 comment_id");
    }
}
