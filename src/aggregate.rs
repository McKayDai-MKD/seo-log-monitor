//! 聚合层：纯内存统计，无数据库。
//! 所有维度（爬虫 / URL / IP / 时间线 / 热力图）都落到「小时桶」上，
//! 任意时间范围（今日 / 7 天 / 30 天 / 全部）都可通过按桶加总得到，无需重扫日志。

use crate::parser::Entry;
use crate::ua::{self, Category};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// 时间范围（unix 秒）。start 为 None 表示不设下限（全部）。
#[derive(Clone, Copy)]
pub struct Range {
    pub start: Option<i64>,
    pub end: i64,
}

/// 单个爬虫在时间范围内的汇总（查询结果，非存储结构）。
#[derive(Default, Clone, Serialize)]
pub struct BotStat {
    pub name: String,
    pub category: String,
    pub requests: u64,
    pub urls: u64,
    pub last_seen: i64,
    pub s2xx: u64,
    pub s3xx: u64,
    pub s4xx: u64,
    pub s5xx: u64,
}

/// 单个 URL 在时间范围内的汇总。
#[derive(Default, Clone, Serialize)]
pub struct UrlStat {
    pub url: String,
    pub requests: u64,
    pub not_found: u64,
    pub top_bot: String,
    pub last_seen: i64,
}

/// 趋势图单点：某小时桶内各类爬虫的请求量。
#[derive(Default, Clone, Serialize)]
pub struct TimelinePoint {
    pub t: i64, // 小时桶起点（unix 秒）
    pub search: u64,
    pub ai_train: u64,
    pub ai_cite: u64,
    pub seo: u64,
    pub other: u64,
}

/// 异常事件。
#[derive(Clone, Serialize)]
pub struct Anomaly {
    pub kind: String,
    pub severity: String, // high | medium
    pub ip: String,
    pub summary: String,
    pub count: u64,
    pub first: i64,
    pub last: i64,
}

// ---------- 小时桶内的存储结构 ----------

#[derive(Default, Clone)]
struct BotHour {
    requests: u64,
    s2xx: u64,
    s3xx: u64,
    s4xx: u64,
    s5xx: u64,
}

#[derive(Default, Clone)]
struct UrlHour {
    requests: u64,
    not_found: u64,
    last: i64,
    /// 该小时内抓取此 URL 的各爬虫计数（用于「主要来源」与每爬虫 URL 去重）
    bots: HashMap<String, u64>,
}

#[derive(Default, Clone)]
struct IpHour {
    requests: u64,
    not_found: u64,
    claims_bot: Option<&'static str>,
    first: i64,
    last: i64,
}

#[derive(Default)]
struct HourAgg {
    /// 非爬虫（人类/未知）请求数
    human: u64,
    bots: HashMap<String, BotHour>,
    urls: HashMap<String, UrlHour>,
    ips: HashMap<String, IpHour>,
}

#[derive(Default)]
pub struct Aggregate {
    /// 爬虫名 -> 分类（指纹库静态已知，仅存一份映射）
    bot_meta: HashMap<String, Category>,
    /// 小时桶（unix 秒对齐 3600）-> 该小时的全部聚合
    hours: BTreeMap<i64, HourAgg>,
    pub first_seen: Option<i64>,
    pub last_seen: Option<i64>,
}

impl Aggregate {
    pub fn add(&mut self, e: &Entry) {
        let ts = e.time.timestamp();
        self.first_seen = Some(self.first_seen.map_or(ts, |x| x.min(ts)));
        self.last_seen = Some(self.last_seen.map_or(ts, |x| x.max(ts)));

        let bot = ua::classify(&e.ua);
        let bucket = ts - ts.rem_euclid(3600);
        let hour = self.hours.entry(bucket).or_default();

        if let Some(info) = &bot {
            self.bot_meta
                .entry(info.name.to_string())
                .or_insert(info.category);
            let stat = hour.bots.entry(info.name.to_string()).or_default();
            stat.requests += 1;
            match e.status {
                200..=299 => stat.s2xx += 1,
                300..=399 => stat.s3xx += 1,
                400..=499 => stat.s4xx += 1,
                _ => stat.s5xx += 1,
            }
            let url_stat = hour.urls.entry(e.url.clone()).or_default();
            url_stat.requests += 1;
            url_stat.last = url_stat.last.max(ts);
            if e.status == 404 {
                url_stat.not_found += 1;
            }
            *url_stat.bots.entry(info.name.to_string()).or_default() += 1;
        } else {
            hour.human += 1;
        }

        // IP 级统计（伪装判定需要「自称身份」+ 404 行为）
        let claims = bot
            .as_ref()
            .filter(|b| ua::SPOOFABLE.contains(&b.name))
            .map(|b| b.name);
        let ip_stat = hour.ips.entry(e.ip.clone()).or_default();
        ip_stat.requests += 1;
        if e.status == 404 {
            ip_stat.not_found += 1;
        }
        if let Some(c) = claims {
            ip_stat.claims_bot = Some(c);
        }
        ip_stat.first = if ip_stat.first == 0 { ts } else { ip_stat.first.min(ts) };
        ip_stat.last = ip_stat.last.max(ts);
    }

