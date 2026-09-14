//! 日志解析层：格式自动探测 + 三类内置格式解析。
//! 支持：Nginx combined / common、JSON lines（字段别名映射）。
//! 自定义格式（YAML 规则、nginx.conf 提取）在后续版本加入。

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};
use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Entry {
    pub ip: String,
    pub time: DateTime<FixedOffset>,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub bytes: u64,
    pub referer: String,
    pub ua: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Combined,
    Common,
    JsonLines,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Combined => "Nginx combined",
            Format::Common => "Nginx common",
            Format::JsonLines => "JSON lines",
        }
    }
}

fn combined_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"^(\S+) (\S+) (\S+) \[([^\]]+)\] "([^"]*)" (\d{3}) (\d+|-) "([^"]*)" "([^"]*)"$"#)
            .unwrap()
    })
}

fn common_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"^(\S+) (\S+) (\S+) \[([^\]]+)\] "([^"]*)" (\d{3}) (\d+|-)$"#).unwrap()
    })
}

/// 对日志样本（一行）做格式探测。
pub fn detect_format(sample: &str) -> Option<Format> {
    let s = sample.trim_end_matches(['\r', '\n']).trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('{') {
        if serde_json::from_str::<serde_json::Value>(s).is_ok() {
            return Some(Format::JsonLines);
        }
    }
    if combined_re().is_match(s) {
        return Some(Format::Combined);
    }
    if common_re().is_match(s) {
        return Some(Format::Common);
    }
    None
}

/// 解析时间戳：Nginx `14/Sep/2026:09:41:22 +0800`、RFC3339、`YYYY-MM-DD HH:MM:SS`（按 UTC）。
pub fn parse_time(s: &str) -> Option<DateTime<FixedOffset>> {
    if let Ok(dt) = DateTime::parse_from_str(s, "%d/%b/%Y:%H:%M:%S %z") {
        return Some(dt);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt);
    }
    if let Ok(nd) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        let utc = FixedOffset::east_opt(0).unwrap();
        return Some(utc.from_utc_datetime(&nd));
    }
    None
}

fn split_request(req: &str) -> (String, String) {
    // "GET /path HTTP/1.1" -> ("GET", "/path")
    let mut it = req.split_whitespace();
    let method = it.next().unwrap_or("GET").to_string();
    let url = it.next().unwrap_or("-").to_string();
    (method, url)
}

fn json_str(v: &serde_json::Value, keys: &[&str]) -> Option<String> {
    let m = v.as_object()?;
    for k in keys {
        match m.get(*k) {
            Some(serde_json::Value::String(s)) => return Some(s.clone()),
            Some(serde_json::Value::Number(n)) => return Some(n.to_string()),
            _ => continue,
        }
    }
    None
}

fn parse_json_line(line: &str) -> Option<Entry> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let ip = json_str(&v, &["remote_addr", "client_ip", "clientip", "ip", "host"])?;
    let time_s = json_str(
        &v,
        &["time_local", "time", "timestamp", "@timestamp", "ts", "date"],
    )?;
    let time = parse_time(&time_s)?;
    let (method, url) = match json_str(&v, &["request", "request_line"]) {
        Some(r) => split_request(&r),
        None => (
            json_str(&v, &["method"]).unwrap_or_else(|| "GET".into()),
            json_str(&v, &["url", "uri", "path", "request_uri"]).unwrap_or_else(|| "-".into()),
        ),
    };
    let status: u16 = json_str(&v, &["status", "status_code", "code"])?.parse().ok()?;
    let bytes = json_str(&v, &["body_bytes_sent", "bytes", "size", "bytes_sent"])
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let ua = json_str(
        &v,
        &["http_user_agent", "user_agent", "agent", "ua", "useragent"],
    )
    .unwrap_or_default();
    let referer =
        json_str(&v, &["http_referer", "referer", "referrer"]).unwrap_or_default();
    Some(Entry {
        ip,
        time,
        method,
        url,
        status,
        bytes,
        referer,
        ua,
    })
}

