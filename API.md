# Fanqie 评论体系 API 逆向笔记

> 来源：番茄官方 APK（com.dragon.read）dex → jadx 反编译（`UgcApiService` 等 RPC 注解接口）
> + fq 实测（`fq api` 直发，设备池 DeviceSigned 签名）。2026-12 起持续沉淀。
> 状态标记：**[fq实测]** = fq 已接通并实测；**[APK]** = 逆向所得、fq 未接；**[旧·活]** = 旧 commentapi 端点仍可用；**[旧·死]** = 已废弃。

## 0. 通用约定

- **路径版本**：注解写 `v:version/`，实际发 `v1/` 或直接 `v/`（服务端宽容，fq 两种都通过）。
- **Host**：
  - ugc 新家族：`https://api3-normal-sinfonlineb.fqnovel.com`（fq `BOOK_COMMENTS_LEGACY_HOST` 实测通）或 api5-normal 系。
  - 旧 commentapi 家族：`https://api5-normal-sinfonlineb.fqnovel.com`（HOST_FQNOVEL）。
- **签名**：`UpstreamMode::DeviceSigned`（fq 设备池），GET 用 `dragon_read_headers()`，POST JSON 用 `dragon_read_json_headers()`。
- **通用 query**（`reading724_params`）：`iid/device_id/ac/channel=1967/aid=1967/app_name=novelapp/version_code=72432/version_name=7.2.4.32/device_platform=android/os=android/ssmix=a` 等。
- **GET 传参**：`@RpcParams(true) + SerializeType.JSON` → 业务字段直接拼 query string。

## 1. 书评（Book Comment）

### 1.1 `GET /reading/ugc/novel_comment/book/v/` — 书评列表 **[fq实测]**

- fq：`GET /api/v1/books/{book_id}/reviews?count=&offset=`（v0.48.52 起，旧 commentapi/comment/list 已 [旧·死] 110001）
- Request（`GetCommentByBookIdRequest`，20 字段）：`book_id` `count` `offset` `sort` `source_type`(SourcePageType) `source` `query_type` `query_col` `hot_comment_id` `need_hot_comment` `need_traffic_topic` `is_mark_entrance` `item_count` `item_id` `max_item_count` `read_item_count` `reader_info` `second_tag_id` `session_id` `tag`
- Response：`{code, message, data: BookComment}`；`BookComment` = `comment: List<NovelComment>` + `comment_cnt` `has_more` `next_offset` `book_info` `score_cnt` `session_id` `scroll_bar` …
- 实测：《神通者》comment_cnt=65467；fq 经 `map_book_reviews` 映射回旧 `data.data_list[]` 形状。

### 1.2 `GET /reading/ugc/novel_comment/book_detail/v/` — 单条评论详情 **[APK]**

- `getCommentByCommentIdRxJava`；Request：`book_id` `comment_id` `count` `offset` `mark_id` `reply_id` `service_id` `source` `source_type`（按 comment_id 定点取评论+回复）。

### 1.3 `GET /reading/ugc/novel_comment/item/v/` — 章（item）评论 **[APK]**

- `getCommentByItemIdRxJava`；Request（10 字段）：`book_id` `item_id` `count` `offset` `need_reply` `sort`(String) `query_type` `query_col` `source` `ab_params`；Response `data: ItemComment`。
- 与 §2.1 idea/comment_list 的章评（para_index=0）功能重叠，未逐一对照。

### 1.4 其他书评周边 **[APK]**

- `GET /reading/ugc/novel_comment/rank_book/v/`（话题榜书评）、`GET /reading/ugc/novel_comment/topic/v/`（话题评论）。
- `GET /reading/ugc/person_comment/book|item|list/v/`（某用户的书评/段评/全部评论）。

## 2. 章评 / 段评（Idea 体系）★核心

### 2.1 `GET /reading/ugc/idea/comment_list/v/` — 段评/章评内容 **[fq实测]**

