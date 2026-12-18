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

use super::*;
use maka_agent_facts::durable::RunId;

pub struct OriginalUserRun(pub RunId);
impl Query for OriginalUserRun {
    type Output = Option<bool>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        Ok(
            c.prepare_cached("SELECT original_user_run FROM agent_run_specs WHERE run=?")?
                .query_row([self.0.to_string()], |r| r.get(0))
                .optional()?
                .flatten(),
        )
    }
}
