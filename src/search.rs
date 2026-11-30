//! 搜索条件：`scope` / `field` / `match` 的解析与 SQL 片段生成。
//!
//! 三个列表接口与统一 `/search` 共用这里的片段，保证同一关键字在各入口语义一致。
//! 别名约定：歌曲 `t` + 专辑 `al`，专辑 `al`，艺人 `ar`。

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

fn track_tag(mode: MatchMode, keyword: &str) -> Clause {
    exists(
        "SELECT 1 FROM track_tags st WHERE st.track_id = t.id",
        alias_name("st", mode, keyword),
    )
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
/// 指定 field 时只看该字段；`tag` 走关联表。
pub fn track_clause(field: Option<Field>, mode: MatchMode, keyword: &str) -> Clause {
    match field {
        Some(Field::Title) => compare("t.title", mode, keyword),
        Some(Field::Tag) => track_tag(mode, keyword),
        Some(_) => unreachable!("歌曲字段已由 parse_field 限定为 title / tag"),
        None => Clause::or(vec![
            compare("t.title", mode, keyword),
            compare("al.title", mode, keyword),
            album_main_artist(mode, keyword),
            album_tag(mode, keyword),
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
