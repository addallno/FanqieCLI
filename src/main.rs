mod api;
mod audio;
mod config;
mod download;
mod epub;
mod fqapi;
mod helpfile;
mod imgtool;
mod store;
mod theme;
mod tts;
mod types;
mod util;
mod workflow;

use crate::util::{CYAN, DIM, GREEN, RED, RST};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use std::path::Path;
use types::Config;

/// fq config 子命令，省并式：list 并入 get --all
#[derive(Subcommand)]
enum ConfigCmd {
    /// 查看配置详情
    Get {
        /// 点号键，如 download.format
        key: Option<String>,
        #[arg(short = 'a', long, help = "列出全部键值与说明")]
        all: bool,
    },
    /// 设置配置键
    Set {
        /// 点号键
        key: String,
        /// 新值
        value: String,
    },
    /// 删除配置键
    Unset {
        /// 点号键
        key: String,
    },
    /// 生成默认配置文件
    Init {
        #[arg(long, help = "覆盖已存在文件，含升级键说明模板")]
        force: bool,
    },
}

#[derive(Parser)]
#[command(
    name = "fq",
    version,
    about = "番茄小说下载器",
    subcommand_help_heading = "Subcommand(s)"
)]
struct Cli {
    // 仅顶层出现（不进子命令 help）；须置于子命令前：fq --catalog-url X search …
    #[arg(long, help = "搜索 API 源")]
    search_url: Option<String>,
    #[arg(long, help = "目录 API 源")]
    catalog_url: Option<String>,
    #[arg(long, help = "内容 API 源")]
    content_url: Option<String>,
    #[arg(long, global = true, help = "请求超时秒")]
    timeout: Option<u64>,
    #[arg(short = 'v', long, global = true, help = "详细日志")]
    verbose: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 搜索小说结果
    #[command(display_order = 10)]
    Search {
        #[arg(
            value_name = "key",
            help = "搜索 key",
            num_args = 1..,
            required = true
        )]
        keyword: Vec<String>,
        #[arg(short = 'p', long, default_value = "1", help = "页码")]
        page: usize,
        #[arg(short = 'D', long, help = "自动下载第 N 本结果")]
        auto: Option<usize>,
        #[arg(long, help = "仅展示搜索结果")]
        dry_run: bool,
        #[arg(short = 'o', long, help = "输出目录，仅 -D")]
        output: Option<String>,
        #[arg(short = 'j', long, help = "并发数，仅 -D")]
        jobs: Option<usize>,
        #[arg(short = 'r', long, help = "章节范围 1-50 / -5 / 10-，仅 -D")]
        range: Option<String>,
        #[arg(
            short = 't',
            long,
            value_name = "type",
            help = "输出格式: txt / epub，仅 -D"
        )]
        format: Option<String>,
        #[arg(short = 'i', long, default_value = "0", help = "请求间隔毫秒，仅 -D")]
        interval: u64,
    },
    /// 查看书籍信息
    #[command(display_order = 11)]
    #[command(subcommand_help_heading = "Subcommand(s)")]
    Info {
        #[command(subcommand)]
        cmd: InfoCmd,
    },
    /// 拉取书籍内容
    #[command(display_order = 19)]
    #[command(subcommand_help_heading = "Subcommand(s)")]
    Fetch {
        #[command(subcommand)]
        cmd: FetchCmd,
    },
    /// 管理书架
    #[command(display_order = 30)]
    #[command(subcommand_help_heading = "Subcommand(s)")]
    Shelf {
        #[command(subcommand)]
        cmd: Option<ShelfCmd>,
    },
    /// 管理登录态
    #[command(display_order = 32)]
    Login {
        /// Cookie 字符串
        cookie: Option<String>,
        /// 用当前 Cookie 请求书架验证登录态
        #[arg(long, help = "验证登录态")]
        check: bool,
        /// 清除已保存的 Cookie
        #[arg(long, help = "清除 Cookie")]
        clear: bool,
    },
    /// 查看/修改配置
    ///
    /// 键名格式：组名.键名，如 ui.status_book_style、download.format、cache.enabled；fq config get <键> 显示类型、当前值、默认值与设置示例。
    ///
    /// 输入类型：bool 用 true/false；颜色用 #RRGGBB 或命名色；路径为任意文件/目录；可选值见各键说明中 = 后内容。
    #[command(display_order = 33)]
    Config {
        #[command(subcommand)]
        cmd: Option<ConfigCmd>,
        /// 配置键，如 ui.editor
        #[arg(value_name = "Key")]
        key: Option<String>,
        /// 新值
        #[arg(value_name = "Value")]
        value: Option<String>,
        #[arg(long, help = "config init 时覆盖已存在文件")]
        force: bool,
    },
    /// 调用 fqapi 端点
    #[command(display_order = 41)]
    Api {
        #[arg(value_name = "path", help = "端点路径")]
        path: Option<String>,
        /// HTTP 方法
        #[arg(short = 'X', long, default_value = "GET", help = "HTTP 方法")]
        method: String,
        /// 追加查询参数 k=v
        #[arg(short = 'q', long = "query", value_name = "K=V", help = "查询参数")]
        query: Vec<String>,
        /// 请求体
        #[arg(short = 'd', long = "data", help = "请求体")]
        data: Option<String>,
        /// 简易 JSON 提取
        #[arg(long = "jq", help = "JSON 字段提取路径")]
        jq: Option<String>,
        /// stderr 打印 HTTP 状态码
        #[arg(long = "status", help = "stderr 打印状态码")]
        status: bool,
        /// 列出常用端点
        #[arg(long = "list", help = "列出常用端点")]
        list: bool,
    },
    /// 阅读书籍
    #[command(display_order = 34)]
    View {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(short = 'r', long, help = "章节范围 1-50 / -5 / 10-")]
        range: Option<String>,
        #[arg(short = 'e', long = "editor", help = "外部编辑器命令，只读打开当前章")]
        editor: Option<String>,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 启动 HTTP 服务
    #[command(display_order = 40)]
    Serve {
        #[arg(long, default_value = "18921", help = "监听端口")]
        port: u16,
        #[arg(long, help = "监听局域网地址")]
        lan: bool,
    },
    /// 显示版本号
    #[command(display_order = 90)]
    Version,
    /// 自定义命令
    #[command(external_subcommand)]
    Custom(Vec<String>),
}

/// 拉取书籍数据
#[derive(Subcommand)]
enum FetchCmd {
    /// 拉取小说正文
    #[command(alias = "b")]
    #[command(alias = "d")]
    Book {
        #[arg(value_name = "id|key|path", help = "id、key、已下载目录或 @shelf/组名")]
        book_id: String,
        #[arg(short = 'o', long, help = "输出目录")]
        output: Option<String>,
        #[arg(short = 'r', long, help = "章节范围 1-50 / -5 / 10-")]
        range: Option<String>,
        #[arg(short = 't', long, value_name = "type", help = "输出格式: txt / epub")]
        format: Option<String>,
        #[arg(short = 'j', long, help = "并发数")]
        jobs: Option<usize>,
        #[arg(short = 'f', long, help = "强制覆盖已存在文件")]
        force: bool,
        #[arg(short = 'i', long, default_value = "0", help = "请求间隔毫秒")]
        interval: u64,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 拉取小说音频
    #[command(alias = "a")]
    Audio {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(short = 'o', long, help = "输出目录")]
        output: Option<String>,
        #[arg(short = 'r', long, help = "章节范围 1-50 / -5 / 10-")]
        range: Option<String>,
        #[arg(short = 'j', long, help = "并发数")]
        jobs: Option<usize>,
        #[arg(short = 'f', long, help = "强制覆盖已存在文件")]
        force: bool,
        #[arg(short = 'i', long, default_value = "0", help = "请求间隔毫秒")]
        interval: u64,
        #[arg(long, help = "歌词模式 external/embed/both/off")]
        lrc: Option<String>,
        #[arg(
            short = 'T',
            long = "type",
            value_name = "类型",
            help = "来源 real|ai|tts，真人讲书/智能朗读/本地合成，互斥"
        )]
        only: Option<String>,
        #[arg(
            short = 'c',
            long = "container",
            value_name = "容器",
            help = "输出容器 m4a/mp3/ogg"
        )]
        container: Option<String>,
        #[arg(
            long,
            hide = true,
            default_value = "1",
            help = "AI 音色编号，fq info audio <id> 查可用"
        )]
        tone: usize,
        #[arg(
            long,
            hide = true,
            default_value = "zh-CN-XiaoxiaoNeural",
            help = "语音名"
        )]
        voice: String,
        #[arg(long, help = "新下载 MP3 嵌入书籍封面")]
        cover: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 拉取书籍增量更新
    #[command(alias = "u")]
    Update {
        #[arg(value_name = "id|key|path", help = "id、key、已下载目录或 @shelf/组名")]
        target: String,
        #[arg(short = 'o', long, help = "输出目录")]
        output: Option<String>,
        #[arg(short = 'r', long, help = "章节范围 1-50 / -5 / 10-")]
        range: Option<String>,
        #[arg(
            short = 'T',
            long = "type",
            value_name = "类型",
            help = "增量类别 content/audio，逗号分隔，默认全部"
        )]
        only: Option<String>,
        #[arg(short = 'j', long, help = "并发数")]
        jobs: Option<usize>,
        #[arg(short = 'f', long, help = "强制覆盖已存在文件")]
        force: bool,
        #[arg(short = 'i', long, default_value = "0", help = "请求间隔毫秒")]
        interval: u64,
    },
    /// 转换文本为语音
    // 134j：短名走 config [aliases]（原 clap alias = "t"）
    Tts {
        /// 文件、目录、内联文字，或 - 读标准输入
        #[arg(value_name = "text|path", help = "文件、目录、内联文字，- 读标准输入")]
        path: String,
        #[arg(
            long,
            default_value = "zh-CN-XiaoxiaoNeural",
            help = "Edge-TTS 语音名，如 zh-CN-XiaoxiaoNeural"
        )]
        voice: String,
        #[arg(short = 'j', long, help = "目录批量并发数：默认 1，上限 8")]
        jobs: Option<usize>,
    },
}

