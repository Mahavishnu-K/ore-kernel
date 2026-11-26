use super::super::params::OreResponseMeta;
use crate::registry::NetworkRule;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

/// Max redirect hops; every hop is re-checked against the egress rules.
const MAX_REDIRECTS: usize = 10;

/// Loopback, unspecified, and link-local addresses (incl. cloud metadata at 169.254.169.254).
fn is_local_v4(ip: &Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_unspecified() || ip.is_link_local()
}

fn is_local_v6(ip: &Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_local_v4(&v4);
    }
    // fe80::/10 is link-local
    ip.is_loopback() || ip.is_unspecified() || (ip.segments()[0] & 0xffc0) == 0xfe80
}

/// A URL's host, as an IP address or as a name.
enum Host {
    Ip(IpAddr),
    /// Lowercase, without a trailing dot.
    Name(String),
}

impl Host {
    fn of(url: &reqwest::Url) -> Option<Self> {
        let host = url.host_str()?;
        // IPv6 hosts come back bracketed ("[::1]"). The URL parser already normalizes
        // alternate IPv4 spellings such as "2130706433" or "0x7f.1" to dotted form.
        Some(
            match host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
            {
                Ok(ip) => Host::Ip(ip),
                Err(_) => Host::Name(host.trim_end_matches('.').to_ascii_lowercase()),
            },
        )
    }

    fn is_localhost_name(&self) -> bool {
        matches!(self, Host::Name(d) if d == "localhost" || d.ends_with(".localhost"))
    }
}

/// True if the URL points at this machine (or its link-local network).
fn is_local_host(url: &reqwest::Url) -> bool {
    match Host::of(url) {
        None => true,
        Some(Host::Ip(IpAddr::V4(ip))) => is_local_v4(&ip),
        Some(Host::Ip(IpAddr::V6(ip))) => is_local_v6(&ip),
        Some(host) => host.is_localhost_name(),
    }
}

/// `"*"` allows every path, `"/prefix*"` allows paths starting with `/prefix`,
/// and a plain entry allows that exact path and everything below it.
fn path_allowed(path: &str, allowed_paths: &[String]) -> bool {
    allowed_paths.iter().any(|p| {
        if p == "*" {
            true
        } else if let Some(prefix) = p.strip_suffix('*') {
            path.starts_with(prefix)
        } else {
            let p = p.trim_end_matches('/');
            path == p || path.starts_with(&format!("{}/", p))
        }
    })
}

/// Checks one URL against the agent's egress policy. Used for the original request
/// and again for every redirect hop, so a whitelisted host can't bounce a request elsewhere.
/// Returns the rule that allows the request: the first one, in manifest order, matching
/// host, method, and path. Its `inject_headers` are the only credentials the request gets.
pub(crate) fn check_egress<'a>(
    method: &str,
    url: &reqwest::Url,
    localhost_access: bool,
    rules: &'a [NetworkRule],
) -> Result<&'a NetworkRule, (i32, String)> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err((
            -1,
            format!("Ore Firewall: Scheme '{}' is not allowed", url.scheme()),
        ));
    }

    let host = url.host_str().unwrap_or("");

    if !localhost_access && is_local_host(url) {
        return Err((
            -1,
            format!("Ore Firewall: Localhost access blocked for '{}'", host),
        ));
    }

    let host_rules: Vec<&'a NetworkRule> = rules
        .iter()
        .filter(|r| r.domain == "*" || r.domain.eq_ignore_ascii_case(host))
        .collect();

    if host_rules.is_empty() {
        return Err((
            -1,
            format!("Ore Firewall: Domain '{}' is not whitelisted", host),
        ));
    }

    let method_rules: Vec<&'a NetworkRule> = host_rules
        .into_iter()
        .filter(|r| {
            r.allowed_methods
                .iter()
                .any(|m| m == "*" || m.eq_ignore_ascii_case(method))
        })
        .collect();

    if method_rules.is_empty() {
        return Err((
            -2,
            format!(
                "Ore Firewall: Method '{}' not allowed for '{}'",
                method, host
            ),
        ));
    }

    method_rules
        .into_iter()
        .find(|r| path_allowed(url.path(), &r.allowed_paths))
        .ok_or_else(|| {
            (
                -1,
                format!(
                    "Ore Firewall: Path '{}' not allowed for '{}'",
                    url.path(),
                    host
                ),
            )
        })
}

