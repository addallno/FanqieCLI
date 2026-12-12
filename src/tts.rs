//! 33b：TTS 逐段播放子系统（m1110/m1117 拍板）。
//!
//! - 播放器=外部进程，默认 mpv；`ui.player` 逗号顺位链探测第一个可用。
//! - **默认流式**：mpv 直接播远端 URL（边拉边播），本地缓存后台同步写。
//! - 播放状态渲染到上栏（与下栏状态栏对称），报错走右侧 toast。

/// 配置的播放器顺位链（逗号分隔、去空白、去空项）。
/// 33c 键绑定接线后移除 allow（现为框架先行）。
#[allow(dead_code)]
pub fn player_chain(cfg: &crate::Config) -> Vec<String> {
    cfg.ui_player
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// 探测第一个可用播放器（which 链，cfg 顺位优先）。
/// 33c 键绑定接线后移除 allow（现为框架先行）。
#[allow(dead_code)]
pub fn detect_player(cfg: &crate::Config) -> Option<String> {
    for cand in player_chain(cfg) {
        let ok = std::process::Command::new("which")
            .arg(&cand)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Some(cand);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_chain_splits_and_trims() {
        let c = crate::Config {
            ui_player: " mpv , , mpc ,".into(),
            ..Default::default()
        };
        assert_eq!(player_chain(&c), vec!["mpv", "mpc"]);
        let c = crate::Config {
            ui_player: "  ".into(),
            ..Default::default()
        };
        assert!(player_chain(&c).is_empty());
    }

    #[test]
    fn detect_player_finds_something() {
        let c = crate::Config::default(); // 默认 mpv
                                          // 本机无 mpv 时返回 None 也算正确（只验证不 panic）
        let _ = detect_player(&c);
    }
}

/// 构造 mpv 段播参数（纯函数：起点/终点毫秒→秒，流式 URL 或本地路径）。
/// 33b-ii：`--no-video` 听书纯音频、`--start/--end` 段区间、IPC socket 供暂停/停止。
/// 33c 键绑定接线后移除 allow（现为框架先行）。
#[allow(dead_code)]
pub fn mpv_segment_args(
    start_ms: u64,
    end_ms: Option<u64>,
    speed: f64,
    volume: u32,
    target: &str,
) -> Vec<String> {
    let mut a = vec![
        "--no-video".to_string(),
        "--really-quiet".to_string(),
        format!("--start={:.3}", start_ms as f64 / 1000.0),
    ];
    if let Some(e) = end_ms {
        a.push(format!("--end={:.3}", e as f64 / 1000.0));
    }
    // m1279④：播放倍速（时间轴轴外 tick 推进同步 ×speed）
    if speed > 0.0 && (speed - 1.0).abs() > f64::EPSILON {
        a.push(format!("--speed={speed}"));
    }
    // m1406⑥：音量（9/0 调整，段重启靠启动参数保持）
    a.push(format!("--volume={volume}"));
    // IPC socket：暂停/恢复/停止（33c 键绑定用）
    a.push(format!("--input-ipc-server={}", ipc_socket_path()));
    a.push(target.to_string());
    a
}

/// IPC socket 路径（按 pid 区分会话，避免多开互踩）。
/// 33c 键绑定接线后移除 allow（现为框架先行）。
#[allow(dead_code)]
pub fn ipc_socket_path() -> String {
    std::env::temp_dir()
        .join(format!("fq-tts-{}.sock", std::process::id()))
        .to_string_lossy()
        .into_owned()
}

/// m1406⑥：经 IPC socket 改 mpv 运行时属性（speed/volume）。
/// 连接失败=静默（mpv 未起/已退，段重启靠启动参数生效）。
pub fn mpv_set_prop(prop: &str, val: f64) {
    use std::io::Write as _;
    let Ok(mut st) = std::os::unix::net::UnixStream::connect(ipc_socket_path()) else {
        return;
    };
    let _ = st.set_write_timeout(Some(std::time::Duration::from_millis(200)));
    let _ = writeln!(st, "{{\"command\":[\"set_property\",\"{prop}\",{val}]}}");
}

#[cfg(test)]
mod seg_tests {
    use super::*;

    /// m1279④：倍速才 push --speed（1.0 不带）。
    #[test]
    fn mpv_speed_arg_conditional() {
        let a = mpv_segment_args(0, None, 1.5, 100, "u");
        assert!(a.iter().any(|x| x == "--speed=1.5"), "{a:?}");
        let b = mpv_segment_args(0, None, 1.0, 100, "u");
        assert!(!b.iter().any(|x| x.starts_with("--speed")), "{b:?}");
    }

    #[test]
    fn mpv_args_segment_and_streaming() {
        let a = mpv_segment_args(4_450, Some(21_560), 1.0, 100, "https://x/y.ogg");
        assert!(a.contains(&"--no-video".to_string()));
        assert!(a.contains(&"--start=4.450".to_string()));
        assert!(a.contains(&"--end=21.560".to_string()));
        assert!(a.last().unwrap() == "https://x/y.ogg"); // 流式 URL 直给=边拉边播
        let b = mpv_segment_args(0, None, 1.0, 100, "/cache/aud_1.ogg");
        assert!(b.contains(&"--start=0.000".to_string()));
        assert!(!b.iter().any(|x| x.starts_with("--end="))); // 末段 end=None
        assert!(b.last().unwrap() == "/cache/aud_1.ogg");
    }
}