/// 选书序号 flag：多结果时静默取第 n 个，-n 优先于 search.mode
#[derive(clap::Args)]
struct PickArgs {
    #[arg(
        short = 'n',
        long = "nth",
        value_name = "n",
        help = "静默选取搜索第n个结果"
    )]
    nth: Option<usize>,
}

/// 查看书籍信息与发现流
/// 真子命令结构，flag 按子命令归属，通用 flag 仅 --timeout/-v。
#[derive(Subcommand)]
enum InfoCmd {
    /// 查看书籍概览
    Overview {
        /// id 或 key
        #[arg(value_name = "id|key|path", help = "id、key、目录或 @shelf/组名")]
        book_id: String,
        #[arg(short = 'r', long, help = "章节范围")]
        range: Option<String>,
        #[arg(short = 's', long, help = "显示正文预览")]
        show: bool,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 获取书籍目录
    Chapters {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(short = 'r', long, help = "章节范围")]
        range: Option<String>,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 查看完整简介
    Intro {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 查看作者资料
    Author {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 查看书评
    Comments {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 获取封面图地址
    Cover {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 查看相关推荐
    Relative {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 查看可用音色
    Audio {
        #[arg(value_name = "id|key", help = "id 或 key")]
        book_id: String,
        #[arg(long, help = "加入云端书架")]
        add: bool,
        #[command(flatten)]
        pick: PickArgs,
    },
    /// 查看首页推荐
    Recommend {
        #[arg(long, default_value = "2", help = "区块类型")]
        tab_type: u32,
        #[arg(long, default_value = "0", help = "区块索引")]
        tab_index: u32,
        #[arg(long, default_value = "0", help = "偏移")]
        offset: u32,
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
    /// 获取分类列表
    Category {
        #[arg(long, default_value = "1", help = "1 男频 / 2 女频 / 3 出版 / 4 听书")]
        tab: u32,
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
    /// 获取云端文件夹
    Folders {
        #[arg(long, value_name = "key", help = "key 过滤")]
        search: Option<String>,
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
    /// 查看阅读历史
    History {
        #[arg(long, value_name = "key", help = "key 过滤")]
        search: Option<String>,
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
    /// 查看阅读进度
    Progress {
        #[arg(long, value_name = "key", help = "key 过滤")]
        search: Option<String>,
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
    /// 查看账号信息
    User {
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
    /// 查看划线笔记
    Highlights {
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
}

/// 管理书架条目
/// 预留：查看类可加 --dump flag 打印原始结构，暂未实现。
#[derive(Subcommand)]
enum ShelfCmd {
    /// 获取书架列表
    List {
        /// 组名：指定则显示该组内书目，无参显示第一层，含未分组书与分组条目
        group: Option<String>,
        #[arg(long, help = "显示本地书架")]
        local: bool,
        #[arg(long, value_name = "key", help = "key 过滤")]
        search: Option<String>,
        #[arg(long, help = "逐本拉取作者")]
        author: bool,
        #[arg(long, help = "输出原始 JSON")]
        json: bool,
    },
    /// 把书籍添加到书架中
    Add {
        #[arg(help = "<id>:<标题> 本地 · <id> 云端")]
        book: String,
    },
    /// 把书籍移出云端书架
    Remove {
        #[arg(value_name = "id", help = "id")]
        book_id: String,
    },
    /// 移动书籍到分组
    Move {
        #[arg(value_name = "id", help = "id")]
        book_id: String,
        #[arg(help = "目标分组名")]
        group: String,
    },
    /// 检查书籍是否在书架
    Check {
        #[arg(value_name = "id", help = "id")]
        book_id: String,
    },
    /// 删除本地书架条目
    Delete {
        #[arg(help = "条目编号")]
        index: usize,
    },
    /// 下载书架中的书籍
    Download {
        #[arg(help = "条目编号")]
        index: usize,
    },
    /// 更新本地书架书籍
    Update,
}

// ===== 逐 flag 详情帮助（v0.17.0） =====

/// 详情字段标签统一用 2 字中文，渲染时按字符宽对齐。
type Field = (&'static str, &'static str);

/// 逐 flag 详情：(子命令主名, 规范长 flag, 详情)。短名经 SHORTS 归一匹配。
struct FlagDoc {
    brief: &'static str,
    takes_value: bool,
    fields: &'static [Field],
}

/// 长 flag → 短名（匹配 `-r` 与 `--range` 等价）。
const SHORTS: &[(&str, &str)] = &[
    ("--range", "-r"),
    ("--format", "-t"),
    ("--jobs", "-j"),
    ("--force", "-f"),
    ("--interval", "-i"),
    ("--auto", "-D"),
    ("--page", "-p"),
    ("--show", "-s"),
];

const FLAG_HELP: &[(&str, &str, FlagDoc)] = &[
    ("audio", "--tone", FlagDoc { brief: "AI 音色编号", takes_value: true, fields: &[
        ("类型", "整数"),
        ("取值", "默认 1；常见 1 甜美少女 · 2 清亮青叔 · 4 成熟大叔 · 5 开朗青年 · 6 温柔淑女 · 74 大叔升级 · 51 多人发音"),
        ("说明", "文字版 AI 朗读音色；各书可用集合不同"),
        ("查询", "fq info audio <id> 查看本书可用编号"),
        ("配置", "config.ini [audio] audio_tone"),
        ("示例", "fq fetch audio <id> --tone 6"),
        ("相关", "-T/--type"),
    ]}),
    ("audio", "--lrc", FlagDoc { brief: "歌词模式", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "external / embed / both / off，默认 external"),
        ("说明", "external=同名 .lrc 文件；embed=嵌入 MP3 ID3 USLT；both=两者；off=不生成"),
        ("限制", "仅音频下载路径生效；MP4 容器嵌入无效故默认 external"),
        ("示例", "fq fetch audio <id> --lrc embed"),
        ("相关", "-T/--type"),
    ]}),
    ("audio", "--type", FlagDoc { brief: "来源 real|ai|tts", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "real 真人讲书版 / ai 智能朗读 / tts 本地合成 Edge-TTS；三者互斥"),
        ("说明", "real 自动发现最热真人听书版；ai 用文字版音色配 --tone；tts 先下正文再本地合成 MP3，需 edge-tts"),
        ("示例", "fq fetch audio <id> -T real    fq fetch audio <id> -T ai --tone 6    fq fetch audio <id> -T tts"),
        ("相关", "--tone --voice -c/--container"),
        ("查询", "fq info relative <id> 查看该书真人版"),
    ]}),
    ("audio", "--container", FlagDoc { brief: "输出容器 m4a/mp3/ogg", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "m4a 保持原样 / mp3 转码 MP3 / ogg 默认 Ogg Opus"),
        ("示例", "fq fetch audio <id> -c mp3"),
    ]}),
    ("update", "--type", FlagDoc { brief: "增量类别 content/audio", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "content 正文 / audio 音频，逗号分隔多值；默认全部"),
        ("说明", "目录模式按类别过滤增量块；id 模式 -T audio 转音频工作流"),
        ("示例", "fq fetch update <目录> -T content    fq fetch update <目录> -T content,audio"),
    ]}),
    ("audio", "--voice", FlagDoc { brief: "Edge-TTS 语音名", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("默认", "zh-CN-XiaoxiaoNeural"),
        ("说明", "仅 -T tts 时生效"),
        ("示例", "fq fetch audio <id> -T tts --voice zh-CN-YunxiNeural"),
        ("相关", "-T/--type"),
    ]}),
    ("view", "--range", FlagDoc { brief: "章节范围", takes_value: true, fields: &[
        ("取值", "1-50 区间 / -5 前 5 章 / 10- 自 10 起到末尾"),
        ("说明", "缺省读全本；进度按章记忆，重入自动回位"),
    ]}),
    ("book", "--range", FlagDoc { brief: "章节范围", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "N 单章 / N-M 区间 / -M 末 M 章 / N- 自 N 起"),
        ("说明", "按目录序筛选；缺省全部章节"),
        ("示例", "fq fetch book <id> -r 1-50   fq fetch book <id> -r -5"),
        ("相关", "-t -j"),
    ]}),
    ("book", "--format", FlagDoc { brief: "输出格式", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "txt/ epub"),
        ("配置", "config.ini [download] format"),
        ("示例", "fq fetch book <id> -t epub"),
    ]}),
    ("book", "--jobs", FlagDoc { brief: "并发数", takes_value: true, fields: &[
        ("类型", "整数"),
        ("默认", "按 CPU 核数"),
        ("配置", "config.ini [download] concurrent"),
        ("示例", "fq fetch book <id> -j 4"),
    ]}),
    ("book", "--force", FlagDoc { brief: "强制覆盖", takes_value: false, fields: &[
        ("说明", "已存在文件重新下载；缺省跳过已下载章节"),
        ("示例", "fq fetch book <id> --force"),
    ]}),
    ("book", "--interval", FlagDoc { brief: "请求间隔毫秒", takes_value: true, fields: &[
        ("类型", "整数"),
        ("默认", "0"),
        ("说明", "每章请求之间的等待，限速用"),
        ("示例", "fq fetch book <id> -i 500"),
    ]}),
    ("search", "--auto", FlagDoc { brief: "自动下载第 N 本", takes_value: true, fields: &[
        ("类型", "整数"),
        ("说明", "跳过交互选择，直接下载第 N 条结果；配合 -o/-r/-t"),
        ("示例", "fq search 诡秘 -D 1"),
        ("相关", "-o -r -t"),
    ]}),
    ("search", "--page", FlagDoc { brief: "页码", takes_value: true, fields: &[
        ("类型", "整数"),
        ("默认", "1"),
        ("示例", "fq search 诡秘 -p 2"),
    ]}),
    ("search", "--range", FlagDoc { brief: "章节范围", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "同 download：N / N-M / -M / N-"),
        ("说明", "仅 -D 自动下载时生效"),
        ("示例", "fq search 诡秘 -D 1 -r 1-50"),
    ]}),
    ("search", "--format", FlagDoc { brief: "输出格式", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "txt/ epub"),
        ("说明", "仅 -D 自动下载时生效"),
        ("示例", "fq search 诡秘 -D 1 -t epub"),
    ]}),
    ("search", "--jobs", FlagDoc { brief: "并发数", takes_value: true, fields: &[
        ("类型", "整数"), ("默认", "按 CPU 核数"), ("说明", "仅 -D 自动下载时生效"),
    ]}),
    ("search", "--interval", FlagDoc { brief: "请求间隔毫秒", takes_value: true, fields: &[
        ("类型", "整数"), ("默认", "0"), ("说明", "仅 -D 自动下载时生效"),
    ]}),
    ("info", "--range", FlagDoc { brief: "章节范围", takes_value: true, fields: &[
        ("类型", "字符串"),
        ("取值", "同 download：N / N-M / -M / N-"),
        ("限制", "仅 chapters 与概览生效"),
        ("示例", "fq info chapters <id> -r 1-50"),
    ]}),
    ("info", "--show", FlagDoc { brief: "正文预览", takes_value: false, fields: &[
        ("说明", "概览前列章节附带正文"),
        ("示例", "fq info overview <id> --show"),
    ]}),
];

