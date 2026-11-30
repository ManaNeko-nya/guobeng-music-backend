//! 搜索条件：`scope` / `field` / `match` 的解析与 SQL 片段生成。
//!
//! 三个列表接口与统一 `/search` 共用这里的片段，保证同一关键字在各入口语义一致。
//! 别名约定：歌曲 `t` + 专辑 `al`，专辑 `al`，艺人 `ar`。
//!
//! `exact` / `contains` 是严格条件；`fuzzy` 走本节末尾的分词加权评分，
//! 由三个列表接口各自取回候选并按分数排序，零命中再退回默认列表。

use crate::error::AppError;
use crate::services::like_pattern;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Track,
    Album,
    Artist,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Description,
    Tag,
    Name,
    Bio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    /// 默认：子串匹配，field 留空时跨多个字段。
    #[default]
    Fuzzy,
    /// 完全等于关键字。
    Exact,
    /// 子串包含关键字，只作用于指定字段。
    Contains,
}

/// 一段可直接拼进 WHERE 的条件（不含前导 AND），参数按出现顺序绑定。
pub struct Clause {
    pub sql: String,
    pub params: Vec<String>,
}

impl Clause {
    fn new(sql: String, params: Vec<String>) -> Self {
        Self { sql, params }
    }

    fn or(parts: Vec<Clause>) -> Self {
        let sql = parts
            .iter()
            .map(|part| part.sql.clone())
            .collect::<Vec<_>>()
            .join(" OR ");
        let params = parts.into_iter().flat_map(|part| part.params).collect();
        Clause::new(format!("({sql})"), params)
    }
}

pub fn parse_scope(raw: Option<&str>) -> Result<Scope, AppError> {
    match non_empty(raw) {
        None => Ok(Scope::Track),
        Some("track") => Ok(Scope::Track),
        Some("album") => Ok(Scope::Album),
        Some("artist") => Ok(Scope::Artist),
        Some(_) => Err(AppError::validation(
            "query.scope",
            "只支持 track / album / artist",
        )),
    }
}

pub fn parse_field(scope: Scope, raw: Option<&str>) -> Result<Option<Field>, AppError> {
    let Some(value) = non_empty(raw) else {
        return Ok(None);
    };
    let field = match (scope, value) {
        (Scope::Track, "title") => Field::Title,
        (Scope::Track, "tag") => Field::Tag,
        (Scope::Album, "title") => Field::Title,
        (Scope::Album, "description") => Field::Description,
        (Scope::Album, "tag") => Field::Tag,
        (Scope::Artist, "name") => Field::Name,
        (Scope::Artist, "bio") => Field::Bio,
        _ => {
            return Err(AppError::validation("query.field", allowed_fields(scope)));
        }
    };
    Ok(Some(field))
}

pub fn parse_match(raw: Option<&str>) -> Result<MatchMode, AppError> {
    match non_empty(raw) {
        None | Some("fuzzy") => Ok(MatchMode::Fuzzy),
        Some("exact") => Ok(MatchMode::Exact),
        Some("contains") => Ok(MatchMode::Contains),
        Some(_) => Err(AppError::validation(
            "query.match",
            "只支持 fuzzy / exact / contains",
        )),
    }
}

fn non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|value| !value.is_empty())
}

fn allowed_fields(scope: Scope) -> &'static str {
    match scope {
        Scope::Track => "只支持 title / tag",
        Scope::Album => "只支持 title / description / tag",
        Scope::Artist => "只支持 name / bio",
    }
}

/// 列比较：exact 用 NOCASE 等值，contains/fuzzy 用子串。
fn compare(expr: &str, mode: MatchMode, keyword: &str) -> Clause {
    match mode {
        MatchMode::Exact => Clause::new(
            format!("{expr} = ? COLLATE NOCASE"),
            vec![keyword.to_string()],
        ),
        MatchMode::Fuzzy | MatchMode::Contains => Clause::new(
            format!("{expr} LIKE ? ESCAPE '\\'"),
            vec![like_pattern(keyword)],
        ),
    }
}

