//! R-MEM-4 所有明确输入共用的引用词法。只解析，不跟随链接。
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::ops::Range;

pub const PREFIX: &str = "@memory:";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Reference {
    pub block: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
}

impl Reference {
    pub fn new(block: &str, path: &str) -> Result<Self> {
        let name = block
            .strip_prefix("team:")
            .or_else(|| block.strip_prefix("tasks:"))
            .unwrap_or(block);
        if !crate::config::valid_name(name) {
            return Err(Error::InvalidParams("记忆块名称无效".into()));
        }
        let key = if path.is_empty() {
            String::new()
        } else if let Some(dir) = path.strip_suffix('/') {
            validate_path(dir)?;
            path.into()
        } else {
            canonical_key(path)?
        };
        Ok(Self {
            block: block.into(),
            key,
        })
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.split_once('/') {
            Some((_, "")) => Err(Error::InvalidParams("块引用末尾无需斜杠".into())),
            Some((name, path)) => Self::new(name, path),
            None => Self::new(value, ""),
        }
    }

    pub fn kind(&self) -> &'static str {
        if self.key.is_empty() {
            "block"
        } else if self.key.ends_with('/') {
            "directory"
        } else {
            "entry"
        }
    }

    pub fn literal(&self) -> String {
        let mut value = self.block.clone();
        if !self.key.is_empty() {
            value.push('/');
            value.push_str(&self.key);
        }
        if value.chars().all(short_char) {
            format!("{PREFIX}{value}")
        } else {
            format!(
                "{PREFIX}{{{}}}",
                value.replace('\\', "\\\\").replace('}', "\\}")
            )
        }
    }
}

fn validate_path(path: &str) -> Result<()> {
    if !crate::config::valid_memory_path(path) {
        return Err(Error::InvalidParams(
            "记忆键须为普通相对路径，不能包含空段、隐藏目录或控制字符".into(),
        ));
    }
    Ok(())
}

pub fn canonical_key(path: &str) -> Result<String> {
    validate_path(path)?;
    if path.ends_with(".md") {
        Ok(path.into())
    } else {
        let key = format!("{path}.md");
        validate_path(&key)?;
        Ok(key)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Mention {
    /// 字节区间供管理员预检排除受限引用，不能按字符串全局替换。
    pub range: Range<usize>,
    pub target: Option<Reference>,
}

fn short_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/')
}

/// 返回完整形式的右边界（含大括号）和解码结果。模板渲染也要保留代码示例。
pub fn braced(input: &str) -> Option<(usize, String)> {
    let rest = input.strip_prefix("@memory:{")?;
    let mut value = String::new();
    let mut escape = false;
    for (offset, ch) in rest.char_indices() {
        match (escape, ch) {
            (true, '}' | '\\') => {
                value.push(ch);
                escape = false;
            }
            (true, _) | (_, '\r' | '\n') => return None,
            (_, '}') => return Some((PREFIX.len() + 2 + offset, value)),
            (_, '\\') => escape = true,
            _ => value.push(ch),
        }
    }
    None
}

pub fn parse(text: &str) -> Vec<Mention> {
    scan(text, None)
}

/// 共用一次扫描，自动检索只能使用代码和引用以外的普通文字。
pub(super) fn scan(text: &str, mut keywords: Option<&mut String>) -> Vec<Mention> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = line.trim_start_matches(' ');
        let mark = start.chars().next().filter(|c| matches!(c, '`' | '~'));
        if line.len() - start.len() <= 3
            && let Some(ch) = mark
        {
            let n = start.chars().take_while(|c| *c == ch).count();
            if n >= 3 {
                match fence {
                    None => fence = Some((ch, n)),
                    Some((open, k)) if open == ch && n >= k && start[n..].trim().is_empty() => {
                        fence = None
                    }
                    _ => {}
                }
                offset += line.len();
                continue;
            }
        }
        if fence.is_none() {
            let mut i = 0;
            let mut start = 0;
            let mut emit = |s: &str| {
                if let Some(target) = keywords.as_deref_mut() {
                    target.push_str(s);
                    target.push(' ');
                }
            };
            while i < line.len() {
                let rest = &line[i..];
                if rest.starts_with('`') {
                    let n = rest.bytes().take_while(|&c| c == b'`').count();
                    let close = rest[n..].match_indices(&rest[..n]).find(|(j, _)| {
                        !rest[n..n + j].ends_with('`') && !rest[2 * n + j..].starts_with('`')
                    });
                    if let Some((j, _)) = close {
                        emit(&line[start..i]);
                        i += 2 * n + j;
                        start = i;
                    } else {
                        i += n;
                    }
                    continue;
                }
                if let Some(tail) = rest.strip_prefix(PREFIX) {
                    let (len, target) = if tail.starts_with('{') {
                        braced(rest).map_or((rest.trim_end().len(), None), |(len, s)| {
                            (len, Reference::parse(&s).ok())
                        })
                    } else {
                        let end = tail.find(|c| !short_char(c)).unwrap_or(tail.len());
                        (PREFIX.len() + end, Reference::parse(&tail[..end]).ok())
                    };
                    let escaped =
                        line[..i].bytes().rev().take_while(|&c| c == b'\\').count() % 2 == 1;
                    if !escaped {
                        out.push(Mention {
                            range: offset + i..offset + i + len,
                            target,
                        });
                    }
                    emit(&line[start..i]);
                    i += len;
                    start = i;
                } else if let Some(c) = rest.chars().next() {
                    i += c.len_utf8()
                }
            }
            emit(&line[start..]);
        }
        offset += line.len();
    }
    out
}