    /// 返回范围内的小时桶迭代器。
    fn in_range(&self, range: Range) -> impl Iterator<Item = (i64, &HourAgg)> {
        self.hours
            .range(range.start.unwrap_or(0)..=range.end)
            .map(|(t, h)| (*t, h))
    }

    /// 总览摘要：范围内总请求 / 人类请求 / 爬虫种类 / URL 数 / 首末时间。
    pub fn summary(&self, range: Range) -> Summary {
        let mut s = Summary::default();
        let bots = self.bots_list(range);
        let urls = self.top_urls(range, usize::MAX);
        s.total_bots = bots.len() as u64;
        s.total_urls = urls.len() as u64;
        s.anomaly_count = self.anomalies(range).len();
        for (_, h) in self.in_range(range) {
            s.total += h.human + h.bots.values().map(|b| b.requests).sum::<u64>();
            s.human += h.human;
        }
        s.first_seen = self
            .in_range(range)
            .map(|(t, _)| t)
            .min()
            .or(self.first_seen);
        s.last_seen = self.in_range(range).map(|(t, _)| t).max().or(self.last_seen);
        s
    }

    /// 爬虫列表（范围内汇总，按请求量降序）。
    pub fn bots_list(&self, range: Range) -> Vec<BotStat> {
        let mut acc: HashMap<String, BotStat> = HashMap::new();
        let mut url_sets: HashMap<String, std::collections::HashSet<String>> =
            HashMap::new();
        for (_, h) in self.in_range(range) {
            for (name, bh) in &h.bots {
                let s = acc.entry(name.clone()).or_insert_with(|| BotStat {
                    name: name.clone(),
                    category: self
                        .bot_meta
                        .get(name)
                        .map(|c| c.label().to_string())
                        .unwrap_or_else(|| Category::Other.label().to_string()),
                    ..Default::default()
                });
                s.requests += bh.requests;
                s.s2xx += bh.s2xx;
                s.s3xx += bh.s3xx;
                s.s4xx += bh.s4xx;
                s.s5xx += bh.s5xx;
            }
            // 每爬虫覆盖的 URL 去重：借 url.bots 的键
            for (url, uh) in &h.urls {
                for name in uh.bots.keys() {
                    url_sets.entry(name.clone()).or_default().insert(url.clone());
                }
            }
        }
        let mut v: Vec<BotStat> = acc.into_values().collect();
        for s in &mut v {
            s.urls = url_sets.get(&s.name).map(|set| set.len() as u64).unwrap_or(0);
        }
        v.sort_by(|a, b| b.requests.cmp(&a.requests));
        v
    }

    /// URL 排行（范围内汇总，按请求量降序，取前 n）。
    pub fn top_urls(&self, range: Range, n: usize) -> Vec<UrlStat> {
        let mut acc: HashMap<String, UrlStat> = HashMap::new();
        for (bucket, h) in self.in_range(range) {
            for (url, uh) in &h.urls {
                let s = acc.entry(url.clone()).or_insert_with(|| UrlStat {
                    url: url.clone(),
                    ..Default::default()
                });
                s.requests += uh.requests;
                s.not_found += uh.not_found;
                s.last_seen = s.last_seen.max(uh.last.max(bucket));
                if let Some((name, _)) = uh.bots.iter().max_by_key(|(_, c)| **c) {
                    s.top_bot = name.clone();
                }
            }
        }
        let mut v: Vec<UrlStat> = acc.into_values().collect();
        v.sort_by(|a, b| b.requests.cmp(&a.requests));
        v.truncate(n);
        v
    }