fn exists(select: &str, condition: Clause) -> Clause {
    Clause::new(
        format!("EXISTS ({select} AND {})", condition.sql),
        condition.params,
    )
}

fn alias_name(alias: &str, mode: MatchMode, keyword: &str) -> Clause {
    compare(&format!("{alias}.name"), mode, keyword)
}

/// 歌曲的标签字段：歌曲自身标签 + 所属专辑标签（专辑标签对歌曲继承）。
fn track_tag(mode: MatchMode, keyword: &str) -> Clause {
    Clause::or(vec![
        exists(
            "SELECT 1 FROM track_tags st WHERE st.track_id = t.id",
            alias_name("st", mode, keyword),
        ),
        exists(
            "SELECT 1 FROM album_tags at WHERE at.album_id = al.id",
            alias_name("at", mode, keyword),
        ),
    ])
}

fn album_tag(mode: MatchMode, keyword: &str) -> Clause {
    exists(
        "SELECT 1 FROM album_tags at WHERE at.album_id = al.id",
        alias_name("at", mode, keyword),
    )
}

fn album_main_artist(mode: MatchMode, keyword: &str) -> Clause {
    exists(
        "SELECT 1 FROM artists a WHERE a.id = al.artist_id",
        alias_name("a", mode, keyword),
    )
}

fn track_artist(mode: MatchMode, keyword: &str) -> Clause {
    exists(
        "SELECT 1 FROM track_artists ta JOIN artists a2 ON a2.id = ta.artist_id WHERE ta.track_id = t.id",
        alias_name("a2", mode, keyword),
    )
}

/// 歌曲：默认跨歌曲名 / 专辑名 / 专辑主艺人 / 专辑标签 / 歌曲标签 / 歌曲艺人。
/// 指定 field 时只看该字段；`tag` = 歌曲标签 ∪ 所属专辑标签。
pub fn track_clause(field: Option<Field>, mode: MatchMode, keyword: &str) -> Clause {
    match field {
        Some(Field::Title) => compare("t.title", mode, keyword),
        Some(Field::Tag) => track_tag(mode, keyword),
        Some(_) => unreachable!("歌曲字段已由 parse_field 限定为 title / tag"),
        None => Clause::or(vec![
            compare("t.title", mode, keyword),
            compare("al.title", mode, keyword),
            album_main_artist(mode, keyword),
            // 专辑标签已含在 track_tag 的继承里，不重复 EXISTS。
            track_tag(mode, keyword),
            track_artist(mode, keyword),
        ]),
    }
}

/// 专辑：默认跨标题 / 简介 / 专辑主艺人 / 专辑标签。
pub fn album_clause(field: Option<Field>, mode: MatchMode, keyword: &str) -> Clause {
    match field {
        Some(Field::Title) => compare("al.title", mode, keyword),
        Some(Field::Description) => compare("al.description", mode, keyword),
        Some(Field::Tag) => album_tag(mode, keyword),
        Some(_) => unreachable!("专辑字段已由 parse_field 限定"),
        None => Clause::or(vec![
            compare("al.title", mode, keyword),
            compare("al.description", mode, keyword),
            album_main_artist(mode, keyword),
            album_tag(mode, keyword),
        ]),
    }
}

/// 艺人：默认跨名称 / 简介。
pub fn artist_clause(field: Option<Field>, mode: MatchMode, keyword: &str) -> Clause {
    match field {
        Some(Field::Name) => compare("ar.name", mode, keyword),
        Some(Field::Bio) => compare("ar.bio", mode, keyword),
        Some(_) => unreachable!("艺人字段已由 parse_field 限定为 name / bio"),
        None => Clause::or(vec![
            compare("ar.name", mode, keyword),
            compare("ar.bio", mode, keyword),
        ]),
    }
}

// ------------------------------ 匹配率与阈值 ------------------------------