- fq：`GET /api/v1/chapters/{item_id}/reviews?…`（章评，para_index 缺省 0）与 `/api/v1/chapters/{item_id}/paragraphs/{n}/reviews?…`（段评）（v0.48.53 起；旧 commentapi/idea/list 为 [旧·活·降级] 只回计数 map、infos 全空）
- Request（`GetIdeaCommentListRequest`，11 字段）：
  | 字段 | 说明 |
  |---|---|
  | `book_id` | 书 id（fq 由 query 透传，必填） |
  | `item_id` | 章节 id（路由带入） |
  | `item_version` | 章内容版本 = directory 的 `version` 字段（如 `3a285e7d4f6236e3884deb26eee27078_1_eabd1bd91d3c8f3`） |
  | `para_index` | **段落序号；0=章评** |
  | `count` / `offset` | 分页 |
  | `sort` | CommentSortType：1=Hot 2=时间升 3=时间降 4=回复时间降 |
  | `query_type` | Normal=0 / Unfold=1 / Fold=2 |
  | `author_user_id` `out_showing_id` `should_not_impr` | 一般不传 |
- Response：`{code, message, data}`，`data` = `comments: List<NovelComment>` + `count`（本段总数）+ `has_more` `next_offset` `next_page_type` + **`para_src_content`（该段原文）** + `scroll_bar` `top_card` `author_info` `filter_count`。
- 实测（para_index=3）：count=1553、`comment_pos{start_para_index:3,start_word_pos:0,end_word_pos:55}`、sort=3 时间倒序生效。

### 2.2 `GET /reading/ugc/idea/list/v/` — 段评统计概览 **[APK]**

- `getParagraphIdeaListRxJava`；Request 仅 3 字段：`book_id` `item_id` `item_version`。
- 返回全章各段计数（对应旧 idea/list 的 bubble/count 形态）。fq 未接（旧端点即此功能的降级版）。

### 2.3 `GET /reading/ugc/item/bullet/comment/v/` — 气泡段评（阅读页浮动）**[APK]**

- `getBulletCommentRxJava`；Request：`count` `item_id` `offset`；Response `data: BulletCommentList` = `comments: List<BulletComment>` + `count` `has_more` `next_offset`。

### 2.4 同族其他内容形态 **[APK]**

- `GET /reading/ugc/audio/item/comment/v/`（有声书段评）、`GET /reading/ugc/comic/item/comment/v/`（漫画）。

## 3. 回复（Reply）

### 3.1 `POST /novel/commentapi/reply/list/{comment_id}/v1/` — 回复列表 **[fq实测·旧·活]**

- fq：`GET /api/v1/comments/{comment_id}/replies?group_id=&book_id=&count=`
- 旧 commentapi 家族中**仍可用**者（与 comment/list 死法不同）。返回 `{comment:{…主评论…}, replies…}`（common/content/user_info 旧形状）。

### 3.2 `GET /reading/ugc/reply/book_detail/v/` — 书评回复（新）**[APK]**

- `getBookReplyRxJava`；Request：`book_id` `group_id` `reply_id` `target_reply_id` `count` `offset` `service_id`(UgcCommentGroupType) `source_page` `source_type` `forum_book_id`。

### 3.3 `GET /reading/ugc/reply/item_detail/v/` — 段评回复（新）**[APK]**

- `getItemReplyRxJava`；Request：`book_id` `comment_id` `group_id` `reply_id` `count` `offset` `service_id` `source_page` `source_type`。
- 注：段评列表响应内嵌 `detail_reply_list`（实测 6 条回复直接可读），多数场景无需单独拉。

### 3.4 `GET /reading/ugc/reply/topic/v/` — 话题回复 **[APK]**（`getCommentReplyRxJava`）

## 4. 写操作（均 [APK]，fq 未接书评侧；短剧侧已有 playlet 系）

| 端点 | 方法 | Request 要点 |
|---|---|---|
| `POST /reading/ugc/novel_comment/add/v/` | `createNovelCommentRxJava` | 26 字段：`book_id` `item_id`? `comment_type`(NovelCommentType) `comment_pos`(ParagraphCommentPos 段定位) `para_content` `score` `service_id` `group_id` `item_version` `image_data` `check_rule` `force_create` `is_confirm_request` …（发书评/段评） |
| `POST /reading/ugc/reply/add/v/` | `createNovelCommentReplyRxJava` | 发回复 |
| `POST /reading/ugc/novel_comment/digg/v/` | `diggRxJava` | `book_id` `comment_id` `digg_type` `target_type` `service_id` |
| `POST /reading/ugc/novel_comment/del/v/` `update/v/` `report/v/` | 删/改/举报评论 | |
| `POST /reading/ugc/reply/del/v/` | 删回复 | |

