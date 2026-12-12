//! Automatic loader and matcher for standard `skills/<name>/SKILL.md` ops expert skills.
//!
//! Built-in skills from the repository's root `skills/` folder are embedded at compile time
//! (`build.rs`) so a standalone binary always has them out of the box, and any `skills/*/SKILL.md`
//! files placed alongside the executable, in the working directory, or in the user data directory
//! are hot-loaded on demand (overriding built-ins of the same name).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

mod builtin {
    include!(concat!(env!("OUT_DIR"), "/builtin_skills.rs"));
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub body: String,
    pub headings: Vec<String>,
}

/// Loads all built-in skills and merges any external `skills/*/SKILL.md` overrides on disk.
pub fn load_all() -> Vec<Skill> {
    let mut by_name: BTreeMap<String, Skill> = BTreeMap::new();
    for &(dir_name, raw) in builtin::BUILTIN_SKILLS {
        let sk = parse_skill(dir_name, raw);
        by_name.insert(sk.name.clone(), sk);
    }
    for dir in external_skill_dirs() {
        load_dir(&dir, &mut by_name);
    }
    by_name.into_values().collect()
}

fn external_skill_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // 1. Next to the executable (portable / installed package).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("skills"));
        }
    }
    // 2. Current working directory (development runs).
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("skills"));
    }
    // 3. User data directory (user-added custom skills).
    if let Some(user_dir) = user_skills_dir() {
        dirs.push(user_dir);
    }
    // Deduplicate while preserving override priority (later overrides earlier).
    let mut out = Vec::new();
    for d in dirs {
        if d.is_dir() && !out.iter().any(|p: &PathBuf| same_dir(p, &d)) {
            out.push(d);
        }
    }
    out
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

fn user_skills_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Ferra").join("FerraSSH").join("skills"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(|p| PathBuf::from(p).join("ferrassh").join("skills"))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share").join("ferrassh").join("skills")))
    }
}

fn load_dir(root: &Path, out: &mut BTreeMap<String, Skill>) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let mut subdirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        let file = sub.join("SKILL.md");
        let Ok(raw) = std::fs::read_to_string(&file) else { continue };
        let fallback = sub.file_name().and_then(|s| s.to_str()).unwrap_or("skill");
        let sk = parse_skill(fallback, &raw);
        out.insert(sk.name.clone(), sk);
    }
}

/// Parses standard Agent Skills `SKILL.md` (`---` YAML frontmatter + Markdown body).
pub fn parse_skill(fallback_name: &str, raw: &str) -> Skill {
    let text = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut name = fallback_name.trim().to_string();
    let mut description = String::new();
    let body_raw: &str;

    if let Some(rest) = text.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---\n") {
            let fm = &rest[..end];
            body_raw = rest[end + 5..].trim();
            for line in fm.lines() {
                let line = line.trim();
                if let Some(v) = line.strip_prefix("name:") {
                    let v = unquote(v.trim());
                    if !v.is_empty() {
                        name = v;
                    }
                } else if let Some(v) = line.strip_prefix("description:") {
                    let v = unquote(v.trim());
                    if !v.is_empty() {
                        description = v;
                    }
                }
            }
        } else {
            body_raw = text.trim();
        }
    } else {
        body_raw = text.trim();
    }

    let headings: Vec<String> = body_raw
        .lines()
        .filter_map(|l| {
            let t = l.trim();
            if t.starts_with('#') {
                let h = t.trim_start_matches('#').trim();
                if !h.is_empty() {
                    return Some(h.to_string());
                }
            }
            None
        })
        .collect();

    Skill {
        name,
        description,
        body: body_raw.to_string(),
        headings,
    }
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
        if s.len() >= 2 {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// Extracts lowercase ASCII words (`>= 2` chars) and CJK 2-char bigrams for matching.
fn extract_terms(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut ascii = String::new();
    let mut cjk: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if buf.len() >= 2 {
            out.push(std::mem::take(buf));
        } else {
            buf.clear();
        }
    };
    let flush_cjk = |buf: &mut Vec<char>, out: &mut Vec<String>| {
        if buf.len() >= 2 {
            for w in buf.windows(2) {
                let mut bg = String::with_capacity(6);
                bg.push(w[0]);
                bg.push(w[1]);
                out.push(bg);
            }
        }
        buf.clear();
    };

    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            flush_cjk(&mut cjk, &mut out);
            if ch == '-' || ch == '_' || ch == '.' {
                flush_ascii(&mut ascii, &mut out);
            } else {
                ascii.push(ch.to_ascii_lowercase());
            }
        } else if is_cjk(ch) {
            flush_ascii(&mut ascii, &mut out);
            cjk.push(ch);
        } else {
            flush_ascii(&mut ascii, &mut out);
            flush_cjk(&mut cjk, &mut out);
        }
    }
    flush_ascii(&mut ascii, &mut out);
    flush_cjk(&mut cjk, &mut out);
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF)
}

fn is_stopword(t: &str) -> bool {
    matches!(
        t,
        "服务器" | "服务" | "务器" | "系统" | "生产" | "环境" | "配置" | "安装" | "专家" | "问题"
            | "帮我" | "一下" | "怎么" | "如何" | "需要" | "进行" | "使用" | "一个" | "可以" | "当前"
            | "linux" | "server" | "config" | "setup" | "check" | "help" | "with" | "from" | "this" | "that"
    )
}