/// 标题覆盖率达到该比例即进入第一梯队。
pub const TITLE_THRESHOLD: f64 = 0.60;
/// 标签等次要字段覆盖率达到该比例即进入第二梯队。
pub const SECONDARY_THRESHOLD: f64 = 0.50;
/// 低于该比例一律不返回（八竿子打不着）。
pub const MIN_RATE: f64 = 0.10;
/// 单次检索参与内存排序的候选上限，超出按 id 倒序截断。
pub const MAX_CANDIDATES: i64 = 5000;

/// 查询的有效字符：去空白与标点、转小写、去重。中文按单字计。
pub fn effective_chars(keyword: &str) -> Vec<char> {
    let mut chars: Vec<char> = Vec::new();
    for ch in keyword.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() && !chars.contains(&ch) {
            chars.push(ch);
        }
    }
    chars
}

/// 匹配率：先切词，只有整词出现在 `text` 中才计入该词的字符。
/// 命中字符数 ÷ 查询有效字符数，长文本不能靠散落的字母凑满。
pub fn coverage(chars: &[char], tokens: &[String], text: &str) -> f64 {
    if chars.is_empty() {
        return 0.0;
    }
    let lower = text.to_lowercase();
    let mut hit: std::collections::HashSet<char> = std::collections::HashSet::new();
    for token in tokens {
        if lower.contains(token.as_str()) {
            hit.extend(token.chars());
        }
    }
    let count = chars.iter().filter(|ch| hit.contains(ch)).count();
    count as f64 / chars.len() as f64
}

/// 一个候选的梯队与匹配率。
pub struct Rank {
    /// 0 = 标题达阈值，1 = 次要字段达阈值，2 = 都未达阈值但过下限。
    pub group: u8,
    pub rate: f64,
}

impl Rank {
    /// 梯队升序 → 匹配率降序 → id 倒序。
    pub fn order(&self, other: &Rank) -> std::cmp::Ordering {
        self.group.cmp(&other.group).then(
            other
                .rate
                .partial_cmp(&self.rate)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    }
}

/// 计算匹配率并判定梯队；低于下限返回 `None`。
///
/// `field` 为空时标题与次要字段都参与；指定字段时只看该字段。
pub fn rank(
    chars: &[char],
    tokens: &[String],
    field: Option<Field>,
    title: &str,
    secondary: &str,
) -> Option<Rank> {
    let title_rate = coverage(chars, tokens, title);
    let secondary_rate = coverage(chars, tokens, secondary);
    let (group, rate) = match field {
        Some(Field::Title) | Some(Field::Name) => {
            if title_rate < MIN_RATE {
                return None;
            }
            if title_rate >= TITLE_THRESHOLD {
                (0, title_rate)
            } else {
                (2, title_rate)
            }
        }
        Some(_) => {
            if secondary_rate < MIN_RATE {
                return None;
            }
            if secondary_rate >= SECONDARY_THRESHOLD {
                (1, secondary_rate)
            } else {
                (2, secondary_rate)
            }
        }
        None => {
            let best = title_rate.max(secondary_rate);
            if best < MIN_RATE {
                return None;
            }
            if title_rate >= TITLE_THRESHOLD {
                (0, title_rate)
            } else if secondary_rate >= SECONDARY_THRESHOLD {
                (1, secondary_rate)
            } else {
                (2, best)
            }
        }
    };
    Some(Rank { group, rate })
}

// ------------------------------ fuzzy 加权评分 ------------------------------

/// 分词上限。每个词在多个字段上各生成一条 LIKE，词越多单次查询越慢。
const MAX_TOKENS: usize = 14;

/// 评分表达式；`params` 按 `?` 出现顺序绑定。
pub struct ScoreExpr {
    pub expr: String,
    pub params: Vec<String>,
}

struct ScoreBuilder {
    parts: Vec<String>,
    params: Vec<String>,
}

impl ScoreBuilder {
    fn new() -> Self {
        Self { parts: Vec::new(), params: Vec::new() }
    }

    fn contains(&mut self, expr: &str, weight: i64, pattern: &str) {
        self.parts
            .push(format!("CASE WHEN {expr} LIKE ? ESCAPE '\\' THEN {weight} ELSE 0 END"));
        self.params.push(pattern.to_string());
    }