/// True if the URL's host is this machine's loopback interface.
fn is_loopback_host(url: &reqwest::Url) -> bool {
    match Host::of(url) {
        None => false,
        Some(Host::Ip(IpAddr::V4(ip))) => ip.is_loopback(),
        Some(Host::Ip(IpAddr::V6(ip))) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        Some(host) => host.is_localhost_name(),
    }
}

/// Injected credentials only travel over https, or over http to this machine's loopback
/// interface when the agent may reach localhost (the traffic never leaves the host).
fn credential_transport_ok(url: &reqwest::Url, localhost_access: bool) -> bool {
    url.scheme() == "https" || (url.scheme() == "http" && localhost_access && is_loopback_host(url))
}

/// Return code for a request whose injected credential can't be resolved.
pub const ERR_CREDENTIAL_UNAVAILABLE: i32 = -6;

const SECRET_REDACTION: &str = "[ORE SECRET REDACTED]";

/// Credentials rendered from the allowing rule's `inject_headers`.
struct Injection {
    headers: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
    /// Raw secret values, for scrubbing them out of the response.
    secrets: Vec<String>,
    /// "Authorization from ORE_SECRET_STRIPE", for logs (names only).
    summary: String,
}

/// Resolves the rule's `inject_headers`. `None` when the rule injects nothing.
/// Errors name the header and secret, never a value.
fn render_injection(rule: &NetworkRule) -> Result<Option<Injection>, (i32, String)> {
    if rule.inject_headers.is_empty() {
        return Ok(None);
    }
    let unavailable = |msg: String| {
        (
            ERR_CREDENTIAL_UNAVAILABLE,
            format!("Ore Credentials: {} (rule for '{}')", msg, rule.domain),
        )
    };

    let mut headers = Vec::new();
    let mut secrets = Vec::new();
    let mut summary = Vec::new();
    for (name, template) in &rule.inject_headers {
        let h_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| unavailable(format!("'{}' is not a valid header name", name)))?;

        // One lookup per placeholder: the value fills the template and is kept for scrubbing.
        let used = std::cell::RefCell::new(Vec::new());
        let value = ore_common::manifest::render_header_template(template, |secret| {
            let found = super::secrets::lookup(secret)?;
            used.borrow_mut().push((secret.to_string(), found.clone()));
            Some(found)
        })
        .map_err(|e| unavailable(format!("header '{}': {}", name, e)))?;
        let mut h_value = reqwest::header::HeaderValue::from_str(&value).map_err(|_| {
            unavailable(format!(
                "header '{}': a secret's value is not a valid header value (control characters?)",
                name
            ))
        })?;
        h_value.set_sensitive(true);
        headers.push((h_name, h_value));

        let (names, values): (Vec<String>, Vec<String>) = used.into_inner().into_iter().unzip();
        secrets.extend(values);
        summary.push(if names.is_empty() {
            name.clone()
        } else {
            format!("{} from {}", name, names.join(", "))
        });
    }
    secrets.sort();
    secrets.dedup();
    Ok(Some(Injection {
        headers,
        secrets,
        summary: summary.join("; "),
    }))
}

/// Replaces every occurrence of the injected secrets in a streamed response with
/// `[ORE SECRET REDACTED]`, so an API that echoes request headers can't hand a
/// credential back to the agent. Keeps the last `longest - 1` bytes of each chunk until
/// the next one arrives, so a secret split across chunks is still caught.
struct Scrubber {
    secrets: Vec<String>,
    keep: usize,
    pending: Vec<u8>,
}

