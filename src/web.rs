//! Web 服务与 API：单二进制内嵌前端（rust-embed），内存聚合数据直接出 JSON。

use crate::aggregate::{Aggregate, Range};
use crate::parser::{self, Format};
use axum::extract::{Query, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use clap::Parser;
use rust_embed::RustEmbed;
use serde::Serialize;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

#[derive(Parser, Debug)]
#[command(
    name = "seo-log-monitor",
    version,
    about = "Self-hosted crawler access monitor - who crawled which URLs, when. Single binary, no database."
)]
pub struct Args {
    /// 访问日志文件路径（Nginx/Apache/JSON lines，自动识别格式）
    #[arg(short, long)]
    pub log: String,

    /// Dashboard 端口
    #[arg(long, default_value_t = 8080)]
    pub port: u16,

    /// 关闭实时 tail 监控，只做一次性分析
    #[arg(long, default_value_t = false)]
    pub no_monitor: bool,
}

#[derive(RustEmbed)]
#[folder = "web/"]
struct Assets;

#[derive(Serialize, Clone)]
pub struct Meta {
    pub file: String,
    pub format: String,
    pub mode: String, // live | oneshot
    pub entries: u64,
    pub errors: u64,
    pub last_update: i64,
    pub bytes_read: u64,
    pub file_size: u64,
}

pub struct AppState {
    pub agg: RwLock<Aggregate>,
    pub meta: RwLock<Meta>,
    pub log_path: PathBuf,
    pub monitor: bool,
}

pub type SharedState = Arc<AppState>;

pub async fn run(args: Args) {
    let format = detect_file_format(&args.log);
    let format = match format {
        Some(f) => f,
        None => {
            eprintln!(
                "无法识别日志格式。已支持：Nginx combined / common / JSON lines。\n\
                 请确认文件存在且包含至少一行完整日志。"
            );
            std::process::exit(1);
        }
    };
    eprintln!("已识别日志格式：{}", format.label());

    let state = Arc::new(AppState {
        agg: RwLock::new(Aggregate::default()),
        meta: RwLock::new(Meta {
            file: args.log.clone(),
            format: format.label().to_string(),
            mode: if args.no_monitor { "oneshot" } else { "live" }.into(),
            entries: 0,
            errors: 0,
            last_update: chrono::Utc::now().timestamp(),
            bytes_read: 0,
            file_size: 0,
        }),
        log_path: PathBuf::from(&args.log),
        monitor: !args.no_monitor,
    });

    ingest(state.clone(), format).await;
    eprintln!(
        "已解析 {} 条记录（失败 {} 条）",
        state.meta.read().unwrap().entries,
        state.meta.read().unwrap().errors
    );

    if state.monitor {
        let poll_state = state.clone();
        let poll_format = format;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                ingest(poll_state.clone(), poll_format).await;
            }
        });
        eprintln!("实时监控已开启（每 5 秒检查日志更新）");
    }

    let app = Router::new()
        .route("/api/overview", get(overview))
        .route("/api/bots", get(bots))
        .route("/api/urls", get(urls))
        .route("/api/anomalies", get(anomalies))
        .route("/api/heatmap", get(heatmap))
        .route("/api/meta", get(meta))
        .fallback(static_handler)
        .with_state(state.clone());

    let addr = SocketAddr::from(([0, 0, 0, 0], args.port));
    eprintln!("Dashboard 已启动：http://localhost:{}", args.port);
    let listener = tokio::net::TcpListener::bind(addr).await.expect("端口绑定失败");
    axum::serve(listener, app).await.unwrap();
}

fn detect_file_format(path: &str) -> Option<Format> {
    use std::io::BufRead;
    let f = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(f);
    for line in reader.lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(fmt) = parser::detect_format(&line) {
            return Some(fmt);
        }
        // 首个非空行探测失败则继续尝试下一行（容忍文件头注释等）
        if let Some(fmt2) = parser::detect_format(line.trim()) {
            return Some(fmt2);
        }
    }
    None
}

/// 全量/增量读取日志文件并解析进聚合器。
/// 结构：先异步把新增字节整体读入内存，再同步解析聚合（避免跨 await 持锁）。
async fn ingest(state: SharedState, format: Format) {
    let path = state.log_path.clone();
    let size = tokio::fs::metadata(&path).await.map(|m| m.len()).unwrap_or(0);
    let (mut offset, mut entries, mut errors) = {
        let m = state.meta.read().unwrap();
        (m.bytes_read, m.entries, m.errors)
    };
    if size < offset {
        // 日志轮转：从头重建
        offset = 0;
        entries = 0;
        errors = 0;
        *state.agg.write().unwrap() = Aggregate::default();
    }
    if size == offset {
        return;
    }

    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(_) => return,
    };
    file.seek(std::io::SeekFrom::Start(offset)).await.ok();
    let mut raw = Vec::with_capacity((size - offset) as usize + 16);
    if file.read_to_end(&mut raw).await.is_err() {
        return;
    }

    let mut new_offset = offset;
    let mut agg = state.agg.write().unwrap();
    for chunk in raw.split_inclusive(|b| *b == b'\n') {
        new_offset += chunk.len() as u64;
        let line = String::from_utf8_lossy(chunk);
        match parser::parse_line(&line, format) {
            Some(e) => {
                agg.add(&e);
                entries += 1;
            }
            None => {
                if !line.trim().is_empty() {
                    errors += 1;
                }
            }
        }
    }
    drop(agg);
    let mut m = state.meta.write().unwrap();
    m.entries = entries;
    m.errors = errors;
    m.bytes_read = new_offset;
    m.file_size = size;
    m.last_update = chrono::Utc::now().timestamp();
}