fn parse_combined(line: &str) -> Option<Entry> {
    let c = combined_re().captures(line)?;
    let status: u16 = c.get(6)?.as_str().parse().ok()?;
    let bytes = c
        .get(7)
        .and_then(|m| m.as_str().parse::<u64>().ok())
        .unwrap_or(0);
    let (method, url) = split_request(c.get(5)?.as_str());
    Some(Entry {
        ip: c.get(1)?.as_str().to_string(),
        time: parse_time(c.get(4)?.as_str())?,
        method,
        url,
        status,
        bytes,
        referer: c.get(8)?.as_str().to_string(),
        ua: c.get(9)?.as_str().to_string(),
    })
}

fn parse_common(line: &str) -> Option<Entry> {
    let c = common_re().captures(line)?;
    let status: u16 = c.get(6)?.as_str().parse().ok()?;
    let bytes = c
        .get(7)
        .and_then(|m| m.as_str().parse::<u64>().ok())
        .unwrap_or(0);
    let (method, url) = split_request(c.get(5)?.as_str());
    Some(Entry {
        ip: c.get(1)?.as_str().to_string(),
        time: parse_time(c.get(4)?.as_str())?,
        method,
        url,
        status,
        bytes,
        referer: String::new(),
        ua: String::new(),
    })
}

/// 按指定格式解析一行；返回 None 表示该行不符合（计入 failed）。
pub fn parse_line(line: &str, fmt: Format) -> Option<Entry> {
    let s = line.trim_end_matches(['\r', '\n']);
    if s.is_empty() {
        return None;
    }
    match fmt {
        Format::Combined => parse_combined(s),
        Format::Common => parse_common(s),
        Format::JsonLines => parse_json_line(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMBINED: &str = r#"203.0.113.7 - - [14/Sep/2026:09:41:22 +0800] "GET /wp-admin.php HTTP/1.1" 404 153 "-" "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)""#;
    const COMMON: &str = r#"198.51.100.2 - - [14/Sep/2026:10:00:01 +0800] "GET /index.html HTTP/1.1" 200 512"#;
    const JSONL: &str = r#"{"remote_addr":"192.0.2.9","time_local":"14/Sep/2026:11:20:30 +0800","request":"HEAD /pricing HTTP/1.1","status":200,"body_bytes_sent":0,"http_user_agent":"GPTBot/1.0"}"#;

    #[test]
    fn detect_combined() {
        assert_eq!(detect_format(COMBINED), Some(Format::Combined));
    }

    #[test]
    fn detect_common() {
        assert_eq!(detect_format(COMMON), Some(Format::Common));
    }

    #[test]
    fn detect_json() {
        assert_eq!(detect_format(JSONL), Some(Format::JsonLines));
    }

    #[test]
    fn parse_combined_entry() {
        let e = parse_line(COMBINED, Format::Combined).unwrap();
        assert_eq!(e.ip, "203.0.113.7");
        assert_eq!(e.url, "/wp-admin.php");
        assert_eq!(e.status, 404);
        assert_eq!(e.time.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-09-14 09:41:22");
    }

    #[test]
    fn parse_common_entry() {
        let e = parse_line(COMMON, Format::Common).unwrap();
        assert_eq!(e.url, "/index.html");
        assert_eq!(e.status, 200);
        assert!(e.ua.is_empty());
    }

    #[test]
    fn parse_json_entry() {
        let e = parse_line(JSONL, Format::JsonLines).unwrap();
        assert_eq!(e.ip, "192.0.2.9");
        assert_eq!(e.url, "/pricing");
        assert_eq!(e.status, 200);
        assert_eq!(e.method, "HEAD");
    }

    #[test]
    fn reject_garbage() {
        assert_eq!(detect_format("hello world this is not a log"), None);
        assert!(parse_line("hello", Format::Combined).is_none());
    }
}
