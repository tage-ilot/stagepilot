//! Which names the main listener answers to (docs/security.md, "The name in the address").
//!
//! A browser always says in `Host` which name the person's page used. StagePilot answers only when that name cannot have come
//! from public DNS, so a web page elsewhere can never pass itself off as the dashboard: loopback names and addresses, private
//! and link-local addresses, single-label names (`stage-mac`), this computer's own name and its `.local` name, and the names an
//! operator listed in `STAGEPILOT_ALLOWED_HOSTS`. Everything else is refused before any handler, WebSockets included.
//!
//! A request without a `Host` (an HTTP/1.0 probe, a script) names nothing and is passed on: browsers cannot leave it out.
//! Remote Access requests were admitted by the remote ingress, which has its own rules.

use crate::helper_install::is_private;
use crate::remote_types::RemoteContext;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Extra names, separated by commas: `stage.example.org,100.64.0.10`. Exact names only, any port.
pub const ENV_ALLOWED_HOSTS: &str = "STAGEPILOT_ALLOWED_HOSTS";
pub const REFUSED: &str = "StagePilot does not answer to this name. Open it by this computer's name or its address on your \
network. To use another name, see STAGEPILOT_ALLOWED_HOSTS in StagePilot's configuration guide.";

/// A computer can be renamed while StagePilot runs, so an unknown name asks the system again, but at most this often.
const LOOK_AGAIN: Duration = Duration::from_secs(30);
const LOOKUP_LIMIT: Duration = Duration::from_secs(3);

type Lookup = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

#[derive(Default)]
struct OwnNames {
    names: Vec<String>,
    looked: Option<Instant>,
}

pub struct HostCheck {
    extra: Vec<String>,
    own: Mutex<OwnNames>,
    lookup: Lookup,
}

impl HostCheck {
    pub fn from_env() -> Arc<Self> {
        let extra = std::env::var(ENV_ALLOWED_HOSTS).unwrap_or_default();
        Self::new(&extra, Arc::new(system_names))
    }

    /// `extra` is the comma-separated list, `lookup` gives the names the system has for this computer.
    pub fn new(extra: &str, lookup: Lookup) -> Arc<Self> {
        Arc::new(Self {
            extra: extra
                .split(',')
                .filter_map(|name| host_of(name.trim()).map(|host| host.text()))
                .collect(),
            own: Mutex::default(),
            lookup,
        })
    }

    /// May the main listener answer a request sent to `value` (a `Host` header or an authority)?
    pub async fn allows(&self, value: &str) -> bool {
        let Some(host) = host_of(value) else {
            return false;
        };
        if self.extra.contains(&host.text()) {
            return true;
        }
        match host {
            Host::Address(ip) => is_private(ip),
            // Public DNS has no single-label names and never answers for `.localhost` (RFC 6761); the desktop window's own
            // host is `tauri.localhost`.
            Host::Name(name) if !name.contains('.') || name.ends_with(".localhost") => true,
            Host::Name(name) => self.is_own_name(&name).await,
        }
    }

    async fn is_own_name(&self, name: &str) -> bool {
        // Held across the lookup, so requests that arrive together wait for the one answer.
        let mut own = self.own.lock().await;
        if own.names.iter().any(|known| known == name) {
            return true;
        }
        if own.looked.is_some_and(|at| at.elapsed() < LOOK_AGAIN) {
            return false;
        }
        own.looked = Some(Instant::now());
        let lookup = self.lookup.clone();
        let job = tokio::task::spawn_blocking(move || lookup());
        if let Ok(Ok(found)) = tokio::time::timeout(LOOKUP_LIMIT, job).await {
            own.names = with_local_names(&found);
        }
        own.names.iter().any(|known| known == name)
    }
}

/// Each name as the system gives it, and its first label with `.local` (Bonjour).
fn with_local_names(found: &[String]) -> Vec<String> {
    let mut names = Vec::new();
    for name in found {
        let Some(Host::Name(name)) = host_of(name) else {
            continue;
        };
        let first = name.split('.').next().unwrap_or_default();
        names.push(format!("{first}.local"));
        names.push(name);
    }
    names
}

/// The host name, and on a Mac its Bonjour name (which macOS keeps apart from the host name).
fn system_names() -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(name) = hostname::get() {
        names.push(name.to_string_lossy().into_owned());
    }
    #[cfg(target_os = "macos")]
    if let Ok(output) = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "LocalHostName"])
        .output()
    {
        names.push(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    names
}

#[derive(Debug, PartialEq, Eq)]
enum Host {
    Address(IpAddr),
    /// Lower case, without the trailing dot.
    Name(String),
}

impl Host {
    fn text(&self) -> String {
        match self {
            Self::Address(ip) => ip.to_string(),
            Self::Name(name) => name.clone(),
        }
    }
}

/// The host of `host`, `host:port`, `[v6]` or `[v6]:port`. `None` for anything that is not exactly that.
fn host_of(value: &str) -> Option<Host> {
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        // A zone (`%en0`) only says which network card a link-local address is on.
        let address: Ipv6Addr = inside.split('%').next()?.parse().ok()?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':')?),
        };
        (Host::Address(IpAddr::V6(address)), port)
    } else {
        let (host, port) = match value.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (value, None),
        };
        let host = match host.parse::<Ipv4Addr>() {
            Ok(address) => Host::Address(IpAddr::V4(address)),
            Err(_) => Host::Name(name_of(host)?),
        };
        (host, port)
    };
    let port_ok =
        port.is_none_or(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok());
    port_ok.then_some(host)
}

