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
impl Projection {
    pub(super) async fn message(
        &mut self,
        id: String,
        content: MaybeUndefined<Vec<acp::ContentBlock>>,
        append: bool,
        thought: bool,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        identity(&id)?;
        if !self.messages.iter().any(|message| message.id == id) {
            emit(
                sink,
                Output::MessageStart {
                    message_id: id.clone(),
                },
            )
            .await?;
            self.messages.push(Message {
                id: id.clone(),
                thought,
                ..Default::default()
            });
        }
        let message = self
            .messages
            .iter_mut()
            .find(|message| message.id == id)
            .unwrap();
        if message.ended {
            return Err(Error::Invalid("ACP updated a completed message"));
        }
        if message.thought != thought {
            return Err(Error::Invalid("ACP message changed role"));
        }
        match content {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => message.text.clear(),
            MaybeUndefined::Value(content) => {
                let mut text = String::new();
                for block in content {
                    match block {
                        acp::ContentBlock::Text(block) => text.push_str(&block.text),
                        _ => {
                            return Err(Error::Invalid(
                                "ACP sent unsupported non-text message content",
                            ));
                        }
                    }
                }
                if append {
                    message.text.push_str(&text);
                } else {
                    message.text = text;
                }
            }
        }
        Ok(())
    }
}
