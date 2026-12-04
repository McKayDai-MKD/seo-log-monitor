# seo-log-monitor

自托管的爬虫访问监控工具：**什么爬虫、在什么时间、爬了哪些链接**，一图看清。

单二进制、零数据库、数据不出你的机器。

```
1. 下载（或 cargo build 编译）一个可执行文件
2. ./seo-log-monitor --log /var/log/nginx/access.log
3. 浏览器打开 http://localhost:8080
```

![总览](docs/screenshot-overview.png)

**爬虫明细**（按类别分组，每组说明该类爬虫的含义与应对策略）：

![爬虫明细](docs/screenshot-bots.png)

**异常告警**（伪装爬虫 / 高频 404 自动识别）：

![异常告警](docs/screenshot-alerts.png)

## 下载

到 [Releases](https://github.com/McKayDai-MKD/seo-log-monitor/releases) 页面下载单个可执行文件（当前提供 Windows x64），无需安装任何依赖。

Linux / macOS 用户请自行编译（见下节），或等待后续版本的对应平台构建。

## 工作原理

```mermaid
flowchart LR
    A["nginx access.log<br/>combined / JSON lines"] --> B["parser.rs<br/>格式自动识别"]
    B --> C["ua.rs<br/>爬虫指纹分类"]
    C --> D["aggregate.rs<br/>按爬虫 / 小时 / URL / 状态码聚合"]
    D --> E["告警规则<br/>伪装爬虫 · 高频 404"]
    D --> F["web.rs<br/>内嵌 HTML + ECharts"]
    E --> F
    F --> G["浏览器 localhost:8080"]
```

告警判定写在 `aggregate.rs` 里，两条规则：

- **伪装爬虫**：UA 自称 Googlebot/Bingbot 等主流爬虫，但该 IP 的 404 次数 ≥ 20 且占比 > 20%
- **高频 404**：单个 IP 在统计范围内 404 ≥ 100

前者比后者重要——真正的搜索爬虫很少大量撞 404，撞的多的多半是扫描器套了个假 UA。

## 为什么是它

| | CrawlSEO 等面板方案 | seo-log-monitor |
|---|---|---|
| 运行依赖 | Docker + PostgreSQL + Node | **一个二进制文件** |
| 数据来源 | 主动爬自己的站（模拟审计） | **真实访问日志（爬虫实际行为）** |
| 数据去向 | 存入数据库 | **全程在你的机器，无任何外部请求** |
| 运行成本 | 需要 API Key / 服务器 | **零成本，吞吐只受 CPU 限制** |

## 功能

- **格式自动识别**：Nginx `combined` / `common`、JSON lines（Docker 常见）开箱即用，无需配置
- **爬虫指纹识别**：中文搜索引擎优先（百度/搜狗/360/必应），覆盖 Googlebot、Bingbot、Yandex 等；AI 爬虫分两类——训练语料（GPTBot、CCBot、ClaudeBot、Bytespider 等）与 AI 引用（OAI-SearchBot、PerplexityBot、Claude-User 等）；SEO 工具爬虫（Ahrefs、Semrush、MJ12 等）
- **四个视角**：
  - 总览：请求趋势（按小时堆叠）、爬虫构成、被爬 Top 页面
  - 爬虫明细：每个爬虫的请求量、覆盖 URL 数、状态码分布
  - 页面与链接：链接热度排行、URL 分组 × 24 小时抓取热力图
  - 异常告警：伪装爬虫检测（自称 Googlebot 但 404 占比异常）、高频 404
- **时间范围筛选**：今日 / 7 天 / 30 天 / 全部，作用于所有页面（含异常检测）
- **实时监控**：tail 模式每 5 秒增量解析，dashboard 每 10 秒自动刷新，无需手动刷新页面

## 隐私

日志数据只在本机解析和展示，程序运行期间**不发起任何网络请求**（不调用任何 API，包括大模型）。

## 构建

需要 Rust 1.75+：

```bash
cargo build --release
# 产物：target/release/seo-log-monitor(.exe)
```

## 使用

```bash
seo-log-monitor --log /var/log/nginx/access.log              # 实时监控（默认）
seo-log-monitor --log access.log --port 9090                 # 指定端口
seo-log-monitor --log access.log --no-monitor                # 一次性分析
```

CDN 后面（如 Cloudflare）拿不到源站日志？先通过 Cloudflare Logpush / 日志导出拿到访问日志，再喂给本工具。

## 路线图

- [ ] 从 nginx.conf 自动提取 `log_format`，任意自定义格式零配置支持
- [ ] YAML 自定义格式规则（格式字符串 → 正则）/ 外部指纹规则文件（新爬虫免重编译）
- [ ] Googlebot 反向 DNS 验证（官方推荐的真伪判定）
- [ ] 抓取频率突增告警、Webhook 通知
- [ ] gz 历史日志一次性分析
- [ ] 可选 MCP Server（在 AI 助手里直接问"昨天哪些页面被爬得最多"）

## 协议

MIT © [MK Service](https://www.mk-service.cn)