    /// 趋势图：范围内每个小时桶的分类计数（跳过无爬虫流量的桶）。
    pub fn timeline(&self, range: Range) -> Vec<TimelinePoint> {
        let mut v = Vec::new();
        for (t, h) in self.in_range(range) {
            let mut p = TimelinePoint { t, ..Default::default() };
            for (name, bh) in &h.bots {
                let cat = self.bot_meta.get(name).copied().unwrap_or(Category::Other);
                let target = match cat {
                    Category::SearchEngine => &mut p.search,
                    Category::AiTrain => &mut p.ai_train,
                    Category::AiCite => &mut p.ai_cite,
                    Category::SeoTool => &mut p.seo,
                    _ => &mut p.other,
                };
                *target += bh.requests;
            }
            if p.search + p.ai_train + p.ai_cite + p.seo + p.other > 0 {
                v.push(p);
            }
        }
        v
    }

    /// URL 前缀（首两段路径）× 24 小时热力矩阵，仅统计范围内数据。
    pub fn heatmap(&self, range: Range) -> (Vec<String>, Vec<Vec<u64>>) {
        // 本地时区偏移（秒）：桶对齐 UTC，需换算本地小时
        let tz = chrono::Local::now().offset().local_minus_utc() as i64;
        let mut prefix_tot: HashMap<String, u64> = HashMap::new();
        let mut per_prefix_hour: HashMap<String, [u64; 24]> = HashMap::new();
        for (bucket, h) in self.in_range(range) {
            let local_hour = ((bucket + tz).rem_euclid(86400) / 3600) as usize;
            for (url, uh) in &h.urls {
                let p = url_prefix(url);
                *prefix_tot.entry(p.clone()).or_default() += uh.requests;
                per_prefix_hour.entry(p).or_default()[local_hour] += uh.requests;
            }
        }
        let mut labels: Vec<(String, u64)> = prefix_tot.into_iter().collect();
        labels.sort_by(|a, b| b.1.cmp(&a.1));
        labels.truncate(8);

        let mut matrix = vec![vec![0u64; 24]; labels.len()];
        for (i, (label, _)) in labels.iter().enumerate() {
            if let Some(hours) = per_prefix_hour.get(label) {
                matrix[i].copy_from_slice(hours);
            }
        }
        (labels.into_iter().map(|(l, _)| l).collect(), matrix)
    }

    /// 异常检测（范围内）。规则：
    /// 1) 爬虫身份伪装（high）：自称主流搜索爬虫 + 404 ≥ 20 且 404 占比 > 20%
    /// 2) 高频 404 抓取（medium）：范围内 404 ≥ 100
    pub fn anomalies(&self, range: Range) -> Vec<Anomaly> {
        // 先按 IP 跨桶汇总
        let mut ips: HashMap<String, IpHour> = HashMap::new();
        for (_, h) in self.in_range(range) {
            for (ip, ih) in &h.ips {
                let s = ips.entry(ip.clone()).or_default();
                s.requests += ih.requests;
                s.not_found += ih.not_found;
                if ih.claims_bot.is_some() {
                    s.claims_bot = ih.claims_bot;
                }
                s.first = if s.first == 0 { ih.first } else { s.first.min(ih.first) };
                s.last = s.last.max(ih.last);
            }
        }
        let mut v = Vec::new();
        for (ip, s) in &ips {
            if let Some(bot_name) = s.claims_bot {
                if s.not_found >= 20 && s.not_found * 5 > s.requests {
                    v.push(Anomaly {
                        kind: "爬虫身份伪装".into(),
                        severity: "high".into(),
                        ip: ip.clone(),
                        summary: format!(
                            "IP {ip} 的 UA 自称 {bot_name}，但 {} 次请求中 {} 次为 404，疑似恶意扫描",
                            s.requests, s.not_found
                        ),
                        count: s.not_found,
                        first: s.first,
                        last: s.last,
                    });
                }
            }
            if s.not_found >= 100 {
                v.push(Anomaly {
                    kind: "高频 404 抓取".into(),
                    severity: "medium".into(),
                    ip: ip.clone(),
                    summary: format!(
                        "IP {ip} 产生 {} 次 404 请求，可能存在失效链接残留或目录爆破",
                        s.not_found
                    ),
                    count: s.not_found,
                    first: s.first,
                    last: s.last,
                });
            }
        }
        v.sort_by(|a, b| b.count.cmp(&a.count));
        v
    }
}

/// 总览摘要（范围内）。
#[derive(Default, Serialize)]
pub struct Summary {
    pub total: u64,
    pub human: u64,
    pub total_bots: u64,
    pub total_urls: u64,
    pub anomaly_count: usize,
    pub first_seen: Option<i64>,
    pub last_seen: Option<i64>,
}

fn url_prefix(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let mut parts = path.trim_start_matches('/').splitn(3, '/');
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) if !a.is_empty() => format!("/{a}/{b}"),
        (Some(a), _) if !a.is_empty() => format!("/{a}"),
        _ => "/".into(),
    }
}
