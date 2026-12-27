//! MySQL 查询能力。
//!
//! 当前只开放 SELECT 查询：不提供 INSERT / UPDATE / DELETE / DDL 等写操作。
//! 所有 SQL 都通过 mysql crate 的预处理语句执行，参数使用 `?` 占位符绑定。

use mysql::prelude::Queryable;
use mysql::{Conn, OptsBuilder, Params, Value as MysqlValue};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct MysqlConfig {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub password: String,
    pub database: String,
}

fn default_port() -> u16 {
    3306
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MysqlQueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<JsonValue>>,
    pub row_count: usize,
}

/// 只允许单条 SELECT 查询。
fn ensure_select_sql(sql: &str) -> Result<String, String> {
    let sql = sql.trim();
    if sql.is_empty() {
        return Err("SQL 不能为空".to_string());
    }

    let sql = sql.trim_end_matches(';').trim();
    if sql.is_empty() {
        return Err("SQL 不能为空".to_string());
    }

    // 去掉开头的 SQL 注释，便于识别注释后的 SELECT。
    let mut body = sql;
    loop {
        body = body.trim_start();
        if body.starts_with("--") {
            body = body.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
            continue;
        }
        if body.starts_with('#') {
            body = body.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
            continue;
        }
        if let Some(rest) = body.strip_prefix("/*") {
            if let Some((_, after)) = rest.split_once("*/") {
                body = after;
                continue;
            }
            return Err("SQL 注释未闭合".to_string());
        }
        break;
    }

    let first_keyword = body
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches('(')
        .to_ascii_uppercase();
    if first_keyword != "SELECT" {
        return Err("只允许执行 SELECT 查询".to_string());
    }

    if body.contains(';') {
        return Err("只允许执行单条 SELECT 查询，不能包含多条语句".to_string());
    }

    Ok(sql.to_string())
}

fn json_to_mysql_value(value: JsonValue) -> Result<MysqlValue, String> {
    Ok(match value {
        JsonValue::Null => MysqlValue::NULL,
        JsonValue::Bool(v) => MysqlValue::Int(if v { 1 } else { 0 }),
        JsonValue::Number(v) => {
            if let Some(i) = v.as_i64() {
                MysqlValue::Int(i)
            } else if let Some(u) = v.as_u64() {
                MysqlValue::UInt(u)
            } else if let Some(f) = v.as_f64() {
                MysqlValue::Double(f)
            } else {
                return Err("不支持的 JSON 数字参数".to_string());
            }
        }
        JsonValue::String(v) => MysqlValue::Bytes(v.into_bytes()),
        JsonValue::Array(_) | JsonValue::Object(_) => {
            let text =
                serde_json::to_string(&value).map_err(|e| format!("序列化查询参数失败: {e}"))?;
            MysqlValue::Bytes(text.into_bytes())
        }
    })
}

fn mysql_value_to_json(value: MysqlValue) -> JsonValue {
    match value {
        MysqlValue::NULL => JsonValue::Null,
        MysqlValue::Bytes(bytes) => match String::from_utf8(bytes) {
            Ok(text) => JsonValue::String(text),
            Err(err) => JsonValue::Array(
                err.into_bytes()
                    .into_iter()
                    .map(|b| JsonValue::Number(b.into()))
                    .collect(),
            ),
        },
        MysqlValue::Int(v) => JsonValue::Number(v.into()),
        MysqlValue::UInt(v) => JsonValue::Number(v.into()),
        MysqlValue::Float(v) => serde_json::Number::from_f64(v as f64)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        MysqlValue::Double(v) => serde_json::Number::from_f64(v)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        MysqlValue::Date(year, month, day, hour, minute, second, micro) => {
            JsonValue::String(if micro == 0 {
                format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
            } else {
                format!(
                    "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{micro:06}"
                )
            })
        }
        MysqlValue::Time(negative, days, hours, minutes, seconds, micro) => {
            let sign = if negative { "-" } else { "" };
            JsonValue::String(if micro == 0 {
                format!("{sign}{days} {hours:02}:{minutes:02}:{seconds:02}")
            } else {
                format!("{sign}{days} {hours:02}:{minutes:02}:{seconds:02}.{micro:06}")
            })
        }
    }
}

