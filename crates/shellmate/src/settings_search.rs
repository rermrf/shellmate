//! Search destinations refer to settings groups, never to the current field values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    All,
    Appearance,
    Input,
    Alerts,
    History,
    Window,
    Proxy,
    Completion,
    Web,
    Memory,
    Conversation,
}

pub(super) const NAMES: [&str; 7] = [
    "凭据与安全",
    "配置导入与备份",
    "终端",
    "本地终端",
    "连接与窗口",
    "AI 助手",
    "软件更新",
];

#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub section: usize,
    pub group: Group,
    pub name: &'static str,
}

pub(super) fn results(query: &str) -> Vec<Hit> {
    use Group::*;
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return NAMES
            .iter()
            .enumerate()
            .map(|(section, name)| Hit {
                section,
                group: All,
                name,
            })
            .collect();
    }
    let mut hits = [
        (0, All, NAMES[0], if crate::theme::windows_chrome() { "密码 windows 凭据管理器 加密 解锁 闲置 锁定" } else { "密码 钥匙串 加密 touch id 解锁 闲置 锁定" }),
        (1, All, NAMES[1], "导出 配置包 恢复 同步"),
        (2, Appearance, "终端外观", "字体 字号 滚动缓冲"),
        (2, Input, "终端输入与续写", "补全 提示 粘贴 复制 高亮 ai"),
        (
            2,
            History,
            "命令历史与录制",
            "记录 会话日志 自动录制 历史记录 回放",
        ),
        (2, Alerts, "终端通知", "提醒 标签 长命令"),
        (
            3,
            All,
            NAMES[3],
            if crate::theme::windows_chrome() { "本机 登录 shell 右键 文件资源管理器 powershell" } else { "本机 登录 shell 右键 finder 访达 资源管理器" },
        ),
        (
            4,
            Window,
            "连接与窗口行为",
            "关闭窗口 退出 启动 恢复 会话 跟随 目录 保活",
        ),
        (4, Proxy, "网络代理", "ssh socks http proxy"),
        (
            5,
            All,
            "AI 模型与接口",
            "api key 协议 测试 连接 思考 上下文 限制 token",
        ),
        (5, Completion, "AI 续写模型", "补全 行内"),
        (5, Web, "AI 网页搜索", "联网 searxng tavily"),
        (5, Conversation, "AI 对话记录", "历史 清除 保存对话"),
        (5, Memory, "AI 说明与记忆", "管理 清除"),
        (6, All, NAMES[6], "版本 下载 升级"),
    ]
    .into_iter()
    .filter_map(|(section, group, name, words)| {
        let haystack = format!("{} {name} {words}", NAMES[section]).to_lowercase();
        query
            .split_whitespace()
            .all(|part| haystack.contains(part))
            .then_some(Hit {
                section,
                group,
                name,
            })
    })
    .collect::<Vec<_>>();
    hits.sort_by_key(|hit| !hit.name.to_lowercase().starts_with(&query));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn platform_search_matches_available_settings() {
        if cfg!(windows) {
            assert_eq!(results("凭据管理器")[0].section, 0);
            assert_eq!(results("PowerShell")[0].section, 3);
            assert!(results("Touch ID").is_empty());
            assert!(results("Finder").is_empty());
        } else {
            assert_eq!(results("钥匙串")[0].section, 0);
            assert_eq!(results("Finder")[0].section, 3);
        }
    }

    #[test]
    fn shortcuts_find_related_sections_without_searching_user_data() {
        assert_eq!(
            results("续写")
                .iter()
                .map(|h| h.section)
                .collect::<Vec<_>>(),
            [2, 5]
        );
        assert_eq!(results("ai")[0].section, 5);
        assert_eq!(results("关闭窗口")[0].group, Group::Window);
        assert_eq!(results("历史")[0].group, Group::History);
        assert_eq!(results("AI 历史")[0].group, Group::Conversation);
        assert_eq!(results("  ").len(), NAMES.len());
        assert!(results("unknown-keyword").is_empty());
    }
}
