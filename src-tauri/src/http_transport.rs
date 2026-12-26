//! Model and local-control HTTP share one destination policy. Credentials stay
//! on individual requests, redirects are never replayed, and loopback traffic
//! bypasses environment proxies. Artifact downloads use their own CDN policy.
use arc_swap::ArcSwapOption;
use reqwest::{Method, Url};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    LocalOnly,
    SelectedProvider,
}
impl Access {
    pub(crate) fn from_privacy(local_only: bool) -> Self {
        if local_only {
            Self::LocalOnly
        } else {
            Self::SelectedProvider
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Direct,
    ConfiguredProxy,
}

#[derive(Clone)]
pub(crate) struct Endpoint {
    url: Url,
    route: Route,
    connect_timeout: Option<Duration>,
}

fn validate(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "The model endpoint must be an HTTP URL without embedded credentials or fragments."
                .into(),
        );
    }
    Ok(())
}
fn loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    })
}
pub(crate) fn is_local_url(value: &str) -> bool {
    Url::parse(value.trim()).is_ok_and(|url| validate(&url).is_ok() && loopback(&url))
}

impl Endpoint {
    pub(crate) fn parse(value: &str, access: Access) -> Result<Self, String> {
        let url = Url::parse(value.trim()).map_err(|_| "Invalid model endpoint URL.")?;
        validate(&url)?;
        let local = loopback(&url);
        if access == Access::LocalOnly && !local {
            return Err("Local privacy policy requires a loopback model endpoint.".into());
        }
        Ok(Self {
            url,
            route: if local {
                Route::Direct
            } else {
                Route::ConfiguredProxy
            },
            connect_timeout: None,
        })
    }
    pub(crate) fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }
    pub(crate) fn is_local(&self) -> bool {
        self.route == Route::Direct
    }
    pub(crate) fn operation(&self, path: &str) -> Result<Url, String> {
        let url = self
            .url
            .join(path)
            .map_err(|_| "Invalid model operation URL.")?;
        self.check_operation(&url)?;
        Ok(url)
    }
    fn check_operation(&self, url: &Url) -> Result<(), String> {
        validate(url)?;
        if url.origin() != self.url.origin() {
            return Err("Model operations must use their selected endpoint.".into());
        }
        Ok(())
    }
    pub(crate) fn request(
        &self,
        method: Method,
        url: Url,
    ) -> Result<reqwest::RequestBuilder, String> {
        self.check_operation(&url)?;
        Ok(async_client(self.route, self.connect_timeout)?.request(method, url))
    }
    pub(crate) fn get(&self) -> Result<reqwest::RequestBuilder, String> {
        self.request(Method::GET, self.url.clone())
    }
    pub(crate) fn post(&self) -> Result<reqwest::RequestBuilder, String> {
        self.request(Method::POST, self.url.clone())
    }
    pub(crate) fn blocking_request(
        &self,
        method: Method,
        url: Url,
    ) -> Result<reqwest::blocking::RequestBuilder, String> {
        // CLI commands create a single client before the GUI/runtime starts.
        self.check_operation(&url)?;
        let mut builder =
            reqwest::blocking::Client::builder().redirect(reqwest::redirect::Policy::none());
        if self.route == Route::Direct {
            builder = builder
                .no_proxy()
                .resolve_to_addrs("localhost", &loopback_addresses());
        }
        if let Some(timeout) = self.connect_timeout {
            builder = builder.connect_timeout(timeout);
        }
        let client = builder
            .build()
            .map_err(|_| "Failed to initialize local API transport.")?;
        Ok(client.request(method, url))
    }
    pub(crate) fn blocking_post(
        &self,
        url: Url,
        timeout: Duration,
    ) -> Result<ureq::RequestBuilder<ureq::typestate::WithBody>, String> {
        self.check_operation(&url)?;
        Ok(blocking_agent(self.route)
            .post(url.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build())
    }
    #[cfg(test)]
    pub(crate) fn blocking_get(
        &self,
        url: Url,
        timeout: Duration,
    ) -> Result<ureq::RequestBuilder<ureq::typestate::WithoutBody>, String> {
        self.check_operation(&url)?;
        Ok(blocking_agent(self.route)
            .get(url.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build())
    }
}

fn loopback_addresses() -> [SocketAddr; 2] {
    [
        SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0),
        SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 0),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ClientKey {
    runtime: tokio::runtime::Id,
    route: Route,
    connect_timeout: Option<Duration>,
}
struct ClientEntry {
    key: ClientKey,
    client: reqwest::Client,
}
// Pools belong to their live IO driver. Bounded snapshots avoid a registry lock
// or serializing concurrent cold setup. Eviction never invalidates a request.
const MAX_POOLS: usize = 8;
static CLIENTS: ArcSwapOption<Vec<ClientEntry>> = ArcSwapOption::const_empty();

fn build_async(route: Route, connect_timeout: Option<Duration>) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    if route == Route::Direct {
        builder = builder
            .no_proxy()
            .resolve_to_addrs("localhost", &loopback_addresses());
    }
    if let Some(timeout) = connect_timeout {
        builder = builder.connect_timeout(timeout);
    }
    builder
        .build()
        .map_err(|_| "Failed to initialize model HTTP transport.".into())
}
fn async_client(
    route: Route,
    connect_timeout: Option<Duration>,
) -> Result<reqwest::Client, String> {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        // A setup caller may construct a request before entering its IO runtime;
        // that client must not publish a pool under an unrelated driver's ID.
        return build_async(route, connect_timeout);
    };
    let key = ClientKey {
        runtime: runtime.id(),
        route,
        connect_timeout,
    };
    if let Some(entries) = CLIENTS.load().as_ref() {
        if let Some(entry) = entries.iter().find(|entry| entry.key == key) {
            return Ok(entry.client.clone());
        }
    }
    let client = build_async(route, connect_timeout)?;
    CLIENTS.rcu(|current| {
        if current
            .as_ref()
            .is_some_and(|entries| entries.iter().any(|entry| entry.key == key))
        {
            return current.clone();
        }
        let mut entries: Vec<_> = current
            .as_ref()
            .map(|entries| {
                entries
                    .iter()
                    .map(|entry| ClientEntry {
                        key: entry.key,
                        client: entry.client.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if entries.len() == MAX_POOLS {
            entries.remove(0);
        }
        entries.push(ClientEntry {
            key,
            client: client.clone(),
        });
        Some(Arc::new(entries))
    });
    let published = CLIENTS.load();
    Ok(published
        .as_ref()
        .and_then(|entries| entries.iter().find(|entry| entry.key == key))
        .map_or(client, |entry| entry.client.clone()))
}

static DIRECT_AGENT: ArcSwapOption<ureq::Agent> = ArcSwapOption::const_empty();
static PROXY_AGENT: ArcSwapOption<ureq::Agent> = ArcSwapOption::const_empty();

// Local control must remain on loopback even if system name resolution is
// misconfigured. Numeric addresses and localhost need no DNS work or resolver
// thread. HTTPS still validates the original hostname through DefaultConnector.
#[derive(Debug)]
struct LoopbackResolver;
impl ureq::unversioned::resolver::Resolver for LoopbackResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let port = uri
            .port_u16()
            .unwrap_or(if uri.scheme_str() == Some("https") {
                443
            } else {
                80
            });
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let mut result = self.empty();
        if host == "localhost" {
            for mut address in loopback_addresses() {
                address.set_port(port);
                result.push(address);
            }
        } else {
            let ip = host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .map_err(|_| ureq::Error::HostNotFound)?;
            if !ip.is_loopback() {
                return Err(ureq::Error::HostNotFound);
            }
            result.push(SocketAddr::new(ip, port));
        }
        Ok(result)
    }
}

fn blocking_agent(route: Route) -> Arc<ureq::Agent> {
    let slot = match route {
        Route::Direct => &DIRECT_AGENT,
        Route::ConfiguredProxy => &PROXY_AGENT,
    };
    if let Some(agent) = slot.load_full() {
        return agent;
    }
    let mut config = ureq::Agent::config_builder().max_redirects(0);
    if route == Route::Direct {
        config = config.proxy(None);
    }
    let agent = Arc::new(match route {
        Route::Direct => ureq::Agent::with_parts(
            config.build(),
            ureq::unversioned::transport::DefaultConnector::default(),
            LoopbackResolver,
        ),
        Route::ConfiguredProxy => ureq::Agent::new_with_config(config.build()),
    });
    let previous = slot.compare_and_swap(&None::<Arc<ureq::Agent>>, Some(agent.clone()));
    previous.as_ref().cloned().unwrap_or(agent)
}

#[cfg(test)]
mod tests;