/// 子命令别名 → 主名。
fn canonical_sub(s: &str) -> &str {
    match s {
        "a" => "audio",
        "b" => "book",
        "d" => "book",
        "f" => "fetch",
        "i" => "info",
        "s" => "shelf",
        "u" => "update",
        "t" => "tts",
        other => other,
    }
}

/// 扫描参数找 (子命令, flag) 详情场景；未命中返回 None 交 clap。
/// 场景 a: `<cmd> <flag> --help`；场景 b: `help <cmd> <flag>`（flag 非 --help 本身）。
fn scan_flag(args: &[String]) -> Option<(String, String)> {
    if args.first().map(|s| s == "help").unwrap_or(false)
        && args.len() >= 3
        && args[2].starts_with('-')
        && args[2] != "--help"
        && args[2] != "-h"
    {
        return Some((args[1].clone(), args[2].clone()));
    }
    let i = args.iter().position(|a| a == "--help" || a == "-h")?;
    if i == 0 {
        return None;
    }
    let flag = &args[i - 1];
    if !flag.starts_with('-') || flag == "--help" || flag == "-h" {
        return None;
    }
    let sub = if i >= 2 && !args[i - 2].starts_with('-') && args[i - 2] != "help" {
        args[i - 2].clone()
    } else {
        args.iter().find(|a| !a.starts_with('-'))?.clone()
    };
    Some((sub, flag.clone()))
}

/// 查 flag 详情表（主名 + 长短名归一）。
fn find_flag_doc(sub: &str, flag: &str) -> Option<&'static FlagDoc> {
    let sub = canonical_sub(sub);
    FLAG_HELP
        .iter()
        .find(|e| {
            e.0 == sub && {
                e.1 == flag
                    || SHORTS
                        .iter()
                        .any(|(long, short)| *long == e.1 && *short == flag)
            }
        })
        .map(|e| &e.2)
}

/// 格式化渲染单条 flag 详情（标签 2 字对齐）。
fn render_flag(sub: &str, flag: &str, d: &FlagDoc) {
    let name = flag.trim_start_matches('-').to_uppercase();
    let usage = if d.takes_value {
        format!("{flag} <{name}>")
    } else {
        flag.to_string()
    };
    crate::emit_line(&format!("  {usage}  {}", d.brief));
    let path = match sub {
        "book" | "audio" | "update" | "tts" => format!("fetch {sub}"),
        _ => sub.to_string(),
    };
    crate::emit_line(&format!(
        "  {DIM}Subcommand fq {path} · 优先级 flag > config{RST}"
    ));
    crate::emit_line("");
    for (k, v) in d.fields {
        crate::emit_line(&format!("    {k:<4}  {v}"));
    }
}

/// 逐 flag / config 键详情拦截：命中则渲染并退出；未交 clap。
fn try_flag_help() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some((sub, flag)) = scan_flag(&args) {
        if let Some(doc) = find_flag_doc(&sub, &flag) {
            render_flag(&sub, &flag, doc);
            std::process::exit(0);
        }
    }
    if let Some(key) = scan_config_key(&args) {
        if crate::config::key_help(&key) {
            std::process::exit(0);
        }
    }
}

/// config 键详情：`fq config <key> --help`（尾段模糊匹配；多命中列候选）。
fn scan_config_key(args: &[String]) -> Option<String> {
    if args.first().map(|s| s != "config").unwrap_or(true) {
        return None;
    }
    if !args.iter().any(|a| a == "--help" || a == "-h") {
        return None;
    }
    args.iter().skip(1).find(|a| !a.starts_with('-')).cloned()
}

// ===== 子命令 help 自定义渲染（子项缩进，v0.26.1） =====

/// 子项归属：(父 flag 长名, 子 flag 长名列表)。子项在 Options 中缩进 +2 挂父下，不独立成行。
pub(crate) const SUBITEMS: &[(&str, &[&str])] = &[("ai", &["tone"]), ("tts", &["voice"])];

/// 子命令 help 请求：`<path...> --help|-h` 或 `help <path...>`；返回子命令路径。
/// 路径中含非子命令 token（如未知 flag）时不拦截，交 clap / flag 详情。
fn sub_help_requested(args: &[String]) -> Option<Vec<String>> {
    let toks: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    // `help -h` / `help --help` = help 子命令自身的帮助（内置 help 不在 find_subcommand 注册表）
    if toks.len() == 2 && toks[0] == "help" && (toks[1] == "-h" || toks[1] == "--help") {
        return Some(vec!["help".to_string()]);
    }
    let path: &[&str] = if toks.first() == Some(&"help") {
        &toks[1..]
    } else {
        match toks.last() {
            Some(&"--help") | Some(&"-h") => &toks[..toks.len() - 1],
            _ => return None,
        }
    };
    if path.is_empty() {
        return None;
    }
    let mut cur = Cli::command();
    for t in path {
        let next = cur.find_subcommand(t)?.clone();
        cur = next;
    }
    Some(path.iter().map(|s| s.to_string()).collect())
}

/// flag 右列说明：help 首行 + `[default: ...]` 后缀；-h/-V 给中文文案。
fn flag_help_text(a: &clap::Arg) -> String {
    match a.get_long() {
        Some("help") => return "查看帮助".to_string(),
        Some("version") => return "显示版本".to_string(),
        _ => {}
    }
    let help = a
        .get_help()
        .or_else(|| a.get_long_help())
        .map(|h| h.to_string())
        .unwrap_or_default();
    let first = help.lines().next().unwrap_or("").trim().to_string();
    match a.get_default_values().first() {
        Some(d) if !first.is_empty() => format!("{} [default: {}]", first, d.to_string_lossy()),
        Some(d) => format!("[default: {}]", d.to_string_lossy()),
        None => first,
    }
}

/// Options 行集：(左列, 说明)。子项缩进 +2 紧跟父 flag，隐藏 flag 除非是子项否则跳过。
fn option_rows(cmd: &clap::Command) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for a in cmd.get_arguments() {
        if a.is_positional() {
            continue;
        }
        let long = a.get_long().unwrap_or("");
        // 114：仅当 parent 是本 cmd 真实 flag 时才把 child 当子行跳过——
        // 无 long="ai"/"tts" 父 arg 的命令（如 fetch tts）voice 不再被误吞
        let is_sub = SUBITEMS.iter().any(|(parent, ch)| {
            ch.contains(&long) && cmd.get_arguments().any(|pa| pa.get_long() == Some(*parent))
        });
        if is_sub {
            continue;
        }
        if a.is_hide_set() {
            continue;
        }
        rows.push((crate::helpfile::arg_left(a), flag_help_text(a)));
        for (parent, children) in SUBITEMS {
            if *parent != long {
                continue;
            }
            for c in cmd.get_arguments() {
                if let Some(cl) = c.get_long() {
                    if children.contains(&cl) {
                        rows.push((
                            format!("  {}", crate::helpfile::arg_left(c)),
                            flag_help_text(c),
                        ));
                    }
                }
            }
        }
    }
    rows
}

/// 两列对齐输出行集：左列最大宽 + 2 为说明列。
fn emit_rows(rows: &[(String, String)]) {
    if rows.is_empty() {
        return;
    }
    // 134g：左列（flag/占位）=标识类上 CYAN；padding 按可见宽（左列当前无 ANSI）
    let width = rows
        .iter()
        .map(|(l, _)| l.chars().count())
        .max()
        .unwrap_or(0)
        + 2;
    for (left, help) in rows {
        let pad = width.saturating_sub(left.chars().count());
        crate::emit_line(&format!("{left}{}{help}", " ".repeat(pad)));
    }
}

/// Options 段（子项缩进挂父下）+ 顶层 global flag（--timeout/-v 等）。
fn render_options(cmd: &clap::Command) {
    let mut rows = option_rows(cmd);
    for a in Cli::command().get_arguments() {
        let Some(long) = a.get_long() else { continue };
        if !a.is_global_set() {
            continue;
        }
        if rows.iter().any(|(l, _)| l.contains(&format!("--{long}"))) {
            continue;
        }
        rows.push((crate::helpfile::arg_left(a), flag_help_text(a)));
    }
    if rows.iter().all(|(l, _)| !l.contains("--help")) {
        rows.push(("  -h, --help ".to_string(), "查看帮助".to_string()));
    }
    crate::emit_line("Option(s):");
    emit_rows(&rows);
}

/// Arguments 段：位置参数两列对齐。
fn render_pos_args(cmd: &clap::Command) {
    let rows: Vec<(String, String)> = cmd
        .get_positionals()
        .filter(|a| !a.is_hide_set())
        .map(|a| {
            let name = a
                .get_value_names()
                .and_then(|v| v.first())
                .map(|s| s.to_string())
                .unwrap_or_else(|| a.get_id().to_string());
            let ph = if a.is_required_set() {
                format!("<{name}> ")
            } else {
                format!("[{name}] ")
            };
            (format!("  {ph}"), flag_help_text(a))
        })
        .collect();
    if rows.is_empty() {
        return;
    }
    crate::emit_line("Arguments:");
    emit_rows(&rows);
}

