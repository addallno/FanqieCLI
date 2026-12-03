//! 131①（2026-12-03 拍板「first config」）：config 可视化 TUI——左栏分组树、
//! 右栏键详情（当前/默认/说明/用法，134c preview_lines 分色复用）。
//! 纯本地零网络：数据源 config::KEYS + help_of + Config::load/default。
//! 只读浏览（131 原文「浏览/选择」）：Leaf Enter 退出并打印 set 用法。

use crate::config::{Kind, KEYS};
use crate::util::{CYAN, DIM, RED, RST};
use crate::workflow::navui::{Item, NavSource};

pub struct ConfigNav {
    cur: crate::Config,
    def: crate::Config,
}

impl ConfigNav {
    pub fn new() -> Self {
        Self {
            cur: crate::Config::load(),
            def: crate::Config::default(),
        }
    }

    /// KEYS section 去重保序（config.ini 节序）。
    fn sections() -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        for e in KEYS {
            if !out.contains(&e.2) {
                out.push(e.2);
            }
        }
        out
    }

    fn kind_name(k: &Kind) -> &'static str {
        match k {
            Kind::Int => "整数",
            Kind::Bool => "布尔 true/false",
            Kind::Str => "字符串",
        }
    }

    /// 键详情（preview_lines 段式：首行标题、段头+两空格缩进值）。
    fn detail(&self, dotted: &str) -> String {
        let Some(e) = KEYS.iter().find(|e| e.0 == dotted) else {
            return format!("{dotted}\n说明\n  未知键");
        };
        let (brief, detail) = crate::config::help_of(dotted).unwrap_or(("", ""));
        format!(
            "{dotted}\n说明\n  {brief} · {detail}\n当前\n  {}\n默认\n  {}\n类型\n  {}\n操作\n  fq config set {dotted} <值>\n  fq config unset {dotted}（恢复默认）",
            e.4(&self.cur),
            e.4(&self.def),
            Self::kind_name(&e.3),
        )
    }

    /// 组清单（sel=Dir 预览）。
    fn group_list(section: &str) -> String {
        let keys: Vec<&str> = KEYS
            .iter()
            .filter(|e| e.2 == section)
            .map(|e| e.0)
            .collect();
        let mut out = format!(
            "{section}\n说明\n  {} 键 · 选键看详情与改法\n键\n",
            keys.len()
        );
        for k in keys {
            let brief = crate::config::help_of(k).map(|b| b.0).unwrap_or("");
            out.push_str(&format!(
                "  {} {brief}\n",
                k.split('.').next_back().unwrap_or(k)
            ));
        }
        out
    }
}

impl NavSource for ConfigNav {
    fn entries(&self, path: &[String]) -> Result<Vec<Item>, String> {
        match path {
            [] => Ok(Self::sections()
                .into_iter()
                .map(|s| Item::Dir(s.to_string()))
                .collect()),
            [section] => {
                if !Self::sections().contains(&section.as_str()) {
                    return Err(format!("未知配置组: {section}"));
                }
                Ok(KEYS
                    .iter()
                    .filter(|e| e.2 == *section)
                    .map(|e| Item::Leaf {
                        name: e.0.split('.').next_back().unwrap_or(e.0).to_string(),
                        value: e.0.to_string(),
                    })
                    .collect())
            }
            _ => Err(format!("config 无此路径: {}", path.join("/"))),
        }
    }

    fn crumb(&self, path: &[String]) -> String {
        match path {
            [] => "@config".to_string(),
            [s] => format!("@config/{s}"),
            _ => format!("@config/{}", path.join("/")),
        }
    }

    fn preview(&self, path: &[String], sel: Option<&Item>) -> String {
        match sel {
            Some(Item::Dir(s)) => Self::group_list(s),
            Some(Item::Leaf { value, .. }) => self.detail(value),
            None => match path {
                [] => format!(
                    "@config\n说明\n  左栏分组 · Enter 进入 · 选键看详情与改法\n统计\n  {} 键 · {} 组\n操作\n  fq config set <键> <值> 改\n  fq config unset <键> 恢复默认",
                    KEYS.len(),
                    Self::sections().len(),
                ),
                [s] => Self::group_list(s),
                _ => String::new(),
            },
        }
    }
}

/// `fq config` 无参入口（TTY）：浏览到选中/取消。
pub fn run() {
    use std::io::IsTerminal;
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return eprintln!("  {RED}err{RST} 用法: fq config get <key>|--all | set <key> <value> | unset <key> | init [--force]");
    }
    let cfg = crate::Config::load();
    let th = crate::theme::resolve(&cfg.ui_theme, &cfg.theme_override());
    let src = ConfigNav::new();
    match crate::workflow::navui::run(&src, &[], &th) {
        Some(Item::Leaf { value, .. }) => {
            println!("  {CYAN}{value}{RST}");
            eprintln!(
                "  {DIM}fq config set {value} <值> 修改 · fq config unset {value} 恢复默认{RST}"
            );
        }
        _ => eprintln!("  {DIM}取消{RST}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_dedup_in_key_order() {
        let s = ConfigNav::sections();
        assert!(s.contains(&"download") && s.contains(&"ui"), "常见组在位");
        let mut seen = s.clone();
        seen.dedup();
        assert_eq!(seen.len(), s.len(), "无重复组");
        // download 应排在靠前（KEYS 顺序）
        assert!(s.iter().position(|x| *x == "download").unwrap() < s.len());
    }

    #[test]
    fn entries_by_path() {
        let nav = ConfigNav::new();
        let root = nav.entries(&[]).unwrap();
        assert!(!root.is_empty() && root.iter().all(|i| matches!(i, Item::Dir(_))));
        let group = nav.entries(&["download".into()]).unwrap();
        assert!(!group.is_empty());
        assert!(group.iter().all(|i| matches!(i, Item::Leaf { .. })));
        // Leaf.value=点号键、name=tail
        if let Item::Leaf { name, value } = &group[0] {
            assert!(value.contains('.'), "value 是点号键");
            assert_eq!(name, &value.split('.').next_back().unwrap().to_string());
        }
        assert!(nav.entries(&["nope".into()]).is_err());
    }

    #[test]
    fn preview_detail_has_current_default_and_usage() {
        let nav = ConfigNav::new();
        // 详情：当前/默认/操作段（值行两空格缩进）
        let d = nav.detail("download.concurrent");
        assert!(d.starts_with("download.concurrent"), "首行=键名标题");
        assert!(d.contains("\n当前\n  "), "当前段");
        assert!(d.contains("\n默认\n  "), "默认段");
        assert!(d.contains("fq config set download.concurrent"), "set 用法");
        // 组清单
        let g = ConfigNav::group_list("download");
        assert!(g.starts_with("download\n"));
        assert!(g.contains("\n键\n  "), "键清单段");
        // 根总览
        let root = nav.preview(&[], None);
        assert!(root.contains("@config") && root.contains("组"));
    }
}
