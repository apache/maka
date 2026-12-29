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

use crate::{Error, ExactMessage, ExactRecord, ExactSink, Fingerprint};
use maka_capabilities::filesystem::database::{Cell, Table};
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
pub(crate) struct Row<'a> {
    columns: &'a [String],
    cells: &'a [Cell],
}

impl<'a> Row<'a> {
    pub fn new(columns: &'a [String], cells: &'a [Cell]) -> Self {
        Self { columns, cells }
    }

    pub fn all(table: &'a Table) -> impl ExactSizeIterator<Item = Self> {
        table
            .rows
            .iter()
            .map(|cells| Self::new(&table.columns, cells))
    }

    pub fn cell(self, column: &str) -> Result<&'a Cell, Error> {
        let index = self
            .columns
            .iter()
            .position(|name| name == column)
            .ok_or(Error::Invalid("source column is absent"))?;
        self.cells
            .get(index)
            .ok_or(Error::Invalid("source row width is invalid"))
    }

    pub fn text(self, column: &str) -> Result<&'a str, Error> {
        self.optional_text(column)?
            .ok_or(Error::Invalid("source field is not text"))
    }

    pub fn optional_text(self, column: &str) -> Result<Option<&'a str>, Error> {
        match self.cell(column)? {
            Cell::Null => Ok(None),
            Cell::Text(value) => Ok(Some(value)),
            _ => Err(Error::Invalid("source field is not text")),
        }
    }

    pub fn integer(self, column: &str) -> Result<i64, Error> {
        match self.cell(column)? {
            Cell::Integer(value) => Ok(*value),
            _ => Err(Error::Invalid("source field is not an integer")),
        }
    }

    pub fn optional_time(self, column: &str) -> Result<Option<u64>, Error> {
        match self.cell(column)? {
            Cell::Null => Ok(None),
            Cell::Integer(value) if (0..=9_007_199_254_740_991).contains(value) => {
                Ok(Some(*value as u64))
            }
            _ => Err(Error::Invalid("source field is not a time")),
        }
    }
}

pub(crate) struct Evidence<'a> {
    sink: &'a mut dyn ExactSink,
    digest: Sha256,
    bytes: u64,
}

impl<'a> Evidence<'a> {
    pub fn new(sink: &'a mut dyn ExactSink) -> Self {
        Self {
            sink,
            digest: Sha256::new(),
            bytes: 0,
        }
    }

    pub async fn record(
        &mut self,
        table: &str,
        row: Row<'_>,
        messages: Vec<ExactMessage>,
    ) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Original<'a> {
            table: &'a str,
            columns: &'a [String],
            cells: &'a [Cell],
        }
        let raw_record = serde_json::to_vec(&Original {
            table,
            columns: row.columns,
            cells: row.cells,
        })?;
        let bytes = u64::try_from(raw_record.len())
            .map_err(|_| Error::Invalid("source row size overflows"))?;
        self.digest.update(bytes.to_be_bytes());
        self.digest.update(&raw_record);
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or(Error::Invalid("source size overflows"))?;
        self.sink
            .record(ExactRecord {
                raw_record,
                messages,
            })
            .await
    }

    pub fn finish(self) -> Fingerprint {
        Fingerprint {
            bytes: self.bytes,
            sha256: hex::encode(self.digest.finalize()),
            incomplete_tail: false,
        }
    }
}