/// Commands 段：子命令名 + 一句话目的（跳过 clap 自动 help 子命令）。
fn render_commands(cmd: &clap::Command) {
    let subs: Vec<&clap::Command> = cmd
        .get_subcommands()
        .filter(|s| s.get_name() != "help" && !s.is_hide_set())
        .collect();
    if subs.is_empty() {
        return;
    }
    crate::emit_line("Subcommand(s):");
    let width = subs
        .iter()
        .map(|s| s.get_name().chars().count())
        .max()
        .unwrap_or(0)
        + 2;
    for s in subs {
        let about = s.get_about().map(|a| a.to_string()).unwrap_or_default();
        let first = about.lines().next().unwrap_or("").trim();
        let name = s.get_name();
        let pad = width.saturating_sub(name.chars().count());
        crate::emit_line(&format!("  {name}{}{first}", " ".repeat(pad)));
    }
}

/// 自定义子命令 help：about / Usage / Arguments / Subcommands / Options（子项缩进）/ 尾部。
fn render_sub_help(path: &[String], examples: bool) {
    // help 子命令自身：clap 内置 help 不在 find_subcommand 注册表，手写渲染。
    if path.len() == 1 && path[0] == "help" {
        // m275：顶部不重复父级简短描述
        crate::emit_line("Usage: fq help [subcommands]");
        crate::emit_line("");
        crate::emit_line("Arguments:");
        crate::emit_line("  subcommands   显示关于该命令及其选项的帮助");
        crate::emit_line("");
        render_commands(&Cli::command());
        crate::emit_line("");
        crate::emit_line("Option(s):");
        crate::emit_line("  -h, --help   查看帮助");
        let tail = help_tail_text("help", examples);
        if !tail.is_empty() {
            crate::emit_line("");
            for l in tail.lines() {
                crate::emit_line(l);
            }
        }
        return;
    }
    let mut cmd = Cli::command();
    for t in path {
        cmd = cmd.find_subcommand(t).expect("path validated").clone();
    }
    // 114⑥：有 long_about 全量渲染（键名格式/输入类型等长段），否则 about 首行。
    // m275：首行=父级对该命令的简短描述（上级已有），详细 help 顶部不再重复；
    // long_about 其余段落=行为逻辑详细说明，保留。
    let text = match cmd.get_long_about() {
        Some(l) => l.to_string(),
        None => cmd
            .get_about()
            .map(|a| a.to_string())
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string(),
    };
    let body: Vec<&str> = text.lines().skip(1).collect();
    let body = body.join("\n");
    let body = body.trim_start_matches('\n');
    if !body.is_empty() {
        for l in body.lines() {
            crate::emit_line(l);
        }
        crate::emit_line("");
    }
    let usage = crate::helpfile::usage_of(&cmd, &path.join(" "));
    crate::emit_line(&format!("Usage: {usage}"));
    crate::emit_line("");
    let pos: Vec<&clap::Arg> = cmd.get_positionals().filter(|a| !a.is_hide_set()).collect();
    if !pos.is_empty() {
        render_pos_args(&cmd);
        crate::emit_line("");
    }
    if cmd.has_subcommands() {
        render_commands(&cmd);
        crate::emit_line("");
    }
    render_options(&cmd);
    let tail = help_tail_text(path.last().map(|s| s.as_str()).unwrap_or(""), examples);
    if !tail.is_empty() {
        crate::emit_line("");
        for l in tail.lines() {
            crate::emit_line(l);
        }
    }
}

// ===== 顶层分组 help（v0.24.0，49④） =====

/// 顶层分组：(组名, 子命令)。clap 模板无分组能力，手写渲染（FLAG_HELP 先例）。
const TOP_GROUPS: &[(&str, &[&str])] = &[
    ("查询", &["search", "info"]),
    ("下载", &["fetch"]),
    ("管理", &["shelf", "view", "login", "config"]),
    ("服务", &["serve", "api"]),
    ("其他", &["version", "help"]),
];

/// 顶层选项段（硬编码；子命令 about 从 Cli::command() 内省，避免双份维护）。
const TOP_OPTIONS: &[(&str, &str)] = &[
    ("      --search-url <SEARCH_URL>", "搜索 API 源"),
    ("      --catalog-url <CATALOG_URL>", "目录 API 源"),
    ("      --content-url <CONTENT_URL>", "内容 API 源"),
    ("      --timeout <TIMEOUT>", "请求超时秒"),
    ("  -v, --verbose", "详细日志"),
    ("  -h, --help", "查看帮助"),
    ("  -V, --version", "显示版本"),
];

/// 顶层 help 请求判定：裸调用 / --help / -h / help，且尚未出现子命令。
/// `fq search --help`、`fq help search` 等仍交 clap。
fn top_help_requested(args: &[String]) -> bool {
    if args.is_empty() {
        return true;
    }
    if args.len() == 1 && args[0] == "help" {
        return true;
    }
    let mut saw_sub = false;
    for a in args {
        if a == "--help" || a == "-h" {
            return !saw_sub;
        }
        if !a.starts_with('-') {
            saw_sub = true;
        }
    }
    false
}

/// 无样式的根命令，供 help.txt 生成（纯文本）。
pub(crate) fn cli_command() -> clap::Command {
    Cli::command()
}

/// clap help 段落标题（Usage/Arguments/Options/Commands）统一加粗 + 下划线。
/// m1403③：help 全量去彩（用户：shelf 帮助不要彩色）——clap 默认样式（无 BOLD/下划线）。
fn with_help_styles(cmd: clap::Command) -> clap::Command {
    cmd.mut_subcommands(with_help_styles)
}

/// 手写顶层 help：子命令按分类顺序平铺（不显示分组标题）+ Options（优先级尾行 m0117 移除）。
fn render_top_help() {
    let cmd = Cli::command();
    crate::emit_line("fq — 番茄小说下载器");
    crate::emit_line("");
    crate::emit_line("  用法: fq <Subcommand(s)> [Option(s)]");
    crate::emit_line("");
    crate::emit_line("Subcommand(s):");
    // 分类只决定顺序，不再打印组名（用户：按顺序列出即可，看得出用途）
    for (_, subs) in TOP_GROUPS {
        for s in *subs {
            let pad = 9usize.saturating_sub(s.chars().count());
            crate::emit_line(&format!("  {s}{}{}", " ".repeat(pad), sub_about(&cmd, s)));
        }
    }
    crate::emit_line("");
    crate::emit_line("Option(s):");
    for (flag, about) in TOP_OPTIONS {
        crate::emit_line(&format!("  {flag}  {about}"));
    }
}

/// 子命令 about 内省（取首行）；clap 自动 help 子命令 build 前取不到，兜底中文。
fn sub_about(cmd: &clap::Command, name: &str) -> String {
    let about = cmd
        .find_subcommand(name)
        .and_then(|c| c.get_about())
        .map(|a| a.to_string())
        .unwrap_or_default();
    let first = about.lines().next().unwrap_or("").to_string();
    if first.is_empty() && name == "help" {
        "查看帮助".into()
    } else {
        first
    }
}

/// help 底部附加段：(子命令名, 附加说明, 示例)。示例受 config `ui.help_examples` 控制。
/// 附加说明不写"flag 详情/配置键"类内容（用户明确：帮助里不教用 help、不列配置键）。
const HELP_TAILS: &[(&str, &str, &str)] = &[
    ("search", "", "Examples:\n  fq search 诡秘之主\n  fq search 诡秘 -D 1"),
    ("info", "",
     "Examples:\n  fq info overview <id>\n  fq info chapters <id> -r 1-50\n  fq info overview <id> --add\n  fq info recommend\n  fq info category --tab 1\n  fq info progress --search 词\n  fq info overview <id>"),
    ("fetch", "",
     "Examples:\n  fq fetch book <id> -r 1-50\n  fq fetch audio <id> -T real\n  fq fetch update <目录>"),
    ("book", "", "Examples:\n  fq fetch book <id> -r 1-50 -t epub"),
    ("view", "", "Examples:\n  fq view 诡秘之主\n  fq view 7185478854738185271 -r 1-50"),
    ("audio", "",
     "Examples:\n  fq fetch audio <id> -T real\n  fq fetch audio <id> -T ai --tone 6\n  fq fetch audio 诡秘之主 -T ai\n  fq fetch audio <id> -c mp3"),
    ("update", "", "Examples:\n  fq fetch update <目录>\n  fq fetch update <目录> -T content\n  fq fetch update <id> -r 1-50"),
    ("tts", "", "Examples:\n  fq fetch tts book.txt"),
    ("shelf", "",
     "Examples:\n  fq shelf list\n  fq shelf list 已读\n  fq shelf list --local\n  fq shelf add <id>:<标题>\n  fq shelf add <id>\n  fq shelf move <id> 已读\n  fq shelf download 1"),
    ("login", "",
     "Examples:\n  fq login '<Cookie>'\n  fq login --check"),
    ("config", "",
     "Examples:\n  fq config init\n  fq config --list\n  fq config info.top_chapters 20"),
    ("api", "", "Examples:\n  fq api /api/v1/search -q query=诡秘 -q tab_type=3\n  fq api /api/v1/books/123 --jq data.book_name"),
    ("serve", "", ""),
];

/// help 尾部文本（conf 恒开 + examples 开关；Examples 标题套 TITLE 样式）。clap 与自定义渲染共用。
fn help_tail_text(name: &str, examples: bool) -> String {
    let Some((_, conf, ex)) = HELP_TAILS.iter().find(|e| e.0 == name) else {
        return String::new();
    };
    let mut tail = String::new();
    if !conf.is_empty() {
        tail.push_str(conf);
    }
    if examples && !ex.is_empty() {
        if !tail.is_empty() {
            tail.push_str("\n\n");
        }
        tail.push_str(ex);
    }
    tail // m1403③ 去彩后原 replace 恒等，直接返回
}

