//! Whether one schema only adds to another. A builds program that reads and
//! writes the earlier schema reads and writes a store of the later one the
//! same way when the later one has only added to the earlier: a new table, a
//! new column after the old ones that a write may leave out, a new index that
//! refuses no write. Install uses this to move the stores at once, with no
//! wait for the earlier builds (migrate.rs `stores_move`), and db.rs lets a
//! program open a store whose schema only adds to its own
//! (`db::require_stamp`).
//!
//! The comparison reads the two schemas themselves, never a flag that a
//! change to the schema would have to set. A difference it cannot judge,
//! such as a changed `CHECK`, counts as a change that is not an addition.

use std::collections::BTreeMap;

use rusqlite::Connection;

use crate::db::Sql;
use crate::fail::Result;

/// One column, as `pragma_table_info` gives it.
#[derive(Debug, PartialEq, Eq)]
struct Column {
    cid: i64,
    declared_type: String,
    not_null: bool,
    default: Option<String>,
    primary_key: i64,
}

/// One index, by what it covers: its columns, whether it refuses a duplicate
/// and whether it covers part of the table.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Index {
    columns: Vec<Option<String>>,
    unique: bool,
    partial: bool,
}

/// One foreign key: the table and columns it points at, and what a change of
/// the row it points at does.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Reference {
    to_table: String,
    from: String,
    to: Option<String>,
    on_update: String,
    on_delete: String,
}

/// A table, as far as a program that reads and writes it can tell.
struct Table {
    columns: BTreeMap<String, Column>,
    indexes: Vec<Index>,
    references: Vec<Reference>,
    checks: Vec<String>,
}

/// The tables of <conn>, by name.
fn tables(conn: &Connection) -> Result<BTreeMap<String, Table>> {
    let mut tables = BTreeMap::new();
    for (kind, name, sql) in crate::db::schema_rows(conn)? {
        if kind != "table" {
            continue;
        }
        // schema_rows gives an empty text for a definition SQLite lacks, which
        // a table, a view and a trigger always have.
        if sql.is_empty() {
            crate::fail!("the table {name} has no CREATE text in sqlite_schema");
        }
        let table = Table {
            columns: columns(conn, &name)?,
            indexes: indexes(conn, &name)?,
            references: references(conn, &name)?,
            checks: checks(&sql),
        };
        tables.insert(name, table);
    }
    Ok(tables)
}

fn columns(conn: &Connection, table: &str) -> Result<BTreeMap<String, Column>> {
    let mut statement = conn
        .prepare("SELECT name, cid, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?1)")
        .sql()?;
    let mapped = statement
        .query_map([table], |row| {
            Ok((
                row.get::<_, String>(0)?,
                Column {
                    cid: row.get(1)?,
                    declared_type: row.get(2)?,
                    not_null: row.get::<_, i64>(3)? != 0,
                    default: row.get(4)?,
                    primary_key: row.get(5)?,
                },
            ))
        })
        .sql()?;
    mapped.collect::<std::result::Result<_, _>>().sql()
}

fn indexes(conn: &Connection, table: &str) -> Result<Vec<Index>> {
    let mut statement = conn
        .prepare("SELECT name, \"unique\", partial FROM pragma_index_list(?1)")
        .sql()?;
    let listed: Vec<(String, bool, bool)> = statement
        .query_map([table], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, i64>(2)? != 0,
            ))
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut indexes = Vec::new();
    for (name, unique, partial) in listed {
        let mut covered = conn
            .prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
            .sql()?;
        let columns = covered
            .query_map([&name], |row| row.get::<_, Option<String>>(0))
            .sql()?
            .collect::<std::result::Result<_, _>>()
            .sql()?;
        indexes.push(Index {
            columns,
            unique,
            partial,
        });
    }
    indexes.sort();
    Ok(indexes)
}