impl Scrubber {
    fn new(secrets: &[String]) -> Self {
        let secrets: Vec<String> = secrets.iter().filter(|s| !s.is_empty()).cloned().collect();
        let keep = secrets.iter().map(String::len).max().unwrap_or(1) - 1;
        Self {
            secrets,
            keep,
            pending: Vec::new(),
        }
    }

    /// Scrubs `pending`. Stops at the last `hold` bytes (which could start a secret that
    /// continues in the next chunk) and keeps them pending.
    fn drain(&mut self, hold: usize) -> Vec<u8> {
        let buf = std::mem::take(&mut self.pending);
        let stop = buf.len().saturating_sub(hold);
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        while i < buf.len() {
            if let Some(s) = self
                .secrets
                .iter()
                .find(|s| buf[i..].starts_with(s.as_bytes()))
            {
                out.extend_from_slice(SECRET_REDACTION.as_bytes());
                i += s.len();
            } else if i >= stop {
                break;
            } else {
                out.push(buf[i]);
                i += 1;
            }
        }
        self.pending = buf[i..].to_vec();
        out
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(chunk);
        self.drain(self.keep)
    }

    fn finish(&mut self) -> Vec<u8> {
        self.drain(0)
    }

    fn scrub_str(&self, text: &str) -> String {
        self.secrets.iter().fold(text.to_string(), |out, s| {
            out.replace(s.as_str(), SECRET_REDACTION)
        })
    }
}

/// Everything decided before a request is sent: the egress rules, the allowing rule's
/// credentials, and the credential transport rule. Returns those credentials, if any.
fn authorize(
    method: &str,
    url: &reqwest::Url,
    localhost_access: bool,
    rules: &[NetworkRule],
) -> Result<Option<Injection>, (i32, String)> {
    let rule = check_egress(method, url, localhost_access, rules)?;
    let injection = render_injection(rule)?;
    if injection.is_some() && !credential_transport_ok(url, localhost_access) {
        return Err((
            -1,
            format!(
                "Ore Credentials: injected credentials are only sent over https (refused {})",
                url.scheme()
            ),
        ));
    }
    Ok(injection)
}