/// 注入 help 底部（clap 路径）：配置对应段恒开；示例段受 `ui.help_examples` 控制（false 关闭）。
fn apply_help_tails(cmd: &mut clap::Command, examples: bool) {
    let set_tail = |c: &mut clap::Command, name: &str| {
        let tail = help_tail_text(name, examples);
        if !tail.is_empty() {
            let old = std::mem::replace(c, clap::Command::new("_"));
            *c = old.after_help(tail);
        }
    };
    set_tail(cmd, "");
    for sub in cmd.get_subcommands_mut() {
        let n = sub.get_name().to_string();
        set_tail(sub, &n);
    }
}

#[tokio::main]
async fn main() {
    // 逐 flag / config 键详情：在 clap 解析前拦截（`fq audio --tone --help` 等四场景）
    try_flag_help();
    let mut cmd = with_help_styles(Cli::command());
    let mut cfg = Config::load();
    if !cfg.ui_color {
        std::env::set_var("NO_COLOR", "1");
    }
    apply_help_tails(&mut cmd, cfg.ui_help_examples);
    crate::util::init_color();
    // 顶层分组 help 拦截：裸调用/--help/help（子命令级 help 仍走 clap）
    let top_args: Vec<String> = std::env::args().skip(1).collect();
    if top_help_requested(&top_args) {
        render_top_help();
        return;
    }
    if let Some(path) = sub_help_requested(&top_args) {
        render_sub_help(&path, cfg.ui_help_examples);
        return;
    }
    // 132o：clap MissingSubcommand 错误的 [subcommands: …] 列表含别名（不可配置）——
    // 拦截后自渲染：主名列表（与「未知命令」同源 TOP_GROUPS）+ 我们的用法行
    // 134j：顶层短别名预处理——argv[1] 查 config [aliases] 表替换（表由 config 说了算）
    let mut argv: Vec<String> = std::env::args().collect();
    if argv.len() >= 2 {
        if let Some(full) = cfg.aliases.get(&argv[1]) {
            argv[1] = full.clone();
        }
    }
    let matches = match cmd.try_get_matches_from(argv) {
        Ok(m) => m,
        Err(e) if e.kind() == clap::error::ErrorKind::MissingSubcommand => {
            eprintln!("  {RED}err{RST} 缺少子命令");
            let all: Vec<&str> = TOP_GROUPS
                .iter()
                .flat_map(|(_, subs)| subs.iter().copied())
                .collect();
            eprintln!("  可用命令: {}", all.join(", "));
            eprintln!("  用法: fq <Subcommand(s)> [Option(s)]");
            std::process::exit(2);
        }
        Err(e) => e.exit(),
    };
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    cfg.apply_cli_overrides(
        cli.search_url.as_deref(),
        cli.catalog_url.as_deref(),
        cli.content_url.as_deref(),
    );
    if let Some(to) = cli.timeout {
        cfg.timeout = to;
    }
    cfg.ensure_dirs();
    cfg.validate();
    Config::save_default(false).ok(); // 启动自动 init：永不覆盖
    crate::helpfile::ensure_help_file();

    // 全局 -v：core 日志 stderr 镜像 + workflow 请求详情（日志默认静默，仍落盘 rust.log）
    let verbose = cli.verbose || cfg.verbose;
    fqapi_core::core_log::set_console(verbose);
    // 进度条运行期间日志走 util::note（清行/重画），避免拼在进度行尾部造成双行残留
    fqapi_core::core_log::set_console_hook(crate::util::note);

    match cli.cmd {
        Cmd::Search {
            keyword,
            page,
            auto,
            dry_run,
            output,
            jobs,
            range,
            format,
            interval,
        } => {
            // 12h：多词无引号 join（shell 分词场景）+ 清洗 crumb 前缀回粘
            //（用户复制 `@search:Die Verwandlung` 粘贴 → 分词首词 `@search:Die`
            // → 双前缀+截断；strip 后幂等）
            let keyword = keyword.join(" ");
            let keyword = keyword.trim_start_matches("@search:").trim().to_string();
            workflow::search::run(
                &keyword,
                page,
                output.as_deref(),
                jobs,
                range.as_deref(),
                format.as_deref(),
                verbose,
                auto,
                dry_run,
                interval,
                &cfg,
            )
            .await
        }
        Cmd::Info { cmd } => dispatch_info(cmd, verbose, &cfg).await,
        Cmd::Fetch { cmd } => match cmd {
            FetchCmd::Book {
                book_id,
                output,
                range,
                format,
                jobs,
                force,
                interval,
                pick,
            } => {
                dispatch_download(
                    book_id, output, range, format, jobs, force, verbose, interval, pick.nth, &cfg,
                )
                .await
            }
            FetchCmd::Audio {
                book_id,
                output,
                range,
                tone,
                lrc,
                jobs,
                force,
                interval,
                only,
                container,
                voice,
                cover,
                pick,
            } => {
                dispatch_audio(
                    book_id,
                    output,
                    range,
                    tone,
                    lrc,
                    jobs,
                    force,
                    verbose,
                    interval,
                    only.as_deref(),
                    container.as_deref(),
                    &voice,
                    cover,
                    pick.nth,
                    &cfg,
                )
                .await
            }
            FetchCmd::Update {
                target,
                output,
                range,
                only,
                jobs,
                force,
                interval,
            } => {
                dispatch_update(
                    target, output, range, only, jobs, force, verbose, interval, &cfg,
                )
                .await
            }
            FetchCmd::Tts { path, voice, jobs } => {
                dispatch_tts(path, &voice, jobs, verbose, &cfg).await
            }
        },
        Cmd::Shelf { cmd } => workflow::shelf::run(cmd, &cfg).await,
        Cmd::View {
            book_id,
            range,
            editor,
            pick,
        } => {
            // -e 优先级最高：覆盖 config ui.editor（87）
            let mut cfg = cfg.clone();
            if let Some(e) = editor {
                cfg.ui_editor = e;
            }
            // 132l：View 流终到 reader——navui 选中后保留 alt 会话交接（消主屏闪现）；
            // 所有出口统一 release 兜底（run 内早退也已各自 release）。
            crate::util::tui_session_keep(true);
            // 132a（m0401 ①②）：本地路径（文件/目录/~）→ 本地书源
            if let Some(p) = crate::util::local_path(&book_id) {
                workflow::read::run_local(&p, range.as_deref(), &cfg).await;
                crate::util::tui_session_release();
                return;
            }
            // 146：返回上级循环——Back 时重放原始 target 重现 search/navui；
            // 纯 id/N_ 直开无 UI → src=None（read 内 ← 提示不退，防重放死循环）；
            // -n 直取 Back 时置 None（回完整列表而非再跳同本）。
            let t0 = book_id.trim().to_string();
            let has_ui = !(t0.chars().all(|c| c.is_ascii_digit()) && t0.len() >= 10)
                && !t0.starts_with("N_");
            let target = t0;
            let mut nth = pick.nth;
            loop {
                let Some((id, title_hint)) =
                    resolve_book_id(target.clone(), &cfg, verbose, nth).await
                else {
                    crate::util::tui_session_release();
                    return;
                };
                let src = has_ui.then(|| target.clone());
                match workflow::read::run(&id, range.as_deref(), &cfg, title_hint.as_deref(), src)
                    .await
                {
                    workflow::read::ReadExit::Quit => break,
                    workflow::read::ReadExit::Back => {
                        nth = None; // 回完整列表（146）
                    }
                }
            }
            crate::util::tui_session_release();
        }
        Cmd::Login {
            cookie,
            check,
            clear,
        } => workflow::account::login(cookie, check, clear).await,
        Cmd::Config {
            cmd,
            key,
            value,
            force,
        } => match cmd {
            Some(ConfigCmd::Get { key, all }) => crate::config::run_get(key, all),
            Some(ConfigCmd::Set { key, value }) => crate::config::run_set(key, value),
            Some(ConfigCmd::Unset { key }) => crate::config::run_unset(key),
            Some(ConfigCmd::Init { force }) => crate::config::run_init(force),
            None => crate::config::run_cmd(key, value, force), // 位置式 fq config <key> [value]
        },
        Cmd::Api {
            path,
            method,
            query,
            data,
            jq,
            status,
            list,
        } => run_api(path, method, query, data, jq, status, list).await,
        Cmd::Serve { port, lan } => run_serve(port, lan).await,
        Cmd::Version => println!("fq {}", env!("CARGO_PKG_VERSION")),
        Cmd::Custom(args) => dispatch_custom(args, &cfg),
    }
}

fn dispatch_custom(args: Vec<String>, cfg: &Config) {
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("");
    // 110：旧顶层命令已移入 fetch 组，给迁移提示（不进 Custom 模板）
    let moved = match cmd {
        "download" => Some("book"),
        "audio" => Some("audio"),
        "update" => Some("update"),
        "tts" => Some("tts"),
        _ => None,
    };
    if let Some(t) = moved {
        eprintln!("  {RED}err{RST} 已移除：fq {cmd} → fq fetch {t}（--help 看用法）");
        std::process::exit(2);
    }
    if let Some(template) = cfg.custom_commands.get(cmd) {
        let rest: Vec<&str> = args[1..].iter().map(|s| s.as_str()).collect();
        let cmd_str = if rest.is_empty() {
            template.clone()
        } else {
            let mut s = template.clone();
            for arg in &rest {
                s = s.replacen("{}", arg, 1);
            }
            s
        };
        if cfg.verbose {
            eprintln!("  [verbose] exec: {}", cmd_str);
        }
        match std::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd_str)
            .output()
        {
            Ok(out) => {
                print!("{}", String::from_utf8_lossy(&out.stdout));
                if !out.status.success() {
                    eprintln!("  {RED}err{RST} 退出码 {}", out.status);
                }
            }
            Err(e) => eprintln!("  {RED}err{RST} 执行失败: {}", e),
        }
        return;
    }
    eprintln!("  {RED}err{RST} 未知命令: {}", cmd);
    let all: Vec<&str> = TOP_GROUPS
        .iter()
        .flat_map(|(_, subs)| subs.iter().copied())
        .collect();
    eprintln!("  可用命令: {}", all.join(", "));
}

