use std::io;
use std::time::Duration;

use prebind::{Bytes, Result};
use prebind_resources::Row;
use rusqlite::{
    limits::Limit,
    params_from_iter,
    types::{ToSqlOutput, ValueRef},
    Connection, OpenFlags, ToSql,
};

use crate::{input, invalid_data, MAX_BODY};

pub const CHARGE: usize = 1024 * 1024;
const MAX_ROWS: u32 = 1024;
const MAX_SQL: i32 = 64 * 1024;
const MAX_COLUMNS: i32 = 64;
pub const MAX_SQLITE_PARAMS: usize = 128;

#[prebind::data]
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Bytes),
}

impl ToSql for Cell {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(match self {
            Self::Null => ValueRef::Null,
            Self::Integer(n) => ValueRef::Integer(*n),
            Self::Real(n) if n.is_finite() => ValueRef::Real(*n),
            Self::Real(_) => {
                return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(input(
                    "SQLite real parameter must be finite",
                ))))
            }
            Self::Text(text) => ValueRef::Text(text.as_bytes()),
            Self::Blob(blob) => ValueRef::Blob(blob.as_ref()),
        }))
    }
}

pub fn open(path: &str) -> Result<Connection> {
    if path.is_empty() || path.len() > 4096 || path.contains('\0') || path.starts_with("file:") {
        return Err(input(
            "expected :memory: or a literal SQLite path of at most 4 KiB",
        ));
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .map_err(io::Error::other)?;
    connection
        .busy_timeout(Duration::from_secs(1))
        .map_err(io::Error::other)?;
    connection
        .execute_batch("PRAGMA cache_size=-256; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;")
        .map_err(io::Error::other)?;
    if path == ":memory:" {
        connection
            .execute_batch("PRAGMA page_size=4096; PRAGMA max_page_count=128;")
            .map_err(io::Error::other)?;
    }
    for (limit, value) in [
        (Limit::SQLITE_LIMIT_LENGTH, MAX_BODY as i32),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, MAX_SQL),
        (Limit::SQLITE_LIMIT_COLUMN, MAX_COLUMNS),
        (
            Limit::SQLITE_LIMIT_VARIABLE_NUMBER,
            MAX_SQLITE_PARAMS as i32,
        ),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
    ] {
        connection
            .set_limit(limit, value)
            .map_err(io::Error::other)?;
    }
    Ok(connection)
}

pub fn execute(connection: &Connection, sql: &str, params: &[String]) -> Result<u64> {
    check_args(sql, params)?;
    connection
        .execute(sql, params_from_iter(params))
        .map(|changed| changed as u64)
        .map_err(io::Error::other)
}

pub fn query(
    connection: &Connection,
    sql: &str,
    params: &[String],
    limit: u32,
) -> Result<Vec<Row>> {
    check_args(sql, params)?;
    if !(1..=MAX_ROWS).contains(&limit) {
        return Err(input("query row limit must be between 1 and 1024"));
    }
    let mut statement = connection.prepare(sql).map_err(io::Error::other)?;
    if !statement.readonly() {
        return Err(input("db_query requires a read-only statement"));
    }
    let columns = statement.column_count();
    let mut cursor = statement
        .query(params_from_iter(params))
        .map_err(io::Error::other)?;
    let mut rows = Vec::new();
    let mut remaining = MAX_BODY;
    while rows.len() < limit as usize {
        let Some(row) = cursor.next().map_err(io::Error::other)? else {
            break;
        };
        charge(&mut remaining, 16 + 8 * columns)?;
        let mut values = Vec::with_capacity(columns);
        for index in 0..columns {
            let value = match row.get_ref(index).map_err(io::Error::other)? {
                ValueRef::Null => None,
                ValueRef::Integer(number) => Some(number.to_string()),
                ValueRef::Real(number) => Some(number.to_string()),
                ValueRef::Text(bytes) => {
                    charge(&mut remaining, bytes.len())?;
                    values.push(Some(
                        std::str::from_utf8(bytes).map_err(invalid_data)?.into(),
                    ));
                    continue;
                }
                ValueRef::Blob(_) => {
                    return Err(invalid_data("SQLite BLOB cells are not supported"))
                }
            };
            charge(&mut remaining, value.as_ref().map_or(0, String::len))?;
            values.push(value);
        }
        rows.push(Row { values });
    }
    Ok(rows)
}