/// 执行一条只读 SELECT 查询。
///
/// `params` 使用位置参数，对应 SQL 中的 `?` 占位符。
pub fn select(
    config: &MysqlConfig,
    sql: &str,
    params: Option<Vec<JsonValue>>,
) -> Result<MysqlQueryResult, String> {
    if config.host.trim().is_empty() {
        return Err("MySQL 主机地址不能为空".to_string());
    }
    if config.user.trim().is_empty() {
        return Err("MySQL 用户名不能为空".to_string());
    }
    if config.database.trim().is_empty() {
        return Err("MySQL 数据库名不能为空".to_string());
    }

    let sql = ensure_select_sql(sql)?;
    let params = params.unwrap_or_default();
    let mysql_params = params
        .into_iter()
        .map(json_to_mysql_value)
        .collect::<Result<Vec<_>, _>>()?;
    let params = if mysql_params.is_empty() {
        Params::Empty
    } else {
        Params::Positional(mysql_params)
    };

    let opts = OptsBuilder::new()
        .ip_or_hostname(Some(config.host.trim()))
        .tcp_port(config.port)
        .user(Some(config.user.as_str()))
        .pass(Some(config.password.as_str()))
        .db_name(Some(config.database.trim()))
        .prefer_socket(false)
        .tcp_connect_timeout(Some(Duration::from_secs(8)))
        .read_timeout(Some(Duration::from_secs(60)))
        .write_timeout(Some(Duration::from_secs(60)));

    let mut conn = Conn::new(opts).map_err(|e| format!("MySQL 连接失败: {e}"))?;
    let result = conn
        .exec_iter(&sql, params)
        .map_err(|e| format!("MySQL 查询失败: {e}"))?;

    let columns: Vec<String> = result
        .columns()
        .as_ref()
        .iter()
        .map(|column| column.name_str().to_string())
        .collect();

    let mut rows = Vec::new();
    for row in result {
        let row = row.map_err(|e| format!("读取 MySQL 查询结果失败: {e}"))?;
        let values = row
            .unwrap()
            .into_iter()
            .map(mysql_value_to_json)
            .collect::<Vec<_>>();
        rows.push(values);
    }

    Ok(MysqlQueryResult {
        columns,
        row_count: rows.len(),
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_select_statements() {
        assert_eq!(ensure_select_sql(" SELECT 1 ").unwrap(), "SELECT 1");
        assert_eq!(
            ensure_select_sql("-- comment\nSELECT id FROM users WHERE id = ?").unwrap(),
            "-- comment\nSELECT id FROM users WHERE id = ?"
        );
        assert!(ensure_select_sql("select * from users;").is_ok());
    }

    #[test]
    fn rejects_non_select_and_multiple_statements() {
        assert!(ensure_select_sql("").is_err());
        assert!(ensure_select_sql("INSERT INTO users VALUES (1)").is_err());
        assert!(ensure_select_sql("UPDATE users SET name = 'a'").is_err());
        assert!(ensure_select_sql("SELECT 1; DELETE FROM users").is_err());
        assert!(ensure_select_sql("SELECT 1; SELECT 2").is_err());
    }

    #[test]
    fn converts_mysql_values_to_json() {
        assert_eq!(mysql_value_to_json(MysqlValue::NULL), JsonValue::Null);
        assert_eq!(
            mysql_value_to_json(MysqlValue::Int(7)),
            JsonValue::Number(7.into())
        );
        assert_eq!(
            mysql_value_to_json(MysqlValue::Bytes(b"hello".to_vec())),
            JsonValue::String("hello".to_string())
        );
    }
}