/// info 子命令分发：书籍 section 走 workflow::info::run；发现流/个人数据各走原入口。
async fn dispatch_info(cmd: InfoCmd, verbose: bool, cfg: &Config) {
    let vb = verbose || cfg.verbose;
    match cmd {
        InfoCmd::Recommend {
            tab_type,
            tab_index,
            offset,
            json,
        } => workflow::discover::recommend(tab_type, tab_index, offset, json, cfg).await,
        InfoCmd::Category { tab, json } => workflow::discover::category(tab, json, cfg).await,
        InfoCmd::Folders { search, json } => {
            workflow::account::read_section("folders", json, search.as_deref()).await
        }
        InfoCmd::History { search, json } => {
            workflow::account::read_section("history", json, search.as_deref()).await
        }
        InfoCmd::Progress { search, json } => {
            workflow::account::read_section("progress", json, search.as_deref()).await
        }
        InfoCmd::User { json } => workflow::account::read_section("user", json, None).await,
        InfoCmd::Highlights { json } => {
            workflow::account::read_section("highlights", json, None).await
        }
        book => dispatch_info_book(book, vb, cfg).await,
    }
}

/// 书籍类 info 子命令：统一映射到 workflow::info::run 的 section。
async fn dispatch_info_book(cmd: InfoCmd, vb: bool, cfg: &Config) {
    let (id, section, range, show, add, nth) = match cmd {
        InfoCmd::Overview {
            book_id,
            range,
            show,
            add,
            pick,
        } => (book_id, None, range, show, add, pick.nth),
        InfoCmd::Chapters {
            book_id,
            range,
            add,
            pick,
        } => (book_id, Some("chapters"), range, false, add, pick.nth),
        InfoCmd::Intro { book_id, add, pick } => {
            (book_id, Some("intro"), None, false, add, pick.nth)
        }
        InfoCmd::Author { book_id, add, pick } => {
            (book_id, Some("author"), None, false, add, pick.nth)
        }
        InfoCmd::Comments { book_id, add, pick } => {
            (book_id, Some("comments"), None, false, add, pick.nth)
        }
        InfoCmd::Cover { book_id, add, pick } => {
            (book_id, Some("cover"), None, false, add, pick.nth)
        }
        InfoCmd::Relative { book_id, add, pick } => {
            (book_id, Some("relative"), None, false, add, pick.nth)
        }
        InfoCmd::Audio { book_id, add, pick } => {
            (book_id, Some("audio"), None, false, add, pick.nth)
        }
        _ => return,
    };
    // id 位支持 key 交互选书（纯数字/作者 id 原样，同 download/audio；-n 指定序号最高优先）
    let Some((id, _)) = resolve_book_id(id, cfg, vb, nth).await else {
        return;
    };
    workflow::info::run(&id, section, range.as_deref(), show, vb, cfg).await;
    if add {
        workflow::account::add_book(&id).await;
    }
}

/// 选书：纯数字（≥10 位，book_id/item_id/uid）或作者 id（N_数字）视为 id 原样，
/// 否则关键词交互选书并自动加书架（download/audio/info 共用）
/// 解析 TARGET → (book_id, 关键词搜索命中的书名 hint)。数字/N_ 直传无 hint；
/// 关键词走 search::pick，命中书名一并带回（103⑰：详情接口失败时 view 标题兜底）。
/// 12m：`@latest[:域]`——域最新书 → (id, title)。域：history（默认，最近读）/shelf/search。
/// history/shelf=服务端列表首条；search=本地搜索历史首词再走 pick 选书。
async fn alias_latest(
    domain: &str,
    nth: Option<usize>,
) -> Result<crate::workflow::account::ShelfTarget, String> {
    use crate::workflow::account::ShelfTarget;
    match domain {
        "history" | "shelf" => {
            let list = crate::workflow::account::alias_list(domain).await?;
            let (id, title) = nth
                .and_then(|n| list.get(n - 1))
                .or_else(|| list.first())
                .ok_or_else(|| format!("{domain} 为空"))?;
            Ok(ShelfTarget::Book {
                id: id.clone(),
                name: if title.is_empty() {
                    id.clone()
                } else {
                    title.clone()
                },
            })
        }
        "search" => {
            // 12m：最近搜索选中的书直接返回（非 tty 也能用）
            let e = crate::store::searches_latest().ok_or("无搜索历史（先搜一次）")?;
            Ok(ShelfTarget::Book {
                id: e.id,
                name: e.title,
            })
        }
        other => Err(format!(
            "不支持的别名域 @{other}（可用：history/shelf/search）"
        )),
    }
}

/// 12m：`@history`——历史书列表选书（TUI；nth=取第 n 条；非 tty 回退 -n）。
/// history 服务端无书名 → title 用 book_id 显示。
async fn alias_history(
    cfg: &Config,
    nth: Option<usize>,
) -> Result<crate::workflow::account::ShelfTarget, String> {
    use crate::workflow::account::ShelfTarget;
    let list = crate::workflow::account::alias_list("history").await?;
    if list.is_empty() {
        return Err("历史为空".into());
    }
    let books: Vec<crate::types::Book> = list
        .iter()
        .map(|(id, t)| crate::types::Book {
            book_id: id.clone(),
            title: if t.is_empty() { id.clone() } else { t.clone() },
            author: String::new(),
            score: String::new(),
            category: String::new(),
            abstract_: String::new(),
            status: 0,
        })
        .collect();
    if let Some(n) = nth {
        let b = books
            .get(n - 1)
            .ok_or_else(|| format!("历史共 {} 本，-n {n} 越界", books.len()))?;
        return Ok(ShelfTarget::Book {
            id: b.book_id.clone(),
            name: b.title.clone(),
        });
    }
    if crate::workflow::navui::available() {
        let th = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
        let src = crate::workflow::search::SearchResults::new("@history", books.clone(), 1);
        src.prefetch_titles(); // 165：无名书后台联网补名——进 TUI 后左栏渐进点亮
        match crate::workflow::navui::run(&src, &[], &th) {
            Some(crate::workflow::navui::Item::Leaf { value, .. }) => {
                let title = books
                    .iter()
                    .find(|b| b.book_id == value)
                    .map(|b| b.title.clone())
                    .unwrap_or_default();
                return Ok(ShelfTarget::Book {
                    id: value,
                    name: title,
                });
            }
            _ => return Err("取消".into()),
        }
    }
    Err(format!(
        "历史 {} 本且非交互终端 · 用 -n <n> 指定序号",
        books.len()
    ))
}

/// 126②（m@171@）：组名不匹配时按 @shelf 路径末段书名解析（download/audio/update 只接书名）。
/// 组存在但为空 → 不吞原错误；命中单本 → Some(id)。
async fn shelf_book_fallback(target: &str, cfg: &Config, nth: Option<usize>) -> Option<String> {
    let at = crate::util::parse_at(target)?;
    let crate::util::AtRef::Tree { keyword, path } = at else {
        return None;
    };
    if keyword != "shelf" || path.is_empty() {
        return None;
    }
    match crate::workflow::account::shelf_resolve(&path, cfg, nth).await {
        Ok(crate::workflow::account::ShelfTarget::Book { id, name }) => {
            emit_line(&format!("  书架命中 {CYAN}{name}{RST} {DIM}{id}{RST}"));
            Some(id)
        }
        _ => None,
    }
}

/// 126②：`@` 引用解析——shelf 树/搜索 → 单本；Dir/Root → 目录导航（126③ yazi UI后续升级）。
async fn resolve_at(
    at: crate::util::AtRef,
    cfg: &Config,
    vb: bool,
    nth: Option<usize>,
) -> Option<(String, Option<String>)> {
    use crate::util::AtRef;
    let _ = vb;
    let res: Result<crate::workflow::account::ShelfTarget, String> = match at {
        AtRef::Tree { keyword, path } if keyword == "shelf" => {
            crate::workflow::account::shelf_resolve(&path, cfg, nth).await
        }
        // 12m：@latest[:域]——域最新书（默认 history=最近读）
        AtRef::Tree { keyword, path } if keyword == "latest" => {
            let domain = path.first().map(String::as_str).unwrap_or("history");
            alias_latest(domain, nth).await
        }
        // 12m：@history——历史列表选书（TUI/-n）
        AtRef::Tree { keyword, path } if keyword == "history" && path.is_empty() => {
            alias_history(cfg, nth).await
        }
        // 12m：@latest:域（Op 形态，arg 空）
        AtRef::Op { keyword, op, .. } if keyword == "latest" => alias_latest(&op, nth).await,
        AtRef::Tree { keyword, .. } | AtRef::Op { keyword, .. } => Err(format!(
            "未知 @ 引用 {keyword}（现支持 @shelf 路径树、@latest[:域]、@history）"
        )),
    };
    use crate::workflow::account::ShelfTarget;
    match res {
        Ok(ShelfTarget::Book { id, name }) => {
            config::add_bookmark(&id, &name).ok();
            Some((id, Some(name)))
        }
        // 126③：目录/根 → 通用两栏导航 UI（tty 且非 nth；非终端/nth 回退序号 pick）
        Ok(target @ (ShelfTarget::Dir(_) | ShelfTarget::Root)) => {
            let path: Vec<String> = match &target {
                ShelfTarget::Dir(g) => vec![g.clone()],
                _ => Vec::new(),
            };
            if crate::workflow::navui::available() && nth.is_none() {
                let v = match crate::workflow::account::shelf_value(cfg).await {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("  {RED}err{RST} {e}");
                        return None;
                    }
                };
                let tree = crate::workflow::account::ShelfTree::from_json(&v);
                let th = theme::resolve(&cfg.ui_theme, &cfg.theme_override());
                match crate::workflow::navui::run(&tree, &path, &th) {
                    Some(crate::workflow::navui::Item::Leaf { name, value }) => {
                        config::add_bookmark(&value, &name).ok();
                        Some((value, Some(name)))
                    }
                    _ => None,
                }
            } else {
                match target {
                    ShelfTarget::Dir(g) => crate::workflow::account::shelf_dir_pick(&g, cfg, nth)
                        .await
                        .map(|(id, name)| (id, Some(name))),
                    _ => crate::workflow::account::shelf_root_pick(cfg, nth)
                        .await
                        .map(|(id, name)| (id, Some(name))),
                }
            }
        }
        Err(e) => {
            eprintln!("  {RED}err{RST} {e}");
            None
        }
    }
}

