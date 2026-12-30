/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::{Cell, Error, Query, Table};
use rusqlite::{
    Connection, OpenFlags,
    fallible_iterator::FallibleIterator,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit as SqlLimit,
    types::{ToSqlOutput, ValueRef},
};
use std::{path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

/// Reads a trusted, already authorized pathname. The embedding must retain its
/// source grant and worker custody, and validate directory and sidecar access.
pub fn read(
    path: &Path,
    queries: Vec<Query>,
    cancelled: &CancellationToken,
    stopping: &CancellationToken,
) -> Result<Vec<Table>, Error> {
    if cancelled.is_cancelled() || stopping.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(failed)?;
    read_connection(connection, queries, cancelled, stopping)
}

#[cfg(feature = "test-support")]
pub fn execute_fixture(path: &Path, queries: &[Query]) -> Result<(), Error> {
    let connection = Connection::open(path).map_err(failed)?;
    for query in queries {
        let parameters = query.parameters.iter().map(Parameter).collect::<Vec<_>>();
        connection
            .execute(&query.sql, rusqlite::params_from_iter(parameters.iter()))
            .map_err(failed)?;
    }
    connection.close().map_err(|(_, error)| failed(error))
}

fn read_connection(
    mut connection: Connection,
    queries: Vec<Query>,
    cancelled: &CancellationToken,
    stopping: &CancellationToken,
) -> Result<Vec<Table>, Error> {
    connection
        .busy_timeout(Duration::from_millis(250))
        .map_err(failed)?;
    connection
        .pragma_update(None, "query_only", true)
        .map_err(failed)?;
    connection
        .pragma_update(None, "trusted_schema", false)
        .map_err(failed)?;
    connection
        .pragma_update(None, "temp_store", "FILE")
        .map_err(failed)?;
    connection
        .pragma_update(None, "cache_size", -2048)
        .map_err(failed)?;
    // Data shape uses SQLite's physical defaults. ATTACH remains forbidden.
    connection
        .set_limit(SqlLimit::SQLITE_LIMIT_ATTACHED, 0)
        .map_err(failed)?;
    let abort = cancelled.clone();
    let retired = stopping.clone();
    connection
        .progress_handler(
            1000,
            Some(move || abort.is_cancelled() || retired.is_cancelled()),
        )
        .map_err(failed)?;
    connection.execute_batch("BEGIN DEFERRED").map_err(failed)?;
    connection.authorizer(Some(authorize)).map_err(failed)?;
    let result = collect(&connection, queries, cancelled, stopping);
    // Closing the connection releases the read transaction even after a rejected
    // statement. Never send user SQL a COMMIT/ROLLBACK or control hook capability.
    let closed = connection.close().map_err(|(_, error)| failed(error));
    if cancelled.is_cancelled() || stopping.is_cancelled() {
        return Err(Error::Cancelled);
    }
    closed?;
    result
}
fn authorize(context: AuthContext<'_>) -> Authorization {
    use Authorization::{Allow, Deny};
    match context.action {
        // SQLite also reports statement-local CTE reads without a database name.
        // ATTACH and user-created temporary tables remain forbidden below.
        AuthAction::Read { .. } if matches!(context.database_name, None | Some("main")) => Allow,
        AuthAction::Select | AuthAction::Recursive => Allow,
        AuthAction::Function { function_name }
            if [
                "coalesce",
                "ifnull",
                "nullif",
                "length",
                "octet_length",
                "typeof",
                "lower",
                "upper",
                "trim",
                "ltrim",
                "rtrim",
                "substr",
                "substring",
                "instr",
                "like",
                "glob",
                "min",
                "max",
                "count",
                "sum",
                "total",
                "avg",
                "json_valid",
                "json_extract",
                "json_type",
                "json_array_length",
            ]
            .iter()
            .any(|name| function_name.eq_ignore_ascii_case(name)) =>
        {
            Allow
        }
        // Schema inspection is observational; arbitrary PRAGMA is not.
        AuthAction::Pragma { pragma_name, .. }
            if [
                "table_info",
                "table_xinfo",
                "table_list",
                "index_list",
                "index_info",
            ]
            .iter()
            .any(|name| pragma_name.eq_ignore_ascii_case(name)) =>
        {
            Allow
        }
        _ => Deny,
    }
}
fn collect(
    connection: &Connection,
    queries: Vec<Query>,
    cancelled: &CancellationToken,
    stopping: &CancellationToken,
) -> Result<Vec<Table>, Error> {
    let mut tables = Vec::new();
    for query in queries {
        if cancelled.is_cancelled() || stopping.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // Batch rejects additional statements instead of silently executing a prefix.
        let mut statements = rusqlite::Batch::new(connection, &query.sql);
        let mut statement = statements
            .next()
            .map_err(failed)?
            .ok_or_else(|| Error::Invalid("empty statement".into()))?;
        if statements.next().map_err(failed)?.is_some() {
            return Err(Error::Invalid(
                "each query must contain one statement".into(),
            ));
        }
        if !statement.readonly() {
            return Err(Error::Invalid("statement is not a read-only query".into()));
        }
        let columns: Vec<String> = statement.column_names().map(String::from).collect();
        let parameters = query.parameters.iter().map(Parameter).collect::<Vec<_>>();
        let mut rows = statement
            .query(rusqlite::params_from_iter(parameters.iter()))
            .map_err(failed)?;
        let mut values = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            if cancelled.is_cancelled() || stopping.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let mut value = Vec::with_capacity(columns.len());
            for index in 0..columns.len() {
                let field = row.get_ref(index).map_err(failed)?;
                let cell = match field {
                    ValueRef::Null => Cell::Null,
                    ValueRef::Integer(value) => Cell::Integer(value),
                    ValueRef::Real(value) if value.is_finite() => Cell::Real(value),
                    ValueRef::Real(_) => {
                        return Err(Error::Invalid("non-finite database number".into()));
                    }
                    ValueRef::Text(bytes) => Cell::Text(
                        std::str::from_utf8(bytes)
                            .map_err(|_| Error::Invalid("database text is not UTF-8".into()))?
                            .into(),
                    ),
                    ValueRef::Blob(bytes) => Cell::Blob(bytes.into()),
                };
                value.push(cell);
            }
            values.push(value);
        }
        tables.push(Table {
            columns,
            rows: values,
        });
    }
    Ok(tables)
}
struct Parameter<'a>(&'a Cell);
impl rusqlite::ToSql for Parameter<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(match self.0 {
            Cell::Null => ValueRef::Null,
            Cell::Integer(value) => ValueRef::Integer(*value),
            Cell::Real(value) => ValueRef::Real(*value),
            Cell::Text(value) => ValueRef::Text(value.as_bytes()),
            Cell::Blob(value) => ValueRef::Blob(value),
        }))
    }
}
fn failed(error: rusqlite::Error) -> Error {
    match error.sqlite_error_code() {
        Some(
            rusqlite::ErrorCode::AuthorizationForStatementDenied | rusqlite::ErrorCode::ReadOnly,
        ) => Error::Invalid("statement is not an allowed database read".into()),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            Error::Busy
        }
        _ => Error::Unavailable(error.to_string()),
    }
}