/// The checks `execute_ore_fetch` makes before sending, without sending. Lets
/// `ore::fetch_async` report a refusal to the guest synchronously instead of from its
/// background thread.
pub(crate) fn preflight(
    method: &str,
    url: &reqwest::Url,
    localhost_access: bool,
    rules: &[NetworkRule],
) -> Result<(), (i32, String)> {
    authorize(method, url, localhost_access, rules).map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub fn execute_ore_fetch<F>(
    method: &str,
    parsed_url: &reqwest::Url,
    headers: Option<&HashMap<String, String>>,
    body: &[u8],
    target_filename: &str,
    network_enabled: bool,
    localhost_access: bool,
    rules: &[NetworkRule],
    tmp_dir: &Path,
    on_headers: F,
) -> Result<OreResponseMeta, (i32, String)>
where
    F: FnOnce(&OreResponseMeta),
{
    // Global Network Checks
    if !network_enabled {
        crate::kprintln!("-> [FIREWALL] Network access globally disabled.");
        return Err((
            -1,
            "Ore Firewall: Network access globally disabled".to_string(),
        ));
    }

    // Security: Path Traversal Check
    let safe_filename = target_filename
        .strip_prefix(".ore_network/")
        .unwrap_or(target_filename);

    if safe_filename.contains('/') || safe_filename.contains('\\') || safe_filename.contains("..") {
        crate::kprintln!("-> [SANDBOX ERROR] Invalid filename. Path traversal blocked.");
        return Err((-1, "Ore Security: Path traversal blocked".to_string()));
    }

    // Domain, method, path and localhost checks, plus the allowing rule's credentials
    // (resolved on the host; never seen by the guest).
    let injection = match authorize(method, parsed_url, localhost_access, rules) {
        Ok(injection) => injection,
        Err((code, msg)) => {
            crate::kprintln!("-> [FIREWALL] {}", msg);
            return Err((code, msg));
        }
    };

    match &injection {
        Some(inj) => crate::kprintln!(
            "-> [SANDBOX APPROVED] Routing {} to {} safely via Ore (credentials: {})...",
            method,
            parsed_url,
            inj.summary
        ),
        None => crate::kprintln!(
            "-> [SANDBOX APPROVED] Routing {} to {} safely via Ore...",
            method,
            parsed_url
        ),
    }

    // Re-check every redirect hop against the same policy. A request carrying injected
    // credentials also may not leave its host or https: reqwest strips Authorization on a
    // cross-host redirect, but would forward custom headers such as x-api-key.
    let redirect_method = method.to_string();
    let redirect_rules = rules.to_vec();
    let credential_host = injection
        .as_ref()
        .and(parsed_url.host_str())
        .map(|h| h.to_ascii_lowercase());
    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error(format!(
                "Ore Firewall: Too many redirects (max {})",
                MAX_REDIRECTS
            ));
        }
        if let Some(origin) = &credential_host {
            let same_host = attempt
                .url()
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(origin));
            if !same_host || !credential_transport_ok(attempt.url(), localhost_access) {
                return attempt.error(format!(
                    "Redirect blocked. Ore Credentials: a request carrying injected credentials may not leave https://{}",
                    origin
                ));
            }
        }
        match check_egress(
            &redirect_method,
            attempt.url(),
            localhost_access,
            &redirect_rules,
        ) {
            Ok(_) => attempt.follow(),
            Err((_, msg)) => attempt.error(format!("Redirect blocked. {}", msg)),
        }
    });

    // Execute Request
    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .redirect(redirect_policy)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            crate::kprintln!("-> [SANDBOX HTTP ERROR] Could not build HTTP client: {}", e);
            return Err((-3, format!("Could not build HTTP client: {}", e)));
        }
    };

    let http_method = match reqwest::Method::from_bytes(method.as_bytes()) {
        Ok(m) => m,
        Err(e) => {
            crate::kprintln!(
                "-> [SANDBOX HTTP ERROR] Invalid HTTP method '{}': {}",
                method,
                e
            );
            return Err((-2, format!("Invalid HTTP method: {}", method)));
        }
    };

    let mut request = client.request(http_method, parsed_url.clone());

    // Forward request headers. A guest header with the same name as an injected one is
    // dropped, so the agent can't override (or pre-set) a credential.
    let injected_names: Vec<&reqwest::header::HeaderName> = injection
        .iter()
        .flat_map(|inj| inj.headers.iter().map(|(name, _)| name))
        .collect();
    if let Some(hdrs) = headers {
        for (k, v) in hdrs {
            if let (Ok(h_name), Ok(h_val)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(v),
            ) && !injected_names.contains(&&h_name)
            {
                request = request.header(h_name, h_val);
            }
        }
    }
    if let Some(inj) = &injection {
        for (name, value) in &inj.headers {
            request = request.header(name.clone(), value.clone());
        }
    }

    if !body.is_empty() {
        request = request.body(body.to_vec());
    }

    let mut response = match request.send() {
        Ok(res) => res,
        Err(e) => {
            if e.is_redirect() {
                let msg = std::error::Error::source(&e)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| e.to_string());
                crate::kprintln!("-> [FIREWALL] {}", msg);
                return Err((-1, msg));
            }
            crate::kprintln!("-> [SANDBOX HTTP ERROR] {}", e);
            return Err((-3, format!("HTTP request failed: {}", e)));
        }
    };

    // Extract Real Status & Response Headers & Cookies
    let status_u16 = response.status().as_u16();
    let status_text = response
        .status()
        .canonical_reason()
        .unwrap_or("OK")
        .to_string();

    let mut headers_map = HashMap::new();
    for (k, v) in response.headers().iter() {
        if let Ok(v_str) = v.to_str() {
            headers_map.insert(k.as_str().to_string(), v_str.to_string());
        }
    }

    let mut cookies_map = HashMap::new();
    for val in response.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(val_str) = val.to_str()
            && let Some(cookie_pair) = val_str.split(';').next()
        {
            let mut parts = cookie_pair.splitn(2, '=');
            if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
                cookies_map.insert(name.trim().to_string(), value.trim().to_string());
            }
        }
    }

    // An API that echoes request headers must not hand an injected secret to the agent.
    let mut scrubber = injection.as_ref().map(|inj| Scrubber::new(&inj.secrets));
    if let Some(s) = &scrubber {
        for v in headers_map.values_mut().chain(cookies_map.values_mut()) {
            *v = s.scrub_str(v);
        }
    }

    let meta = OreResponseMeta {
        status: status_u16,
        status_text: status_text.clone(),
        headers: headers_map,
        cookies: cookies_map,
    };

    // Notify caller that response metadata is ready (unblocks guest for real-time streaming)
    on_headers(&meta);

    // Streaming to VFS with flush
    let file_dest = tmp_dir.join(target_filename);
    let done_dest = tmp_dir.join(format!("{}.done", target_filename));

    if let Some(parent) = file_dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let mut file = match std::fs::File::create(&file_dest) {
        Ok(f) => f,
        Err(e) => {
            crate::kprintln!(
                "-> [SANDBOX I/O ERROR] Error creating network request file: {}",
                e
            );
            let _ = std::fs::write(&done_dest, format!("error:{}", e));
            return Err((-4, format!("Error creating file: {}", e)));
        }
    };

    let mut buf = [0u8; 8192];
    loop {
        match response.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let scrubbed;
                let out = match &mut scrubber {
                    Some(s) => {
                        scrubbed = s.push(&buf[..n]);
                        &scrubbed[..]
                    }
                    None => &buf[..n],
                };
                if let Err(e) = file.write_all(out) {
                    crate::kprintln!("-> [SANDBOX I/O ERROR] Failed to save chunk: {}", e);
                    let _ = std::fs::write(&done_dest, format!("error:{}", e));
                    return Err((-4, format!("Failed to write chunk: {}", e)));
                }
                let _ = file.flush();
            }
            Err(e) => {
                crate::kprintln!("-> [SANDBOX I/O ERROR] Stream interrupted: {}", e);
                let _ = std::fs::write(&done_dest, format!("error:{}", e));
                return Err((-3, format!("Stream interrupted: {}", e)));
            }
        }
    }
    if let Some(s) = &mut scrubber
        && let Err(e) = file.write_all(&s.finish())
    {
        crate::kprintln!("-> [SANDBOX I/O ERROR] Failed to save chunk: {}", e);
        let _ = std::fs::write(&done_dest, format!("error:{}", e));
        return Err((-4, format!("Failed to write chunk: {}", e)));
    }
    let _ = file.flush();

    // Write stream completion marker
    let _ = std::fs::write(&done_dest, b"ok");

    crate::kprintln!(
        "-> [SANDBOX HTTP] Success ({} {}). Saved response securely to VFS as '{}'.",
        status_u16,
        status_text,
        target_filename
    );

    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(domain: &str, methods: &[&str], paths: &[&str]) -> NetworkRule {
        NetworkRule {
            domain: domain.to_string(),
            allowed_methods: methods.iter().map(|s| s.to_string()).collect(),
            allowed_paths: paths.iter().map(|s| s.to_string()).collect(),
            inject_headers: Default::default(),
        }
    }

    fn rule_with(domain: &str, paths: &[&str], headers: &[(&str, &str)]) -> NetworkRule {
        let mut r = rule(domain, &["*"], paths);
        r.inject_headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        r
    }

    fn check(method: &str, url: &str, localhost: bool, rules: &[NetworkRule]) -> Result<(), i32> {
        let url = reqwest::Url::parse(url).unwrap();
        check_egress(method, &url, localhost, rules)
            .map(|_| ())
            .map_err(|(code, _)| code)
    }

    /// Sets a test-only secret. SAFETY: set_var is only unsafe with concurrent readers of
    /// the same variable; every test uses its own name.
    fn set_secret(name: &str, value: &str) {
        unsafe { std::env::set_var(name, value) };
    }

    #[test]
    fn check_egress_returns_the_rule_that_allows_the_request() {
        let rules = [
            rule("api.x.com", &["GET"], &["/public*"]),
            rule_with(
                "api.x.com",
                &["/v1*"],
                &[("Authorization", "Bearer ${ORE_SECRET_X}")],
            ),
        ];
        let url = reqwest::Url::parse("https://api.x.com/v1/charges").unwrap();
        let r = check_egress("GET", &url, false, &rules).unwrap();
        assert!(r.inject_headers.contains_key("Authorization"));
        let url = reqwest::Url::parse("https://api.x.com/public/status").unwrap();
        let r = check_egress("GET", &url, false, &rules).unwrap();
        assert!(r.inject_headers.is_empty());
    }

    #[test]
    fn scrubber_redacts_secrets_split_across_chunks() {
        let mut s = Scrubber::new(&["sk_live_123".to_string(), "abc".to_string()]);
        let mut out = Vec::new();
        for chunk in [
            &b"token=sk_li"[..],
            b"ve_123 and a",
            b"bc and sk_live_1",
            b"23",
        ] {
            out.extend(s.push(chunk));
        }
        out.extend(s.finish());
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "token=[ORE SECRET REDACTED] and [ORE SECRET REDACTED] and [ORE SECRET REDACTED]"
        );
    }

    #[test]
    fn scrubber_passes_clean_data_through_unchanged() {
        let mut s = Scrubber::new(&["secret".to_string()]);
        let mut out = s.push(b"nothing to see sec");
        out.extend(s.push(b"ret-not quite: secre"));
        out.extend(s.finish());
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "nothing to see [ORE SECRET REDACTED]-not quite: secre"
        );
    }

    /// Serves one request on 127.0.0.1, sends the raw request text back over `tx`, and
    /// replies with `respond(request)`. Returns the base URL.
    fn capture_once(
        respond: impl Fn(&str) -> String + Send + 'static,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let _ = stream.write_all(respond(&text).as_bytes());
                let _ = tx.send(text);
            }
        });
        (format!("http://{}", addr), rx)
    }

    fn ok_response(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nX-Echo: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body.lines().next().unwrap_or(""),
            body
        )
    }

    fn fetch(
        url: &str,
        guest_headers: &[(&str, &str)],
        rules: &[NetworkRule],
        file: &str,
    ) -> Result<OreResponseMeta, (i32, String)> {
        let headers: HashMap<String, String> = guest_headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        execute_ore_fetch(
            "GET",
            &reqwest::Url::parse(url).unwrap(),
            Some(&headers),
            &[],
            file,
            true,
            true,
            rules,
            &std::env::temp_dir(),
            |_| {},
        )
    }

    fn header_line<'a>(request: &'a str, name: &str) -> Vec<&'a str> {
        request
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with(&format!("{}:", name)))
            .collect()
    }

    #[test]
    fn injects_credentials_and_replaces_a_guest_supplied_one() {
        set_secret("ORE_SECRET_FETCH_INJECT", "sk_test_inject_123");
        let (base, rx) = capture_once(|_| ok_response("ok"));
        let rules = [rule_with(
            "127.0.0.1",
            &["*"],
            &[
                ("Authorization", "Bearer ${ORE_SECRET_FETCH_INJECT}"),
                ("x-api-key", "${ORE_SECRET_FETCH_INJECT}"),
            ],
        )];
        let file = format!("inject_{}.bin", std::process::id());
        fetch(
            &format!("{}/v1/charges", base),
            &[("Authorization", "Bearer guest-forged"), ("Accept", "*/*")],
            &rules,
            &file,
        )
        .expect("credentialed request should succeed");

        let req = rx.recv().unwrap();
        assert_eq!(
            header_line(&req, "authorization"),
            ["authorization: Bearer sk_test_inject_123"]
        );
        assert_eq!(
            header_line(&req, "x-api-key"),
            ["x-api-key: sk_test_inject_123"]
        );
        assert_eq!(header_line(&req, "accept"), ["accept: */*"]);
        let _ = std::fs::remove_file(std::env::temp_dir().join(&file));
    }

    #[test]
    fn scrubs_a_secret_the_server_echoes_back() {
        set_secret("ORE_SECRET_FETCH_ECHO", "sk_test_echo_456");
        // The server echoes the Authorization header into both a header and the body.
        let (base, _rx) = capture_once(|req| {
            let auth = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                .unwrap_or("")
                .to_string();
            ok_response(&format!("{}\nend", auth))
        });
        let rules = [rule_with(
            "127.0.0.1",
            &["*"],
            &[("Authorization", "Bearer ${ORE_SECRET_FETCH_ECHO}")],
        )];
        let file = format!("echo_{}.bin", std::process::id());
        let meta = fetch(&format!("{}/echo", base), &[], &rules, &file).unwrap();

        let body = std::fs::read_to_string(std::env::temp_dir().join(&file)).unwrap();
        assert!(!body.contains("sk_test_echo_456"), "{}", body);
        assert!(body.contains("Bearer [ORE SECRET REDACTED]"), "{}", body);
        let echo = &meta.headers["x-echo"];
        assert!(!echo.contains("sk_test_echo_456") && echo.contains("[ORE SECRET REDACTED]"));
        let _ = std::fs::remove_file(std::env::temp_dir().join(&file));
        let _ = std::fs::remove_file(std::env::temp_dir().join(format!("{}.done", file)));
    }

    #[test]
    fn credentialed_request_may_not_redirect_to_another_host() {
        set_secret("ORE_SECRET_FETCH_REDIRECT", "sk_test_redirect_789");
        // 127.0.0.1 redirects to localhost: allowed by the egress rules, but a different
        // host, so the credential guard must stop it.
        let base = redirect_once("http://localhost:9/steal");
        let rules = [
            rule_with(
                "127.0.0.1",
                &["*"],
                &[("x-api-key", "${ORE_SECRET_FETCH_REDIRECT}")],
            ),
            rule("localhost", &["*"], &["*"]),
        ];
        let (code, msg) = fetch(&format!("{}/start", base), &[], &rules, "redir_cred.bin")
            .expect_err("redirect off the credential's host must fail");
        assert_eq!(code, -1);
        assert!(
            msg.contains("Redirect blocked") && msg.contains("Ore Credentials"),
            "{}",
            msg
        );
    }

    #[test]
    fn missing_secret_refuses_the_request_without_connecting() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let rules = [rule_with(
            "127.0.0.1",
            &["*"],
            &[("Authorization", "Bearer ${ORE_SECRET_FETCH_NEVER_SET}")],
        )];
        let (code, msg) = fetch(&base, &[], &rules, "missing.bin").unwrap_err();
        assert_eq!(code, ERR_CREDENTIAL_UNAVAILABLE);
        assert!(msg.contains("ORE_SECRET_FETCH_NEVER_SET"), "{}", msg);
        assert_eq!(
            listener.accept().map(|_| ()).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "no connection may be made"
        );
    }

    #[test]
    fn credentials_are_not_sent_over_plain_http_to_a_remote_host() {
        set_secret("ORE_SECRET_FETCH_PLAIN", "sk_test_plain");
        let rules = [rule_with(
            "example.com",
            &["*"],
            &[("Authorization", "Bearer ${ORE_SECRET_FETCH_PLAIN}")],
        )];
        let (code, msg) = fetch("http://example.com/", &[], &rules, "plain.bin").unwrap_err();
        assert_eq!(code, -1);
        assert!(msg.contains("https"), "{}", msg);
    }

    #[test]
    fn allows_whitelisted_domain_method_and_path() {
        let rules = [rule("api.github.com", &["GET"], &["/repos*"])];
        assert!(check("GET", "https://api.github.com/repos/x/y", false, &rules).is_ok());
    }

    #[test]
    fn rejects_unlisted_domain_and_subdomain() {
        let rules = [rule("github.com", &["*"], &["*"])];
        assert_eq!(check("GET", "https://evil.com/", false, &rules), Err(-1));
        assert_eq!(
            check("GET", "https://api.github.com/", false, &rules),
            Err(-1)
        );
    }

    #[test]
    fn rejects_forbidden_method() {
        let rules = [rule("example.com", &["GET"], &["*"])];
        assert_eq!(
            check("POST", "https://example.com/", false, &rules),
            Err(-2)
        );
    }

    #[test]
    fn enforces_allowed_paths() {
        let rules = [rule("example.com", &["GET"], &["/api", "/static/*"])];
        assert!(check("GET", "https://example.com/api", false, &rules).is_ok());
        assert!(check("GET", "https://example.com/api/v1/users", false, &rules).is_ok());
        assert!(check("GET", "https://example.com/static/a.js", false, &rules).is_ok());
        assert_eq!(
            check("GET", "https://example.com/apiary", false, &rules),
            Err(-1)
        );
        assert_eq!(
            check("GET", "https://example.com/admin", false, &rules),
            Err(-1)
        );
        // ".." is normalized by the URL parser before the check
        assert_eq!(
            check("GET", "https://example.com/api/../admin", false, &rules),
            Err(-1)
        );
    }

    #[test]
    fn empty_allowed_paths_allows_nothing() {
        let rules = [rule("example.com", &["GET"], &[])];
        assert_eq!(check("GET", "https://example.com/", false, &rules), Err(-1));
    }

    #[test]
    fn blocks_local_addresses_even_with_wildcard_domain() {
        let rules = [rule("*", &["*"], &["*"])];
        for url in [
            "http://localhost/",
            "http://LOCALHOST./",
            "http://app.localhost/",
            "http://127.0.0.1/",
            "http://127.0.0.2/",
            "http://2130706433/", // 127.0.0.1 as a decimal integer
            "http://0.0.0.0/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[fe80::1]/",
        ] {
            assert_eq!(check("GET", url, false, &rules), Err(-1), "{}", url);
        }
        assert!(check("GET", "http://127.0.0.1/", true, &rules).is_ok());
    }

    #[test]
    fn rejects_non_http_schemes() {
        let rules = [rule("*", &["*"], &["*"])];
        assert_eq!(check("GET", "file:///etc/passwd", true, &rules), Err(-1));
    }

    /// Serves one request on 127.0.0.1 with a 302 to `location`; returns the base URL.
    fn redirect_once(location: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found
Location: {}
Content-Length: 0
Connection: close

",
                    location
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        format!("http://{}", addr)
    }

    #[test]
    fn redirects_are_rechecked_against_the_rules() {
        // The first hop is allowed (/start); the redirect target is not.
        let base = redirect_once("http://169.254.169.254/latest/meta-data/");
        let rules = [rule("127.0.0.1", &["GET"], &["/start"])];
        let url = reqwest::Url::parse(&format!("{}/start", base)).unwrap();
        let tmp = std::env::temp_dir();

        let result = execute_ore_fetch(
            "GET",
            &url,
            None,
            &[],
            "redirect_test.bin",
            true,
            true,
            &rules,
            &tmp,
            |_| {},
        );

        let (code, msg) = result.expect_err("redirect to a non-whitelisted host must fail");
        assert_eq!(code, -1);
        assert!(msg.contains("Redirect blocked"), "{}", msg);
    }
}