    fn exists(&mut self, select: &str, column: &str, weight: i64, pattern: &str) {
        self.parts.push(format!(
            "CASE WHEN EXISTS ({select} AND {column} LIKE ? ESCAPE '\\') THEN {weight} ELSE 0 END"
        ));
        self.params.push(pattern.to_string());
    }

    fn equals(&mut self, expr: &str, weight: i64, keyword: &str) {
        self.parts.push(format!(
            "CASE WHEN {expr} = ? COLLATE NOCASE THEN {weight} ELSE 0 END"
        ));
        self.params.push(keyword.to_string());
    }

    fn exists_equals(&mut self, select: &str, column: &str, weight: i64, keyword: &str) {
        self.parts.push(format!(
            "CASE WHEN EXISTS ({select} AND {column} = ? COLLATE NOCASE) THEN {weight} ELSE 0 END"
        ));
        self.params.push(keyword.to_string());
    }

    fn build(self) -> ScoreExpr {
        if self.parts.is_empty() {
            return ScoreExpr { expr: "0".to_string(), params: Vec::new() };
        }
        ScoreExpr { expr: format!("({})", self.parts.join(" + ")), params: self.params }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharKind {
    Other,
    Cjk,
    Letter,
    Digit,
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF        // 假名
            | 0x3400..=0x4DBF  // 扩展 A
            | 0x4E00..=0x9FFF  // 基本汉字
            | 0xAC00..=0xD7AF  // 谚文
            | 0xF900..=0xFAFF  // 兼容汉字
    )
}

fn char_kind(ch: char) -> CharKind {
    if is_cjk(ch) {
        CharKind::Cjk
    } else if ch.is_alphabetic() {
        CharKind::Letter
    } else if ch.is_numeric() {
        CharKind::Digit
    } else {
        CharKind::Other
    }
}

/// 按标点/空格切段，并在汉字与拉丁字母交界处再切一刀（`番剧OP第2季` → 番剧 / OP / 第2季）。
fn segments(keyword: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut prev = CharKind::Other;
    for ch in keyword.chars() {
        let kind = char_kind(ch);
        if kind == CharKind::Other {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            prev = CharKind::Other;
            continue;
        }
        let boundary = matches!(
            (prev, kind),
            (CharKind::Cjk, CharKind::Letter) | (CharKind::Letter, CharKind::Cjk)
        );
        if boundary && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        current.push(ch);
        // 数字不改变前一个字符的类别，`第2季` 不会被数字切断。
        if kind != CharKind::Digit {
            prev = kind;
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn push_token(tokens: &mut Vec<String>, raw: &str) {
    let value = raw.to_lowercase();
    if value.is_empty() || tokens.iter().any(|item| item == &value) {
        return;
    }
    tokens.push(value);
}

/// 整段（长度有限）+ 中文二元组；拉丁词只保留整词，不拆字母对。
/// 超限时保留首尾，避免长句尾部的关键词被截掉。
pub fn tokenize(keyword: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for segment in segments(keyword) {
        let chars: Vec<char> = segment.chars().collect();
        if chars.len() <= 24 {
            push_token(&mut tokens, &segment);
        }
        if matches!(chars.first(), Some(ch) if is_cjk(*ch)) {
            for pair in chars.windows(2) {
                push_token(&mut tokens, &pair.iter().collect::<String>());
            }
        }
    }
    if tokens.len() > MAX_TOKENS {
        let head = MAX_TOKENS / 2;
        let tail = MAX_TOKENS - head;
        let mut trimmed: Vec<String> = tokens.iter().take(head).cloned().collect();
        for item in tokens.iter().skip(tokens.len() - tail) {
            if !trimmed.contains(item) {
                trimmed.push(item.clone());
            }
        }
        tokens = trimmed;
    }
    tokens
}

/// 歌曲：标题与歌曲标签权重最高，专辑名 / 专辑标签 / 艺人名次之。
/// 标签字段同时吃歌曲自身标签与所属专辑标签，专辑标签权重略低。
pub fn track_score(track: &str, album: &str, field: Option<Field>, keyword: &str) -> ScoreExpr {
    let tokens = tokenize(keyword);
    let mut builder = ScoreBuilder::new();
    let want_title = matches!(field, None | Some(Field::Title));
    let want_tag = matches!(field, None | Some(Field::Tag));
    let broad = field.is_none();

    for token in &tokens {
        let pattern = like_pattern(token);
        if want_title {
            builder.contains(&format!("{track}.title"), 60, &pattern);
        }
        if want_tag {
            builder.exists(
                &format!("SELECT 1 FROM track_tags st WHERE st.track_id = {track}.id"),
                "st.name",
                50,
                &pattern,
            );
            builder.exists(
                &format!("SELECT 1 FROM album_tags at WHERE at.album_id = {album}.id"),
                "at.name",
                45,
                &pattern,
            );
        }
        if broad {
            builder.contains(&format!("{album}.title"), 30, &pattern);
            builder.exists(
                &format!(
                    "SELECT 1 FROM track_artists ta JOIN artists aa ON aa.id = ta.artist_id \
                     WHERE ta.track_id = {track}.id"
                ),
                "aa.name",
                30,
                &pattern,
            );
            builder.exists(
                &format!("SELECT 1 FROM artists am WHERE am.id = {album}.artist_id"),
                "am.name",
                25,
                &pattern,
            );
        }
    }
    if want_title {
        builder.equals(&format!("{track}.title"), 200, keyword);
    }
    if want_tag {
        builder.exists_equals(
            &format!("SELECT 1 FROM track_tags st WHERE st.track_id = {track}.id"),
            "st.name",
            150,
            keyword,
        );
        builder.exists_equals(
            &format!("SELECT 1 FROM album_tags at WHERE at.album_id = {album}.id"),
            "at.name",
            120,
            keyword,
        );
    }
    builder.build()
}

/// 专辑：标题与专辑标签权重最高，简介 / 主艺人次之。
pub fn album_score(album: &str, field: Option<Field>, keyword: &str) -> ScoreExpr {
    let tokens = tokenize(keyword);
    let mut builder = ScoreBuilder::new();
    let want_title = matches!(field, None | Some(Field::Title));
    let want_tag = matches!(field, None | Some(Field::Tag));
    let broad = field.is_none();

    for token in &tokens {
        let pattern = like_pattern(token);
        if want_title {
            builder.contains(&format!("{album}.title"), 60, &pattern);
        }
        if want_tag {
            builder.exists(
                &format!("SELECT 1 FROM album_tags at WHERE at.album_id = {album}.id"),
                "at.name",
                50,
                &pattern,
            );
        }
        if broad {
            builder.contains(&format!("{album}.description"), 30, &pattern);
            builder.exists(
                &format!("SELECT 1 FROM artists am WHERE am.id = {album}.artist_id"),
                "am.name",
                25,
                &pattern,
            );
        }
    }
    if want_title {
        builder.equals(&format!("{album}.title"), 200, keyword);
    }
    if want_tag {
        builder.exists_equals(
            &format!("SELECT 1 FROM album_tags at WHERE at.album_id = {album}.id"),
            "at.name",
            150,
            keyword,
        );
    }
    builder.build()
}

/// 艺人：名称优先，简介次之。
pub fn artist_score(artist: &str, field: Option<Field>, keyword: &str) -> ScoreExpr {
    let tokens = tokenize(keyword);
    let mut builder = ScoreBuilder::new();
    let want_name = matches!(field, None | Some(Field::Name));

    for token in &tokens {
        let pattern = like_pattern(token);
        if want_name {
            builder.contains(&format!("{artist}.name"), 60, &pattern);
        } else {
            builder.contains(&format!("{artist}.bio"), 25, &pattern);
        }
    }
    if want_name {
        builder.equals(&format!("{artist}.name"), 200, keyword);
    }
    builder.build()
}