// ---------- API handlers ----------

fn json_response<T: Serialize>(v: &T) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_string(v).unwrap_or_default(),
    )
}

/// 解析 ?range= 参数（today | 7d | 30d | 缺省=全部）为时间范围。
#[derive(serde::Deserialize)]
struct RangeQ {
    range: Option<String>,
}

fn parse_range(q: &RangeQ) -> Range {
    // 上界不设限：日志里可能出现轻微超前的时间戳（时钟偏差/采样数据），
    // 范围语义只按下限过滤即可。
    let end = i64::MAX;
    let start = match q.range.as_deref() {
        Some("today") => {
            let now = chrono::Utc::now().timestamp();
            let tz = chrono::Local::now().offset().local_minus_utc() as i64;
            Some((now + tz) / 86400 * 86400 - tz)
        }
        Some("7d") => Some(chrono::Utc::now().timestamp() - 7 * 86400),
        Some("30d") => Some(chrono::Utc::now().timestamp() - 30 * 86400),
        _ => None,
    };
    Range { start, end }
}

async fn overview(
    State(st): State<SharedState>,
    Query(q): Query<RangeQ>,
) -> impl IntoResponse {
    let agg = st.agg.read().unwrap();
    let range = parse_range(&q);
    let summary = agg.summary(range);
    #[derive(Serialize)]
    #[serde(rename_all = "snake_case")]
    struct Overview {
        total: u64,
        human: u64,
        bots: u64,
        urls: u64,
        anomaly_count: usize,
        first_seen: Option<i64>,
        last_seen: Option<i64>,
        share: Vec<ShareItem>,
        top_urls: Vec<crate::aggregate::UrlStat>,
        timeline: Vec<crate::aggregate::TimelinePoint>,
    }
    #[derive(Serialize)]
    struct ShareItem {
        name: String,
        category: String,
        requests: u64,
    }
    let o = Overview {
        total: summary.total,
        human: summary.human,
        bots: summary.total_bots,
        urls: summary.total_urls,
        anomaly_count: summary.anomaly_count,
        first_seen: summary.first_seen,
        last_seen: summary.last_seen,
        share: agg
            .bots_list(range)
            .into_iter()
            .map(|b| ShareItem {
                name: b.name,
                category: b.category,
                requests: b.requests,
            })
            .collect(),
        top_urls: agg.top_urls(range, 10),
        timeline: agg.timeline(range),
    };
    json_response(&o)
}

async fn bots(
    State(st): State<SharedState>,
    Query(q): Query<RangeQ>,
) -> impl IntoResponse {
    let agg = st.agg.read().unwrap();
    json_response(&agg.bots_list(parse_range(&q)))
}

async fn urls(
    State(st): State<SharedState>,
    Query(q): Query<RangeQ>,
) -> impl IntoResponse {
    let agg = st.agg.read().unwrap();
    json_response(&agg.top_urls(parse_range(&q), 200))
}

async fn anomalies(
    State(st): State<SharedState>,
    Query(q): Query<RangeQ>,
) -> impl IntoResponse {
    let agg = st.agg.read().unwrap();
    json_response(&agg.anomalies(parse_range(&q)))
}

async fn heatmap(
    State(st): State<SharedState>,
    Query(q): Query<RangeQ>,
) -> impl IntoResponse {
    let agg = st.agg.read().unwrap();
    let (labels, matrix) = agg.heatmap(parse_range(&q));
    #[derive(Serialize)]
    struct Heat {
        labels: Vec<String>,
        matrix: Vec<Vec<u64>>,
    }
    json_response(&Heat { labels, matrix })
}

async fn meta(State(st): State<SharedState>) -> impl IntoResponse {
    let m = st.meta.read().unwrap().clone();
    json_response(&m)
}

// ---------- 静态资源 ----------

async fn static_handler(State(_st): State<SharedState>, uri: Uri) -> impl IntoResponse {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, mime.to_string())],
                content.data,
            )
                .into_response()
        }
        None => match Assets::get("index.html") {
            Some(content) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html".to_string())],
                content.data,
            )
                .into_response(),
            None => (StatusCode::NOT_FOUND, "not found").into_response(),
        },
    }
}