- 旧写端点 fq 已接（短剧复用）：`POST /novel/commentapi/comment/add/v1/`、`/reply/add/v1/`（fq `comment_add`/`comment_reply_add`）。

## 5. 点赞状态与消息

- `GET /reading/ugc/praise/list/v/`（书的赞列表）、`GET /reading/ugc/praise/status/v/`（赞状态）、`GET /reading/ugc/praise/user/record/v/`（我的点赞记录）**[APK]**
- 消息通知 **[APK]**：`GET /reading/ugc/message/book_comment_reply|book_reply_reply|item_reply|topic_reply|topic_detail|post_comment_reply/v/`（谁回复了我）
- 作者管理 **[APK]**：`GET /reading/ugc/manager_comment/get_comments|unread|unread_count/v/`

## 6. 枚举速查（APK 反编译）

| 枚举 | 值 |
|---|---|
| `CommentSortType` | Hot=1, TimeAsc=2, TimeDesc=3, ReplyTimeDesc=4 |
| `CommentQueryType` | Normal=0, Unfold=1, Fold=2 |
| `UgcCommentGroupType`（service_id） | Item=0, **Paragraph=1, Book=2**, FakeBook=3, NewItem=4, Topic=5, OpTopic=6, Moment=7, Message=8, Bullet=9 |
| `DiggActionType` | Digg=1, UnDigg=3 |
| `DiggTargetType` | Comment=1, Reply=2, Topic=3, Video=4, PlayletComment=5 |
| `SourcePageType`（节选） | Detail=2, BookEnd=8, DetailBookCommentList=23, BookEndBookCommentList=24, BookEndForumPage=71, VideoDetail=91 |
| `comment_type`（实测） | **-513=章评, -514=段评**（NovelComment 内；0=普通评论/回复） |

## 7. NovelComment 通用条目结构（书评/段评共用，实测）

```
comment_id, text(内容), user_info{user_name,user_id,user_avatar,description,…},
digg_count, reply_count, create_timestamp, score(十分制,书评),
comment_pos{start_para_index,start_word_pos,end_para_index,end_word_pos}(段评定位),
comment_type(-513/-514/0), detail_reply_list[](内嵌回复), reply_list[],
dislike_reason_list, status, service_id, group_id, mark_id, level, …
```

## 8. fq 路由 ↔ 上游映射（现状总表）

| fq 路由 | 上游 | 状态 |
|---|---|---|
| `GET /api/v1/books/{id}/reviews` | `GET ugc/novel_comment/book/v/`（映射旧 data_list 形状） | ✅ v0.48.52 实测 |
| `GET /api/v1/books/{id}/comments` | 同上（legacy 原样透传） | ✅ 实测 |
| `GET /api/v1/chapters/{id}/reviews` | `GET ugc/idea/comment_list/v/`（para_index=0） | ✅ v0.48.53 实测 |
| `GET /api/v1/chapters/{id}/paragraphs/{n}/reviews` | 同上（para_index=n） | ✅ v0.48.53 实测 |
| `GET /api/v1/comments/{id}/replies` | `POST /novel/commentapi/reply/list/{id}/v1/` | ✅ 实测（旧·活） |
| `GET /api/v1/series/{id}/comments` + `comments/add` `digg` `replies`… | 短剧 playlet 系（commentapi + ugc digg） | ✅ 已有 |
| —（未接） | `ugc/novel_comment/item/`、`reply/book_detail|item_detail/`、`item/bullet/comment/`、`novel_comment/add|del|update|report/`、`praise/*`、`message/*`、`person_comment/*` | 📋 待接 |

## 9. 旧 commentapi 家族状态（2026-12 实测）

| 端点 | 状态 |
|---|---|
| `POST /novel/commentapi/comment/list/{id}/v1/`（书评/段评旧） | ❌ [旧·死] 全量 110001（v0.48.52 弃用） |
| `POST /novel/commentapi/idea/list/{id}/v1/`（段评旧） | ⚠️ [旧·活·降级] code:0 但 infos 全空，仅计数（v0.48.53 弃用） |
| `POST /novel/commentapi/reply/list/{id}/v1/`（回复） | ✅ [旧·活] 正常返回 |
| `POST /novel/commentapi/comment/add/v1/`、`/reply/add/v1/`（发评/回复） | ✅ fq 短剧在用 |
