//! 爬虫 UA 指纹识别：静态规则库，无任何模型/网络调用。
//! 中文搜索引擎优先（目标用户群体决定），覆盖 AI 爬虫与 SEO 工具爬虫。
//! 伪装检测思路：UA 自称主流搜索引擎爬虫、但行为异常（404 占比高），
//! 在 aggregate 层结合 IP 统计判定。

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Category {
    SearchEngine,
    /// 为大模型提供训练语料的采集器（GPTBot、CCBot 等）
    AiTrain,
    /// AI 搜索 / 问答的实时抓取，决定内容是否被 AI 回答引用（OAI-SearchBot 等）
    AiCite,
    SeoTool,
    Social,
    Other,
    Human,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::SearchEngine => "搜索引擎",
            Category::AiTrain => "AI 训练",
            Category::AiCite => "AI 引用",
            Category::SeoTool => "SEO 工具",
            Category::Social => "社交预览",
            Category::Other => "其他爬虫",
            Category::Human => "人类/未知",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BotInfo {
    pub name: &'static str,
    pub category: Category,
}

/// (ua 小写子串, 展示名, 分类)。顺序即优先级，先命中先赢。
const RULES: &[(&str, &str, Category)] = &[
    // —— 搜索引擎（中文优先）——
    ("baiduspider", "Baiduspider", Category::SearchEngine),
    ("sogou", "Sogou spider", Category::SearchEngine),
    ("360spider", "360Spider", Category::SearchEngine),
    ("haosouspider", "360Spider", Category::SearchEngine),
    ("yisouspider", "YisouSpider", Category::SearchEngine),
    ("petalbot", "PetalBot", Category::SeoTool), // 华为，先于 applebot
    ("googlebot", "Googlebot", Category::SearchEngine),
    ("bingbot", "Bingbot", Category::SearchEngine),
    ("yandexbot", "YandexBot", Category::SearchEngine),
    ("duckduckbot", "DuckDuckBot", Category::SearchEngine),
    ("applebot", "Applebot", Category::SearchEngine),
    ("slurp", "Yahoo! Slurp", Category::Other),
    // —— AI 爬虫：训练语料（决定模型"知道"你的内容，但不直接带来访问）——
    ("gptbot", "GPTBot", Category::AiTrain),
    ("ccbot", "CCBot", Category::AiTrain), // Common Crawl，多家模型语料上游
    ("google-extended", "Google-Extended", Category::AiTrain), // Gemini
    ("claudebot", "ClaudeBot", Category::AiTrain),
    ("anthropic-ai", "ClaudeBot", Category::AiTrain),
    ("bytespider", "Bytespider", Category::AiTrain), // 字节
    ("amazonbot", "Amazonbot", Category::AiTrain),
    ("meta-externalagent", "Meta-ExternalAgent", Category::AiTrain),
    ("facebookbot", "Meta-FacebookBot", Category::AiTrain),
    // —— AI 爬虫：引用（AI 搜索/问答实时抓取，带来 AI 回答内的曝光）——
    ("oai-searchbot", "OAI-SearchBot", Category::AiCite), // ChatGPT Search
    ("chatgpt-user", "ChatGPT-User", Category::AiCite), // 用户在 ChatGPT 内主动触发
    ("claude-user", "Claude-User", Category::AiCite), // 先于 claudebot 兜底之外的单列
    ("perplexitybot", "PerplexityBot", Category::AiCite),
    // —— SEO 工具爬虫 ——
    ("ahrefsbot", "AhrefsBot", Category::SeoTool),
    ("semrushbot", "SemrushBot", Category::SeoTool),
    ("mj12bot", "MJ12bot", Category::SeoTool),
    ("dotbot", "DotBot", Category::SeoTool),
    ("blexbot", "BLEXBot", Category::SeoTool),
    // —— 社交预览 ——
    ("facebookexternalhit", "Facebook", Category::Social),
    ("twitterbot", "Twitter", Category::Social),
];

/// UA 中可被伪装者复用的主流身份（用于结合 404 行为的伪装判定）。
pub const SPOOFABLE: &[&str] = &["Googlebot", "Bingbot", "Baiduspider"];

/// 返回 Some(BotInfo) 表示 UA 命中已知爬虫指纹；None 视为人类/未知访问。
pub fn classify(ua: &str) -> Option<BotInfo> {
    let lower = ua.to_lowercase();
    for (needle, name, cat) in RULES {
        if lower.contains(needle) {
            return Some(BotInfo {
                name,
                category: *cat,
            });
        }
    }
    // 泛化兜底：常见爬虫关键词但未收录
    if lower.contains("bot") || lower.contains("spider") || lower.contains("crawler") {
        return Some(BotInfo {
            name: "Unknown bot",
            category: Category::Other,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_engines() {
        assert_eq!(
            classify("Mozilla/5.0 (compatible; Baiduspider/2.0; +http://www.baidu.com/search/spider.html)").unwrap().name,
            "Baiduspider"
        );
        assert_eq!(
            classify("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)").unwrap().name,
            "Googlebot"
        );
        assert_eq!(
            classify("Mozilla/5.0 (compatible; bingbot/2.0)").unwrap().name,
            "Bingbot"
        );
    }

    #[test]
    fn ai_bots() {
        assert_eq!(classify("GPTBot/1.0").unwrap().category, Category::AiTrain);
        assert_eq!(
            classify("Mozilla/5.0 (compatible; ClaudeBot/1.0; +claudebot@anthropic.com)").unwrap().category,
            Category::AiTrain
        );
        // 引用类：AI 搜索 / 用户触发的实时抓取
        assert_eq!(classify("OAI-SearchBot/1.0; +https://openai.com/searchbot").unwrap().category, Category::AiCite);
        assert_eq!(classify("PerplexityBot/1.0; +https://perplexity.ai/perplexitybot").unwrap().category, Category::AiCite);
        assert_eq!(classify("Mozilla/5.0 (compatible; Claude-User/1.0; +Claude-User@anthropic.com)").unwrap().category, Category::AiCite);
    }

    #[test]
    fn human() {
        assert!(classify("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/120.0").is_none());
    }

    #[test]
    fn unknown_bot_fallback() {
        assert_eq!(
            classify("SomeRandomBot/2.0").unwrap().name,
            "Unknown bot"
        );
    }
}