async fn resolve_book_id(
    target: String,
    cfg: &Config,
    vb: bool,
    nth: Option<usize>,
) -> Option<(String, Option<String>)> {
    let t = target.trim();
    // 126②（m@171@/m@175@/m@178@）：@ 引用走通用 parse_at → shelf 解析
    if let Some(at) = crate::util::parse_at(t) {
        return resolve_at(at, cfg, vb, nth).await;
    }
    // 100：组引用单本命令拒收；路径只认已存在目录（download/audio 前置分流后不走到这）
    if crate::util::shelf_group_prefix(t).is_some() {
        eprintln!("  {RED}err{RST} 单本命令不支持组（@shelf/组名 仅 download/update/audio）");
        return None;
    }
    if t.contains('/') {
        if std::path::Path::new(t).is_dir() {
            eprintln!("  {RED}err{RST} 不支持目录（download/update/audio 可用目录）");
        } else {
            eprintln!("  {RED}err{RST} 无法识别的路径 {t}");
        }
        return None;
    }
    // 114①：-n 仅搜索语境有效——直取 id（未经过搜索）给 -n → 报错
    // 12h：粘贴 crumb 场景——`@search:xxx` 前缀回粘清洗（幂等）
    let target = target.trim_start_matches("@search:").trim().to_string();
    if target.chars().all(|c| c.is_ascii_digit()) && target.len() >= 10 {
        if nth.is_some() {
            eprintln!(
                "  {RED}err{RST} -n/--nth 仅搜索语境有效：{target} 直接识别为书籍 id，未经过搜索"
            );
            return None;
        }
        return Some((target, None));
    }
    if let Some(rest) = target.strip_prefix("N_") {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            if nth.is_some() {
                eprintln!("  {RED}err{RST} -n/--nth 仅搜索语境有效：{target} 直接识别为书籍 id，未经过搜索");
                return None;
            }
            return Some((target, None));
        }
    }
    match workflow::search::pick(&target, cfg, vb, nth).await {
        Some((id, title)) => {
            config::add_bookmark(&id, &title).ok();
            Some((id, Some(title)))
        }
        None => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_download(
    target: String,
    output: Option<String>,
    range: Option<String>,
    format: Option<String>,
    jobs: Option<usize>,
    force: bool,
    verbose: bool,
    _interval: u64,
    nth: Option<usize>,
    cfg: &Config,
) {
    let vb = verbose || cfg.verbose;
    // 100：@shelf/组名 → 组内逐本；已存在目录原样（修复 90 关键词搜索截胡目录的回归）
    if let Some(g) = crate::util::shelf_group_prefix(&target) {
        match crate::workflow::account::shelf_group_ids(g, cfg).await {
            Ok(ids) => {
                emit_line(&format!("  组 {g}：{} 本", ids.len()));
                for id in ids {
                    Box::pin(dispatch_download(
                        id,
                        output.clone(),
                        range.clone(),
                        format.clone(),
                        jobs,
                        force,
                        verbose,
                        _interval,
                        nth,
                        cfg,
                    ))
                    .await;
                }
            }
            Err(e) => {
                // 126②：组不匹配 → @shelf 路径末段书名解析（m@171@）
                if let Some(id) = shelf_book_fallback(&target, cfg, nth).await {
                    Box::pin(dispatch_download(
                        id,
                        output.clone(),
                        range.clone(),
                        format.clone(),
                        jobs,
                        force,
                        verbose,
                        _interval,
                        nth,
                        cfg,
                    ))
                    .await;
                } else {
                    eprintln!("  {RED}err{RST} {e}");
                }
            }
        }
        return;
    }
    let book_id = if std::path::Path::new(target.trim()).is_dir() {
        target
    } else {
        match resolve_book_id(target, cfg, vb, nth).await {
            Some((id, _)) => id,
            None => return,
        }
    };
    let p = types::DownloadParams {
        output,
        range,
        format,
        concurrent: jobs,
        audio: false,
        tone: 1,
        abr: cfg.abr,
        lrc: "external".into(),
        force,
        verbose: vb,
        only: None,
        book_title: None,
    };
    workflow::download::run(&book_id, &p, cfg).await;
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_audio(
    book_id: String,
    output: Option<String>,
    range: Option<String>,
    tone: usize,
    lrc: Option<String>,
    _jobs: Option<usize>,
    force: bool,
    verbose: bool,
    _interval: u64,
    only: Option<&str>,
    container: Option<&str>,
    voice: &str,
    cover: bool,
    nth: Option<usize>,
    base_cfg: &Config,
) {
    // 100：@shelf/组名 → 组内逐本（目录判定在下方现有逻辑）
    if let Some(g) = crate::util::shelf_group_prefix(&book_id) {
        match crate::workflow::account::shelf_group_ids(g, base_cfg).await {
            Ok(ids) => {
                emit_line(&format!("  组 {g}：{} 本", ids.len()));
                for id in ids {
                    Box::pin(dispatch_audio(
                        id,
                        output.clone(),
                        range.clone(),
                        tone,
                        lrc.clone(),
                        _jobs,
                        force,
                        verbose,
                        _interval,
                        only,
                        container,
                        voice,
                        cover,
                        nth,
                        base_cfg,
                    ))
                    .await;
                }
            }
            Err(e) => {
                // 126②：组不匹配 → @shelf 路径末段书名解析
                if let Some(id) = shelf_book_fallback(&book_id, base_cfg, nth).await {
                    Box::pin(dispatch_audio(
                        id,
                        output.clone(),
                        range.clone(),
                        tone,
                        lrc.clone(),
                        _jobs,
                        force,
                        verbose,
                        _interval,
                        only,
                        container,
                        voice,
                        cover,
                        nth,
                        base_cfg,
                    ))
                    .await;
                } else {
                    eprintln!("  {RED}err{RST} {e}");
                }
            }
        }
        return;
    }
    // -T/--type 来源归一（real|ai|tts 互斥，m0064 分组 flag）
    let mut real = false;
    let mut ai = false;
    let mut tts = false;
    if let Some(s) = only {
        for p in s.split(',') {
            let p = p.trim().to_ascii_lowercase();
            if p.is_empty() {
                continue;
            }
            match p.as_str() {
                "real" => real = true,
                "ai" => ai = true,
                "tts" => tts = true,
                other => {
                    eprintln!("  {RED}err{RST} 未知来源 {}（可用 real/ai/tts）", other);
                    return;
                }
            }
        }
        if [real, ai, tts].iter().filter(|x| **x).count() > 1 {
            eprintln!("  {RED}err{RST} -T 来源互斥，real/ai/tts 只能选一个");
            return;
        }
    }
    // -c/--container 输出容器（m4a/mp3/ogg，默认 ogg）
    let mut cfg2 = base_cfg.clone();
    if let Some(c) = container {
        match c.trim().to_ascii_lowercase().as_str() {
            "m4a" => cfg2.audio_keep_m4a = true,
            "mp3" => cfg2.audio_mp3 = true,
            "ogg" => {}
            other => {
                eprintln!("  {RED}err{RST} 未知容器 {}（可用 m4a/mp3/ogg）", other);
                return;
            }
        }
    }
    if cover {
        cfg2.audio_cover = true;
    }
    let cfg = &cfg2;
    let vb = verbose || cfg.verbose;
    let lrc_mode = lrc.as_deref().unwrap_or("external");
    // 本地目录原样；否则选书（纯数字=book_id，关键词交互选，与 download 共用）
    let book_id = if Path::new(&book_id).is_dir() {
        book_id
    } else {
        match resolve_book_id(book_id, cfg, vb, nth).await {
            Some((id, _)) => id,
            None => return,
        }
    };
    let path = Path::new(&book_id);

    // Edge-TTS：先下载正文（txt），再整目录合成 mp3（-o 显式指定 → 直接落该目录；默认 → 存储书籍目录下 Audio/）
    if tts {
        let p = types::DownloadParams {
            output: output.clone(),
            range,
            format: None,
            concurrent: None,
            audio: false,
            tone,
            abr: cfg.abr,
            lrc: "external".into(),
            force,
            verbose: vb,
            only: None,
            book_title: None,
        };
        workflow::download::run(&book_id, &p, cfg).await;
        let dir = output
            .as_deref()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| cfg.output_dir.clone());
        workflow::audio::run_tts(
            &dir.to_string_lossy(),
            output.as_deref(),
            voice,
            &cfg.tts_rate,
            &cfg.tts_volume,
            &cfg.tts_pitch,
            cfg.abr,
            None,
            false,
            "",
            "external",
            vb,
            None,
        )
        .await;
        return;
    }

    if path.is_dir() {
        let p = types::DownloadParams {
            output: None,
            range,
            format: None,
            concurrent: None,
            audio: true,
            tone,
            abr: cfg.abr,
            lrc: lrc_mode.into(),
            force,
            verbose: vb,
            only: None,
            book_title: None,
        };
        workflow::download::run_dir(path, &p, vb, cfg).await;
        return;
    }

    // --real/--ai：真人讲书版 ↔ 文字版（AI 音色）自动互转
    let book_id = if real || ai {
        util::progress("解析音频版本");
        let r = api::Client::from_config(cfg, vb)
            .resolve_audio_book(&book_id, real, ai)
            .await;
        util::clear_progress();
        match r {
            Ok(id) => {
                if id != book_id {
                    eprintln!("  {DIM}版本 → {id}{RST}");
                }
                id
            }
            Err(e) => {
                eprintln!("  {RED}err{RST} {e}");
                return;
            }
        }
    } else {
        book_id
    };

    let fallbacks = if cfg.audio_tone_fallbacks.is_empty() {
        vec![2, 4, 5, 6, 74, 91]
    } else {
        cfg.audio_tone_fallbacks.clone()
    };
    // 直接书籍 ID 下载：不建 Audio 子文件夹，mp3 直接落目标目录（-o 或 output_dir 根）
    let out = output
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| cfg.output_dir.clone());
    workflow::download::fetch_and_dl_audio(
        &book_id, &out, &range, tone, cfg.abr, lrc_mode, force, &fallbacks, vb, cfg,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_update(
    target: String,
    output: Option<String>,
    range: Option<String>,
    only: Option<String>,
    jobs: Option<usize>,
    force: bool,
    verbose: bool,
    _interval: u64,
    cfg: &Config,
) {
    let vb = verbose || cfg.verbose;
    // 100：@shelf/组名 → 组内逐本；不存在的路径直接拒（真目录/单本走原有流程）
    if let Some(g) = crate::util::shelf_group_prefix(&target) {
        match crate::workflow::account::shelf_group_ids(g, cfg).await {
            Ok(ids) => {
                emit_line(&format!("  组 {g}：{} 本", ids.len()));
                for id in ids {
                    workflow::update::run(
                        &id,
                        output.as_deref(),
                        range.as_deref(),
                        only.as_deref(),
                        jobs,
                        force,
                        vb,
                        cfg,
                    )
                    .await;
                }
            }
            Err(e) => {
                // 126②：组不匹配 → @shelf 路径末段书名解析
                // dispatch_update 无 nth（update 无 -n flag）
                if let Some(id) = shelf_book_fallback(&target, cfg, None).await {
                    workflow::update::run(
                        &id,
                        output.as_deref(),
                        range.as_deref(),
                        only.as_deref(),
                        jobs,
                        force,
                        vb,
                        cfg,
                    )
                    .await;
                } else {
                    eprintln!("  {RED}err{RST} {e}");
                }
            }
        }
        return;
    }
    if target.contains('/') && !std::path::Path::new(target.trim()).is_dir() {
        eprintln!("  {RED}err{RST} 无法识别的路径 {target}");
        return;
    }
    workflow::update::run(
        &target,
        output.as_deref(),
        range.as_deref(),
        only.as_deref(),
        jobs,
        force,
        vb,
        cfg,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_tts(path: String, voice: &str, jobs: Option<usize>, verbose: bool, cfg: &Config) {
    let vb = verbose || cfg.verbose;
    workflow::audio::run_tts(
        &path,
        None,
        voice,
        &cfg.tts_rate,
        &cfg.tts_volume,
        &cfg.tts_pitch,
        cfg.abr,
        None,
        false,
        "",
        "external",
        vb,
        jobs,
    )
    .await;
}

/// 写一行到 stdout；下游管道已关闭（EPIPE）时静默退出，避免 panic
pub(crate) fn emit_line(s: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{s}").is_err() {
        std::process::exit(0);
    }
}

/// `fq serve`：前台运行 HTTP 服务，Ctrl-C 退出并刷盘
async fn run_serve(port: u16, lan: bool) {
    match fqapi::serve_at(port, lan).await {
        Ok(url) => {
            println!(
                "  {GREEN}ok{RST} 监听 {url}{}",
                if lan { "（局域网）" } else { "" }
            );
            println!("  {DIM}Ctrl-C 退出{RST}");
            tokio::signal::ctrl_c().await.ok();
            fqapi::shutdown().await;
            println!("  {GREEN}ok{RST} 已退出（设备池已刷盘）");
        }
        Err(e) => {
            eprintln!("  {RED}err{RST} {e}");
            std::process::exit(1);
        }
    }
}

/// 拆分路径内的 `?query` 并合并 `-q` 追加项
fn merge_query(path: &str, extra: &[String]) -> (String, String) {
    let (p, mut q) = match path.split_once('?') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (path.to_string(), String::new()),
    };
    for kv in extra {
        if !q.is_empty() {
            q.push('&');
        }
        q.push_str(kv);
    }
    (p, q)
}

/// `fq api` 分发：列出端点，或透传调用后按 `--jq` 输出
async fn run_api(
    path: Option<String>,
    method: String,
    query: Vec<String>,
    data: Option<String>,
    jq: Option<String>,
    show_status: bool,
    list: bool,
) {
    if list {
        for ep in fqapi::ENDPOINTS {
            let req = if ep.required.is_empty() {
                "-"
            } else {
                ep.required
            };
            emit_line(&format!(
                "{:<4} {:<52} {:<22} {}",
                ep.method, ep.path, req, ep.note
            ));
        }
        return;
    }
    let Some(path) = path else {
        eprintln!(
            "  err 缺少端点路径\n  \
             用法: fq api <path> [-X METHOD] [-q k=v]... [--data BODY] [--jq PATH] [--status]\n  \
             \x20     fq api --list"
        );
        std::process::exit(1);
    };
    let (p, q) = merge_query(&path, &query);
    let body = data.map(|s| s.into_bytes()).unwrap_or_default();
    let reply = match fqapi::call(&method.to_uppercase(), &p, &q, body).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("  {RED}err{RST} {e}");
            std::process::exit(1);
        }
    };
    if show_status {
        eprintln!("  {GREEN}ok{RST} HTTP {}", reply.status);
    }
    match jq {
        Some(filter) => match reply
            .json()
            .ok()
            .as_ref()
            .and_then(|v| util::jq_extract(v, &filter))
        {
            Some(v) => emit_line(&util::jq_display(&v)),
            None => {
                eprintln!("  {RED}err{RST} jq 无匹配: {filter}");
                std::process::exit(1);
            }
        },
        None => emit_line(reply.text().trim_end()),
    }
    if reply.status >= 400 {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{canonical_sub, Cli, Cmd, FetchCmd, HELP_TAILS, TOP_GROUPS};
    use clap::CommandFactory;
    /// 100：TARGET 组前缀解析（@shelf/ 与 @shelf. 两形态、空组、普通词不误判）。
    #[test]
    fn target_group_prefix_forms() {
        assert_eq!(
            crate::util::shelf_group_prefix("@shelf/Reading"),
            Some("Reading")
        );
        assert_eq!(
            crate::util::shelf_group_prefix("@shelf.Reading"),
            Some("Reading")
        );
        assert_eq!(crate::util::shelf_group_prefix("@shelf/"), None);
        assert_eq!(crate::util::shelf_group_prefix("诡秘之主"), None);
    }

    /// 110：fetch 真子命令组——原顶层 download/audio/update/tts 移入（usage/help 随行）、
    /// 别名 f/b/a/u/t、顶层旧命令失效、下载组/示例登记。
    #[test]
    fn fetch_group_parse_and_alias() {
        use clap::Parser;
        // book = 原 download 字段原样
        let cli = Cli::parse_from([
            "fq",
            "fetch",
            "book",
            "7185478854738185271",
            "-f",
            "-r",
            "1-50",
        ]);
        match cli.cmd {
            Cmd::Fetch {
                cmd:
                    FetchCmd::Book {
                        book_id,
                        force,
                        range,
                        ..
                    },
            } => {
                assert_eq!(book_id, "7185478854738185271");
                assert!(force);
                assert_eq!(range.as_deref(), Some("1-50"));
            }
            _ => panic!("应解析为 Fetch::Book"),
        }
        // audio -T real = 原 audio 字段
        let cli = Cli::parse_from(["fq", "fetch", "audio", "123", "-T", "real"]);
        match cli.cmd {
            Cmd::Fetch {
                cmd: FetchCmd::Audio { only, .. },
            } => assert_eq!(only.as_deref(), Some("real")),
            _ => panic!("应解析为 Fetch::Audio"),
        }
        // tts 字段
        let cli = Cli::parse_from(["fq", "fetch", "tts", "book.txt"]);
        match cli.cmd {
            Cmd::Fetch {
                cmd: FetchCmd::Tts { path, .. },
            } => assert_eq!(path, "book.txt"),
            _ => panic!("应解析为 Fetch::Tts"),
        }
        // 顶层旧命令失效（breaking）：落入 external_subcommand Custom，不再有专用分支
        match Cli::try_parse_from(["fq", "download", "123"])
            .expect("Custom 兜底应可解析")
            .cmd
        {
            Cmd::Custom(a) => assert_eq!(a, vec!["download", "123"]),
            _ => panic!("顶层 download 应落入 Custom"),
        }
        match Cli::try_parse_from(["fq", "tts", "x.txt"])
            .expect("Custom 兜底应可解析")
            .cmd
        {
            Cmd::Custom(a) => assert_eq!(a, vec!["tts", "x.txt"]),
            _ => panic!("顶层 tts 应落入 Custom"),
        }
        // 别名：f→fetch、b/a/u/t→fetch 子命令
        // 134j：f=顶层短名走 config [aliases] argv 预处理（clap 不再内置顶层 alias）
        let mut argv134j = vec!["fq", "f", "b", "123"];
        let tbl134j = crate::config::default_aliases();
        if let Some(full) = tbl134j.get(argv134j[1]) {
            argv134j[1] = full.as_str();
        }
        let cli = Cli::parse_from(argv134j);
        assert!(matches!(
            cli.cmd,
            Cmd::Fetch {
                cmd: FetchCmd::Book { .. }
            }
        ));
        let cli = Cli::parse_from(["fq", "fetch", "u", "dir"]);
        assert!(matches!(
            cli.cmd,
            Cmd::Fetch {
                cmd: FetchCmd::Update { .. }
            }
        ));
        assert_eq!(canonical_sub("f"), "fetch");
        assert_eq!(canonical_sub("d"), "book");
        assert_eq!(canonical_sub("b"), "book");
        // 下载组只留 fetch；book/audio/update/tts/fetch 示例段齐
        let (_, dl) = TOP_GROUPS
            .iter()
            .find(|(n, _)| *n == "下载")
            .expect("下载组存在");
        assert_eq!(*dl, &["fetch"], "下载组应只剩 fetch");
        for k in ["fetch", "book", "audio", "update", "tts"] {
            assert!(HELP_TAILS.iter().any(|e| e.0 == k), "{k} 应有示例段");
        }
        // help 路径：fq help fetch book 可解析（find_subcommand 链）
        let mut cmd = Cli::command();
        for t in ["fetch", "book"] {
            cmd = cmd
                .find_subcommand(t)
                .unwrap_or_else(|| panic!("路径 {t} 应存在"))
                .clone();
        }
        assert!(!cmd.has_subcommands() && cmd.get_about().is_some());
    }
}