fn references(conn: &Connection, table: &str) -> Result<Vec<Reference>> {
    let mut statement = conn
        .prepare(
            "SELECT \"table\", \"from\", \"to\", on_update, on_delete
             FROM pragma_foreign_key_list(?1)",
        )
        .sql()?;
    let mut references: Vec<Reference> = statement
        .query_map([table], |row| {
            Ok(Reference {
                to_table: row.get(0)?,
                from: row.get(1)?,
                to: row.get(2)?,
                on_update: row.get(3)?,
                on_delete: row.get(4)?,
            })
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    references.sort();
    Ok(references)
}

/// Every `CHECK (...)` of <sql>, a table's shape (`sql_shape::shape`), in
/// order, with the text of its parentheses.
fn checks(sql: &str) -> Vec<String> {
    let upper = sql.to_ascii_uppercase();
    let bytes = sql.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = upper[at..].find("CHECK") {
        let start = at + offset;
        let mut after = start + "CHECK".len();
        at = after;
        let word_before = start > 0 && is_word(bytes[start - 1]);
        if word_before || bytes.get(after).copied().is_some_and(is_word) {
            continue;
        }
        while bytes.get(after) == Some(&b' ') {
            after += 1;
        }
        if bytes.get(after) != Some(&b'(') {
            continue;
        }
        let mut depth = 0;
        let mut quote = 0u8;
        let mut end = after;
        while end < bytes.len() {
            let byte = bytes[end];
            end += 1;
            if quote != 0 {
                if byte == quote {
                    quote = 0;
                }
                continue;
            }
            match byte {
                b'\'' | b'"' | b'`' => quote = byte,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        found.push(sql[after..end].to_string());
        at = end;
    }
    found
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The views and triggers of <conn>, by name, with the shape of their SQL.
fn programs(conn: &Connection) -> Result<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    for (kind, name, sql) in crate::db::schema_rows(conn)? {
        if kind == "view" || kind == "trigger" {
            if sql.is_empty() {
                crate::fail!("the {kind} {name} has no CREATE text in sqlite_schema");
            }
            found.insert(name, sql);
        }
    }
    Ok(found)
}

/// The indexes that `CREATE INDEX` made in <conn>, by name, with the shape of
/// their SQL: an index that a constraint made has no SQL.
fn made_indexes(conn: &Connection) -> Result<BTreeMap<String, String>> {
    Ok(crate::db::schema_rows(conn)?
        .into_iter()
        .filter(|(kind, _, sql)| kind == "index" && !sql.is_empty())
        .map(|(_, name, sql)| (name, sql))
        .collect())
}

/// Whether the schema of <later> only adds to the schema of <earlier>: a
/// program that reads and writes <earlier>'s schema reads and writes a store
/// with <later>'s the same way. Every table of <earlier> is in <later> with
/// its columns in their places, types, defaults and keys, its `CHECK`s and
/// its foreign keys, and every index it has; <later> adds only tables, columns
/// at the end that a write may leave out (null or with a default), and indexes
/// that refuse no write, and has the same views and triggers.
pub fn only_adds(earlier: &Connection, later: &Connection) -> Result<bool> {
    let (before, after) = (tables(earlier)?, tables(later)?);
    for (name, old) in &before {
        let Some(new) = after.get(name) else {
            return Ok(false);
        };
        for (column, was) in &old.columns {
            if new.columns.get(column) != Some(was) {
                return Ok(false);
            }
        }
        for (column, now) in &new.columns {
            if !old.columns.contains_key(column)
                && (now.primary_key != 0 || (now.not_null && now.default.is_none()))
            {
                return Ok(false);
            }
        }
        if old.checks != new.checks {
            return Ok(false);
        }
        // A new foreign key on a column that is not new would refuse a write
        // that the earlier program makes.
        for reference in &new.references {
            if !old.references.contains(reference) && old.columns.contains_key(&reference.from) {
                return Ok(false);
            }
        }
        if old
            .references
            .iter()
            .any(|reference| !new.references.contains(reference))
        {
            return Ok(false);
        }
        for index in &old.indexes {
            if !new.indexes.contains(index) {
                return Ok(false);
            }
        }
        if new
            .indexes
            .iter()
            .any(|index| index.unique && !old.indexes.contains(index))
        {
            return Ok(false);
        }
    }
    let (made_before, made_after) = (made_indexes(earlier)?, made_indexes(later)?);
    for (name, sql) in &made_before {
        if made_after.get(name) != Some(sql) {
            return Ok(false);
        }
    }
    Ok(programs(earlier)? == programs(later)?)
}

#[cfg(test)]
#[path = "schema_adds_tests.rs"]
mod tests;
