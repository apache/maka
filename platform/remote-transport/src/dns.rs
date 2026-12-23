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

use futures_util::future::{BoxFuture, FutureExt, Shared, WeakShared};
use iroh::dns::{BoxIter, DnsError, Resolver, TxtRecordData};
use n0_error::{AnyError, e};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{Arc, Mutex},
};

type Lookup = BoxFuture<'static, Result<Vec<IpAddr>, Arc<io::Error>>>;
type Answer<T> = BoxFuture<'static, Result<BoxIter<T>, DnsError>>;

#[derive(Debug, Default)]
pub(crate) struct SystemResolver {
    // iroh requests A and AAAA separately; getaddrinfo already resolves both.
    in_flight: Mutex<Option<(String, WeakShared<Lookup>)>>,
}

impl SystemResolver {
    fn lookup(&self, host: String) -> Shared<Lookup> {
        let mut slot = self.in_flight.lock().unwrap();
        if let Some((name, pending)) = &*slot
            && name == &host
            && let Some(lookup) = pending.upgrade()
        {
            return lookup;
        }
        let name = host.clone();
        let lookup = async move {
            let addresses = tokio::net::lookup_host((host, 0)).await.map_err(Arc::new)?;
            Ok(addresses.map(|addr| addr.ip()).collect())
        }
        .boxed()
        .shared();
        *slot = lookup.downgrade().map(|weak| (name, weak));
        lookup
    }

    fn addresses<T: Send + 'static>(
        &self,
        host: String,
        select: fn(IpAddr) -> Option<T>,
    ) -> Answer<T> {
        let lookup = self.lookup(host);
        Box::pin(async move {
            let ips = lookup
                .await
                .map_err(|err| e!(DnsError::Resolve, AnyError::from_std(err)))?;
            Ok(Box::new(ips.into_iter().filter_map(select)) as BoxIter<T>)
        })
    }
}

impl Resolver for SystemResolver {
    fn lookup_ipv4(&self, host: String) -> Answer<Ipv4Addr> {
        self.addresses(host, |ip| match ip {
            IpAddr::V4(addr) => Some(addr),
            IpAddr::V6(_) => None,
        })
    }

    fn lookup_ipv6(&self, host: String) -> Answer<Ipv6Addr> {
        self.addresses(host, |ip| match ip {
            IpAddr::V6(addr) => Some(addr),
            IpAddr::V4(_) => None,
        })
    }

    fn lookup_txt(&self, _: String) -> Answer<TxtRecordData> {
        Box::pin(async {
            Err(e!(
                DnsError::Resolve,
                AnyError::from_std(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "system address lookup does not support TXT records"
                ))
            ))
        })
    }

    fn clear_cache(&self) {}

    fn reset(&self) -> Box<dyn Resolver> {
        Box::new(Self::default())
    }
}
