//! keyset 分页游标：把上一页最后一条的排序键与 id 编码成 base64url(JSON)。
//!
//! 游标是不透明字符串，客户端只应原样回传；解析失败统一返回 422（`query.cursor`）。

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};

use crate::error::{ApiResult, AppError};
use crate::sqlutil::Param;

const CURSOR_VERSION: u8 = 1;

#[derive(Debug, Clone)]
pub enum CursorKey {
    Text(String),
    Int(i64),
    Float(f64),
    /// 排序只依赖 id（例如按注册顺序排列的账户列表）。
    None,
}

impl CursorKey {
    fn bind(&self) -> Option<Param> {
        match self {
            CursorKey::Text(value) => Some(Param::Text(value.clone())),
            CursorKey::Int(value) => Some(Param::Int(*value)),
            CursorKey::Float(value) => Some(Param::Float(*value)),
            CursorKey::None => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Payload {
    v: u8,
    id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    s: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    n: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    f: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Cursor {
    pub id: i64,
    pub key: CursorKey,
}

impl Cursor {
    pub fn new(id: i64, key: CursorKey) -> Self {
        Self { id, key }
    }

    pub fn encode(&self) -> String {
        let payload = match &self.key {
            CursorKey::Text(value) => Payload {
                v: CURSOR_VERSION,
                id: self.id,
                s: Some(value.clone()),
                n: None,
                f: None,
            },
            CursorKey::Int(value) => Payload {
                v: CURSOR_VERSION,
                id: self.id,
                s: None,
                n: Some(*value),
                f: None,
            },
            CursorKey::Float(value) => Payload {
                v: CURSOR_VERSION,
                id: self.id,
                s: None,
                n: None,
                f: Some(*value),
            },
            CursorKey::None => Payload {
                v: CURSOR_VERSION,
                id: self.id,
                s: None,
                n: None,
                f: None,
            },
        };
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        URL_SAFE_NO_PAD.encode(bytes)
    }

    pub fn decode(raw: &str) -> ApiResult<Self> {
        let invalid = || {
            AppError::validation("query.cursor", "cursor 无效，请从第一页重新获取")
        };
        let bytes = URL_SAFE_NO_PAD.decode(raw.trim()).map_err(|_| invalid())?;
        let payload: Payload = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if payload.v != CURSOR_VERSION || payload.id <= 0 {
            return Err(invalid());
        }
        let key = match (payload.s, payload.n, payload.f) {
            (Some(value), None, None) => CursorKey::Text(value),
            (None, Some(value), None) => CursorKey::Int(value),
            (None, None, Some(value)) if value.is_finite() => CursorKey::Float(value),
            (None, None, None) => CursorKey::None,
            _ => return Err(invalid()),
        };
        Ok(Self {
            id: payload.id,
            key,
        })
    }

    /// 校验游标里的排序键类型与当前排序一致，避免把其它排序的游标拼进 SQL。
    pub fn validate_kind(&self, expected: &str) -> ApiResult<()> {
        let ok = matches!(
            (expected, &self.key),
            ("text", CursorKey::Text(_))
                | ("int", CursorKey::Int(_))
                | ("float", CursorKey::Float(_))
                | ("none", CursorKey::None)
        );
        if ok {
            Ok(())
        } else {
            Err(AppError::validation(
                "query.cursor",
                "cursor 与当前排序方式不匹配",
            ))
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Direction {
    Asc,
    Desc,
}

/// 生成 keyset 过滤条件（不含前导 AND），并按顺序把绑定值追加到 `params`。
///
/// 排序必须是 `(expr, id_expr)` 同向（升序都用 `>`，降序都用 `<`）。
pub fn keyset_condition(
    expr: &str,
    id_expr: &str,
    dir: Direction,
    cursor: &Cursor,
    params: &mut Vec<Param>,
) -> ApiResult<String> {
    let (op, id_op) = match dir {
        Direction::Asc => (">", ">"),
        Direction::Desc => ("<", "<"),
    };
    if matches!(cursor.key, CursorKey::None) {
        params.push(Param::Int(cursor.id));
        return Ok(format!("({id_expr} {id_op} ?)"));
    }
    if expr.is_empty() {
        return Err(AppError::validation("query.cursor", "cursor 与当前排序方式不匹配"));
    }
    let Some(param) = cursor.key.bind() else {
        return Err(AppError::validation("query.cursor", "cursor 与当前排序方式不匹配"));
    };
    params.push(param.clone());
    params.push(param);
    params.push(Param::Int(cursor.id));
    Ok(format!(
        "(({expr} {op} ?) OR ({expr} = ? AND {id_expr} {id_op} ?))"
    ))
}

/// 把可选 cursor 查询参数解析为游标；空串按未提供处理。
pub fn parse_cursor(raw: Option<&str>) -> ApiResult<Option<Cursor>> {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        Some(text) => Ok(Some(Cursor::decode(text)?)),
        None => Ok(None),
    }
}
