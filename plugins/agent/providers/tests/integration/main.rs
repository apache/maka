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

mod api;
mod codex;

use futures_util::future::BoxFuture;
use maka_agent_ports::model::{Connect, Error as ModelError, Socket, TextStream, Transport};
use maka_capabilities::http;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

struct DiscoveryTransport {
    requests: Mutex<Vec<http::Request>>,
    response: serde_json::Value,
}

impl Transport for DiscoveryTransport {
    fn identity(&self) -> u64 {
        1
    }

    fn request(
        &self,
        request: http::Request,
        _cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<http::Response, ModelError>> {
        let url = request.url.clone();
        self.requests.lock().unwrap().push(request);
        let payload = serde_json::to_vec(&self.response).unwrap();
        Box::pin(async move {
            Ok(http::Response {
                head: http::Head {
                    status: 200,
                    url,
                    headers: vec![],
                },
                body: Arc::new(Body(Mutex::new(Some(payload)))),
            })
        })
    }

    fn connect(&self, _: Connect) -> BoxFuture<'_, Result<Arc<dyn Socket>, ModelError>> {
        Box::pin(async { Err(ModelError::Adapter("unexpected WebSocket".into())) })
    }

    fn send_text(
        &self,
        _: Arc<dyn Socket>,
        _: TextStream,
    ) -> BoxFuture<'_, Result<(), ModelError>> {
        Box::pin(async { Err(ModelError::Adapter("unexpected WebSocket".into())) })
    }
}

type RouteHandler = Box<dyn Fn(&http::Request) -> Result<(u16, Vec<u8>), ModelError> + Send + Sync>;

struct RoutedTransport {
    requests: Mutex<Vec<http::Request>>,
    handler: RouteHandler,
}

impl RoutedTransport {
    fn new(
        handler: impl Fn(&http::Request) -> Result<(u16, Vec<u8>), ModelError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            requests: Mutex::new(vec![]),
            handler: Box::new(handler),
        }
    }
}

impl Transport for RoutedTransport {
    fn identity(&self) -> u64 {
        1
    }

    fn request(
        &self,
        request: http::Request,
        _cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<http::Response, ModelError>> {
        let url = request.url.clone();
        let outcome = (self.handler)(&request);
        self.requests.lock().unwrap().push(request);
        Box::pin(async move {
            let (status, payload) = outcome?;
            Ok(http::Response {
                head: http::Head {
                    status,
                    url,
                    headers: vec![],
                },
                body: Arc::new(Body(Mutex::new(Some(payload)))),
            })
        })
    }

    fn connect(&self, _: Connect) -> BoxFuture<'_, Result<Arc<dyn Socket>, ModelError>> {
        Box::pin(async { Err(ModelError::Adapter("unexpected WebSocket".into())) })
    }

    fn send_text(
        &self,
        _: Arc<dyn Socket>,
        _: TextStream,
    ) -> BoxFuture<'_, Result<(), ModelError>> {
        Box::pin(async { Err(ModelError::Adapter("unexpected WebSocket".into())) })
    }
}

struct Body(Mutex<Option<Vec<u8>>>);

impl http::Body for Body {
    fn next(&self) -> BoxFuture<'_, Result<Option<Vec<u8>>, http::Error>> {
        Box::pin(async { Ok(self.0.lock().unwrap().take()) })
    }

    fn cancel(&self) {}

    fn close(&self) -> BoxFuture<'_, Result<(), http::Error>> {
        Box::pin(async { Ok(()) })
    }
}