fn name_of(host: &str) -> Option<String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    let labels_ok = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    });
    // A name that ends in a number is an address written in an unusual way; browsers never send one.
    let last = host.rsplit('.').next().unwrap_or_default();
    let number = last.bytes().all(|b| b.is_ascii_digit());
    (host.len() <= 253 && labels_ok && !number).then(|| host.to_ascii_lowercase())
}

/// Refuses a request sent to a name StagePilot does not answer to.
pub async fn guard(State(check): State<Arc<HostCheck>>, request: Request, next: Next) -> Response {
    if request.extensions().get::<RemoteContext>().is_some() {
        return next.run(request).await;
    }
    let mut named: Vec<Option<&str>> = request
        .headers()
        .get_all(header::HOST)
        .iter()
        .map(|value| value.to_str().ok())
        .collect();
    let headers = named.len();
    named.extend(request.uri().authority().map(|a| Some(a.as_str())));
    let mut allowed = headers <= 1;
    for value in named {
        allowed = allowed
            && match value {
                Some(value) => check.allows(value).await,
                None => false,
            };
    }
    if allowed {
        return next.run(request).await;
    }
    let mut response = (StatusCode::FORBIDDEN, REFUSED).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn check(extra: &str, own: &'static [&'static str]) -> Arc<HostCheck> {
        HostCheck::new(
            extra,
            Arc::new(move || own.iter().map(|n| n.to_string()).collect()),
        )
    }

    #[tokio::test]
    async fn names_that_cannot_come_from_public_dns_are_answered() {
        let check = check("", &["Stage-Mac.church.example"]);
        for host in [
            "localhost",
            "LOCALHOST:8765",
            "localhost.",
            "tauri.localhost",
            "127.0.0.1:8765",
            "127.8.9.1",
            "[::1]:8765",
            "10.0.0.5:8765",
            "172.16.0.9",
            "192.168.1.20:9000",
            "169.254.10.10:8765",
            "[fe80::1]:8765",
            "[fe80::1%en0]:8765",
            "[fd12:3456::7]",
            "[::ffff:192.168.1.20]:8765",
            "stage-mac:8765",
            "STAGE_PC",
            "stage-mac.local:8765",
            "Stage-Mac.Local.",
            "stage-mac.church.example:8765",
        ] {
            assert!(check.allows(host).await, "{host}");
        }
    }

    #[tokio::test]
    async fn every_other_name_and_malformed_value_is_refused() {
        let check = check("", &["stage-mac"]);
        for host in [
            "",
            "example.com",
            "example.com:8765",
            "localhost.example.com",
            "127.0.0.1.example.com",
            "192.168.1.20.example.com:8765",
            "stage-mac.example.com",
            "other-mac.local",
            "stage-mac.local.example.com",
            "8.8.8.8:8765",
            "0.0.0.0:8765",
            "100.64.0.10",
            "[2001:db8::1]:8765",
            "[::ffff:8.8.8.8]",
            "::1",
            "[::1",
            "[::1]x",
            "[localhost]",
            "localhost:port",
            "localhost:99999",
            "user@localhost",
            "localhost/path",
            "local host",
            "a..local",
            "2130706433",
            "127.1",
        ] {
            assert!(!check.allows(host).await, "{host:?}");
        }
    }

    #[tokio::test]
    async fn extra_names_are_exact_and_work_with_any_port() {
        let check = check(" Stage.Example.org , 100.64.0.10:1,, bad name", &[]);
        for host in [
            "stage.example.org",
            "STAGE.example.org:8443",
            "100.64.0.10:8765",
        ] {
            assert!(check.allows(host).await, "{host}");
        }
        for host in [
            "example.org",
            "a.stage.example.org",
            "100.64.0.11",
            "bad name",
        ] {
            assert!(!check.allows(host).await, "{host}");
        }
    }

    #[tokio::test]
    async fn the_system_is_asked_only_for_a_name_it_could_own_and_not_again_at_once() {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let check = HostCheck::new(
            "",
            Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                vec!["stage-mac".into()]
            }),
        );
        for host in ["localhost", "192.168.1.20", "stage-mac"] {
            assert!(check.allows(host).await);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        for _ in 0..50 {
            assert!(!check.allows("elsewhere.example").await);
            assert!(check.allows("stage-mac.local").await);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        // Renamed while running: found once the pause is over.
        check.own.lock().await.looked = Instant::now().checked_sub(LOOK_AGAIN);
        assert!(!check.allows("new-name.local").await);
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn this_computer_has_a_name() {
        assert!(!with_local_names(&system_names()).is_empty());
    }
}