/// Automatically selects up to `limit` most relevant skills for `user_text` (with light context from `facts`).
pub fn match_skills(skills: &[Skill], user_text: &str, facts: &str, limit: usize) -> Vec<Skill> {
    if skills.is_empty() || limit == 0 || user_text.trim().is_empty() {
        return Vec::new();
    }

    // Document frequency across all loaded skills so generic terms get down-weighted.
    let mut doc_texts: Vec<(String, String, String, String)> = Vec::with_capacity(skills.len());
    let mut df: HashMap<String, usize> = HashMap::new();
    for sk in skills {
        let name_l = sk.name.to_lowercase();
        let desc_l = sk.description.to_lowercase();
        let head_l = sk.headings.join(" ").to_lowercase();
        let body_l = sk.body.to_lowercase();
        let mut seen = HashSet::new();
        for t in extract_terms(&format!("{name_l} {desc_l} {head_l}")) {
            if seen.insert(t.clone()) {
                *df.entry(t).or_insert(0) += 1;
            }
        }
        doc_texts.push((name_l, desc_l, head_l, body_l));
    }

    let n_docs = skills.len().max(1) as f32;
    let query_terms: Vec<String> = {
        let mut seen = HashSet::new();
        extract_terms(user_text)
            .into_iter()
            .filter(|t| !is_stopword(t) && seen.insert(t.clone()))
            .collect()
    };
    let fact_terms: Vec<String> = {
        let mut seen = HashSet::new();
        extract_terms(facts)
            .into_iter()
            .filter(|t| !is_stopword(t) && !query_terms.contains(t) && seen.insert(t.clone()))
            .take(32)
            .collect()
    };
    let q_lower = user_text.to_lowercase();

    let mut scored: Vec<(f32, usize)> = Vec::new();
    for (idx, (name_l, desc_l, head_l, body_l)) in doc_texts.iter().enumerate() {
        let mut score = 0.0f32;
        // Direct skill name mention gives strong boost.
        if q_lower.contains(name_l.as_str()) {
            score += 25.0;
        }
        for t in &query_terms {
            let d = df.get(t).copied().unwrap_or(1) as f32;
            let idf = (1.0 + n_docs / d).ln().max(0.5);
            if name_l.contains(t.as_str()) {
                score += 8.0 * idf;
            }
            if desc_l.contains(t.as_str()) {
                score += 5.0 * idf;
            }
            if head_l.contains(t.as_str()) {
                score += 3.5 * idf;
            }
            if body_l.contains(t.as_str()) {
                score += 1.2 * idf;
            }
        }
        // Facts contribute only as a tie-breaker when the user query already matched something.
        if score > 0.0 {
            for t in &fact_terms {
                if desc_l.contains(t.as_str()) || head_l.contains(t.as_str()) {
                    score += 0.4;
                }
            }
        }
        if score >= 5.0 {
            scored.push((score, idx));
        }
    }

    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let top_score = scored.first().map(|x| x.0).unwrap_or(0.0);
    scored
        .into_iter()
        .filter(|(s, _)| *s >= top_score * 0.55)
        .take(limit)
        .map(|(_, i)| skills[i].clone())
        .collect()
}

/// Formats the skill catalog (first turn only) and matched skill SOPs for injection into the AI prompt.
pub fn format_prompt_block(all_skills: &[Skill], matched: &[Skill], include_catalog: bool) -> String {
    let mut out = String::new();
    if include_catalog && !all_skills.is_empty() {
        out.push_str("已内置的专家运维技能清单（系统已根据需求自动加载匹配技能）：\n");
        for sk in all_skills {
            let short_desc: String = sk.description.chars().take(90).collect();
            out.push_str(&format!("- {}: {}\n", sk.name, short_desc));
        }
        out.push('\n');
    }
    if !matched.is_empty() {
        out.push_str("当前任务自动匹配的专家运维技能（必须优先遵循其安全红线、命令模板与验证回滚步骤）：\n");
        for sk in matched {
            let body: String = sk.body.chars().take(4800).collect();
            out.push_str(&format!("=== Skill: {} ===\n{}\n\n", sk.name, body));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_all_ten_builtin_skills() {
        let all = load_all();
        assert!(all.len() >= 10, "expected >= 10 builtin skills, got {}", all.len());
        for sk in &all {
            assert!(!sk.name.is_empty());
            assert!(!sk.description.is_empty(), "empty description for {}", sk.name);
            assert!(sk.body.len() > 200, "body too short for {}", sk.name);
        }
    }

    #[test]
    fn matches_expected_expert_skill_for_ops_queries() {
        let all = load_all();
        let cases = [
            ("帮我把 Ubuntu 和 pip 换成阿里云国内镜像源", "china-mirrors"),
            ("部署一个 Spring Boot 项目配 systemd 和 Nginx 零停机回滚", "project-deployment"),
            ("服务器安全加固，配置 SSH 禁密码、UFW 防火墙和排查挖矿木马", "server-security"),
            ("安装配置 MySQL 8 和 Redis 7 中间件并调优", "middleware-install"),
            ("把旧服务器的 MySQL 数据库和上传文件迁移割接到新机器", "data-migration"),
            ("线上网站报 502 错误且 CPU 飙高 OOM，帮我排查根因", "linux-troubleshooting"),
            ("配置 MySQL 每日自动加密备份到 OSS 并加企微告警", "backup-disaster-recovery"),
            ("做高并发 TCP 内核参数调优、开启 BBR 和加大文件描述符 limits", "kernel-network-tuning"),
            ("搭建 Prometheus 监控告警并治理 journald 和 Docker 日志防打满磁盘", "monitoring-logging"),
            ("用 acme.sh 配阿里云 DNS 泛域名 HTTPS 证书自动续签", "ssl-dns-gateway"),
        ];
        for (q, want) in cases {
            let m = match_skills(&all, q, "", 2);
            assert!(
                m.first().map(|s| s.name.as_str()) == Some(want),
                "query={q:?} expected top={want}, got {:?}",
                m.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
            );
        }
    }
}