/// 机器声明的启用凭据包含来源指纹和声明，不受普通说明文字影响。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    patterns: Vec<String>,
    lookup: String,
}

pub struct Matcher {
    pub version: String,
    patterns: Vec<regex::Regex>,
    lookup: String,
}

impl Matcher {
    pub fn compile(rules: &str, binding: &str) -> Result<Option<Self>> {
        let Some(yaml) = super::markdown_parts(rules).0 else {
            return Ok(None);
        };
        let bad =
            || Error::InvalidParams("match 声明无效，请核对模式、资源上限和 {match} 占位符".into());
        let doc: serde_json::Value = serde_yaml_ng::from_str(yaml).map_err(|_| bad())?;
        let Some(node) = doc.get("match") else {
            return Ok(None);
        };
        let spec: Mapping = serde_json::from_value(node.clone()).map_err(|_| bad())?;
        let version = super::git_source::digest(serde_json::to_vec(&(binding, &spec))?);
        let lookup = &spec.lookup;
        if !(1..=16).contains(&spec.patterns.len())
            || lookup.len() > 256
            || lookup.matches("{match}").count() != 1
            || lookup.replacen("{match}", "", 1).contains(['{', '}'])
            || canonical_key(&lookup.replace("{match}", "x")).is_err()
        {
            return Err(bad());
        }
        let mut patterns = vec![];
        for source in spec.patterns {
            if source.len() > 256 {
                return Err(bad());
            }
            let re = regex::RegexBuilder::new(&source)
                .size_limit(512 * 1024)
                .dfa_size_limit(512 * 1024)
                .build()
                .map_err(|_| bad())?;
            if re.is_match("") {
                return Err(bad());
            }
            patterns.push(re);
        }
        Ok(Some(Self {
            version,
            patterns,
            lookup: spec.lookup,
        }))
    }

    pub fn keys(&self, text: &str) -> (Vec<String>, bool) {
        let end = text
            .char_indices()
            .nth(16000)
            .map_or(text.len(), |(i, _)| i);
        let mut keys = vec![];
        for (i, m) in self
            .patterns
            .iter()
            .flat_map(|r| r.find_iter(&text[..end]))
            .enumerate()
        {
            if i == 32 {
                return (keys, true);
            }
            if !m.is_empty()
                && let Ok(key) = canonical_key(&self.lookup.replacen("{match}", m.as_str(), 1))
            {
                keys.push(key);
            }
        }
        (keys, end < text.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn references_preserve_unicode_and_skip_examples() {
        let text = r#"@memory:team:固件/路径，@memory:research/ @memory:global @memory:a/b/
\@memory:skip `@memory:x` ``@memory:y``
```md
@memory:z
```
@memory:{x/蓝牙 \} 回连\\问题.md} @memory:tasks:demo/t_2"#;
        let mentions = parse(text);
        assert_eq!(mentions.len(), 6);
        assert!(mentions[1].target.is_none());
        let values: Vec<_> = mentions.iter().filter_map(|m| m.target.as_ref()).collect();
        assert_eq!(values[0].key, "路径.md");
        assert_eq!(values[1].kind(), "block");
        assert_eq!(values[2].kind(), "directory");
        assert_eq!(values[3].key, "蓝牙 } 回连\\问题.md");
        assert_eq!(values[4].key, "t_2.md");
        for r in values {
            assert_eq!(parse(&r.literal())[0].target.as_ref(), Some(r));
        }
        for v in [
            "a//b",
            "a/b//c",
            "a/.git/config",
            "a/./b",
            "a/../b",
            "/abs",
            "a/b\nc",
        ] {
            assert!(Reference::parse(v).is_err(), "{v}");
        }
    }

    #[test]
    fn mapping_has_a_budget_and_cannot_escape() {
        let source =
            "---\nmatch:\n  patterns: ['[A-Z]+-[0-9]+']\n  lookup: 'issues/{match}.md'\n---\n";
        let m = Matcher::compile(source, "a").unwrap().unwrap();
        assert_ne!(
            m.version,
            Matcher::compile(source, "b").unwrap().unwrap().version
        );
        assert_eq!(m.keys("案件 AB-42").0, vec!["issues/AB-42.md"]);
        let (keys, cut) = m.keys(&"ABC-1 ".repeat(40));
        assert!(cut && keys.len() == 32);
        for invalid in ["../{match}", "/tmp/{match}", "{exec}", "{match}{match}"] {
            assert!(Matcher::compile(&source.replace("issues/{match}.md", invalid), "a").is_err());
        }
        for pattern in ["a*", "(?=.)", "(a)\\1"] {
            assert!(Matcher::compile(&source.replace("[A-Z]+-[0-9]+", pattern), "a").is_err());
        }
    }
}