pub fn execute_typed(connection: &Connection, sql: &str, params: &[Cell]) -> Result<u64> {
    check_typed_args(sql, params)?;
    connection
        .execute(sql, params_from_iter(params))
        .map(|changed| changed as u64)
        .map_err(io::Error::other)
}

pub fn query_typed(
    connection: &Connection,
    sql: &str,
    params: &[Cell],
    limit: u32,
) -> Result<Vec<Vec<Cell>>> {
    check_typed_args(sql, params)?;
    if !(1..=MAX_ROWS).contains(&limit) {
        return Err(input("query row limit must be between 1 and 1024"));
    }
    let mut statement = connection.prepare(sql).map_err(io::Error::other)?;
    if !statement.readonly() {
        return Err(input("db_query requires a read-only statement"));
    }
    let columns = statement.column_count();
    if columns > MAX_COLUMNS as usize {
        return Err(input("SQLite result exceeds 64 columns"));
    }
    let mut cursor = statement
        .query(params_from_iter(params))
        .map_err(io::Error::other)?;
    let mut rows = Vec::new();
    let mut remaining = MAX_BODY;
    while rows.len() < limit as usize {
        let Some(row) = cursor.next().map_err(io::Error::other)? else {
            break;
        };
        charge(&mut remaining, 16 + 32 * columns)?;
        let mut values = Vec::with_capacity(columns);
        for index in 0..columns {
            values.push(match row.get_ref(index).map_err(io::Error::other)? {
                ValueRef::Null => Cell::Null,
                ValueRef::Integer(n) => Cell::Integer(n),
                ValueRef::Real(n) if n.is_finite() => Cell::Real(n),
                ValueRef::Real(_) => return Err(invalid_data("SQLite real result must be finite")),
                ValueRef::Text(bytes) => {
                    charge(&mut remaining, bytes.len())?;
                    Cell::Text(std::str::from_utf8(bytes).map_err(invalid_data)?.into())
                }
                ValueRef::Blob(bytes) => {
                    charge(&mut remaining, bytes.len())?;
                    Cell::Blob(Bytes(bytes.to_vec()))
                }
            });
        }
        rows.push(values);
    }
    Ok(rows)
}

fn check_typed_args(sql: &str, params: &[Cell]) -> Result<()> {
    if sql.len() > MAX_SQL as usize || sql.contains('\0') || params.len() > MAX_SQLITE_PARAMS {
        return Err(input("invalid SQL text or too many parameters"));
    }
    params.iter().try_fold(MAX_BODY, |remaining, param| {
        let len = match param {
            Cell::Real(n) if !n.is_finite() => {
                return Err(input("SQLite real parameter must be finite"))
            }
            Cell::Text(text) => text.len(),
            Cell::Blob(bytes) => bytes.as_ref().len(),
            _ => 0,
        };
        remaining
            .checked_sub(len.saturating_add(32))
            .ok_or_else(|| input("SQLite parameters exceed 512 KiB"))
    })?;
    Ok(())
}

fn charge(remaining: &mut usize, bytes: usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(bytes)
        .ok_or_else(|| invalid_data("SQLite result exceeds 512 KiB"))?;
    Ok(())
}

fn check_args(sql: &str, params: &[String]) -> Result<()> {
    if sql.len() > MAX_SQL as usize || sql.contains('\0') || params.len() > MAX_SQLITE_PARAMS {
        return Err(input("invalid SQL text or too many parameters"));
    }
    params.iter().try_fold(MAX_BODY, |remaining, param| {
        remaining
            .checked_sub(param.len())
            .ok_or_else(|| input("SQLite parameters exceed 512 KiB"))
    })?;
    Ok(())
}
