//! HTTP for the catalog: an injectable [`Http`] seam, the real `curl` client, a per-host rate limit, an on-disk TTL cache and the
//! [`Fetcher`] that composes them and records the response sha256.
//!
//! The real client spawns `curl` with an argv (never a shell string); headers, which may hold a token, go to curl on stdin as a
//! config file so they never appear in a process list; only https is allowed (also across redirects). Time is a [`Clock`], so the
//! limiter and the cache TTL are tested without sleeping.

use super::{sha256_hex, url_encode, Res, USER_AGENT};
use crate::compiler::json::Json;
use apeiron::map::hashtrinity::Table;
use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Mutex;

/// One HTTPS GET. `headers` may hold secrets and are therefore never put on an argv.
#[derive(Clone, Debug, PartialEq)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub timeout_s: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    /// Lower-cased names, from the final response only.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

pub trait Http {
    /// Transport failures (curl could not connect, timed out) are `Err`; any HTTP status is `Ok`.
    fn send(&self, req: &HttpRequest) -> Res<HttpResponse>;
}

pub trait Clock {
    fn now_s(&self) -> f64;
    fn sleep_s(&self, secs: f64);
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_s(&self) -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64())
    }
    fn sleep_s(&self, secs: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(secs.max(0.0)));
    }
}

/// A clock a test moves by hand; `sleep_s` advances it and logs the sleep.
pub struct FakeClock {
    now: RefCell<f64>,
    pub slept: RefCell<Vec<f64>>,
}

impl FakeClock {
    pub fn new(start: f64) -> FakeClock {
        FakeClock {
            now: RefCell::new(start),
            slept: RefCell::new(Vec::new()),
        }
    }
    pub fn advance(&self, secs: f64) {
        *self.now.borrow_mut() += secs;
    }
}

impl Clock for FakeClock {
    fn now_s(&self) -> f64 {
        *self.now.borrow()
    }
    fn sleep_s(&self, secs: f64) {
        self.slept.borrow_mut().push(secs);
        self.advance(secs);
    }
}

/// A value inside a double-quoted curl config string: curl honours `\\ \" \t \n \r \v`. A newline in a header would be
/// header injection, so it is refused rather than escaped.
pub fn curl_config_quote(v: &str) -> Res<String> {
    if v.contains('\n') || v.contains('\r') || v.contains('\0') {
        return Err("a header value may not contain a newline or NUL".into());
    }
    let mut out = String::with_capacity(v.len() + 2);
    out.push('"');
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(out)
}

/// The curl config fed on stdin: the headers. The URL is on the argv.
pub fn curl_config(headers: &[(String, String)]) -> Res<String> {
    let mut cfg = String::new();
    for (k, v) in headers {
        if k.is_empty() || k.contains([':', '\n', '\r', ' ']) {
            return Err(format!("bad header name '{k}'"));
        }
        cfg.push_str(&format!(
            "header = {}\n",
            curl_config_quote(&format!("{k}: {v}"))?
        ));
    }
    Ok(cfg)
}

/// A URL curl will be given: https only, no control characters or spaces (a space would end the config token).
pub fn check_https(url: &str) -> Res<()> {
    if !url.starts_with("https://") {
        return Err(format!("refusing a non-https url: {url}"));
    }
    if url.chars().any(|c| c.is_control() || c == ' ') {
        return Err(format!(
            "refusing a url with spaces or control characters: {url:?}"
        ));
    }
    Ok(())
}

/// The argv of the GET curl process. Response headers go to stdout ahead of the body (`-D -`), parsed by [`parse_curl_output`].
pub fn curl_argv(req: &HttpRequest) -> Res<Vec<String>> {
    check_https(&req.url)?;
    Ok([
        "curl",
        "-sS",
        "--proto",
        "=https",
        "-L",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "3",
        "--max-time",
        &req.timeout_s.to_string(),
        "-A",
        USER_AGENT,
        "-K",
        "-",
        "-D",
        "-",
        &req.url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect())
}

/// Splits curl's stdout (`-D -`: one header block per hop, a proxy CONNECT block possibly first, then the body) into the final
/// response. Blocks are consumed while the remainder starts with `HTTP/`, so only the last hop's status and headers count.
pub fn parse_curl_output(out: &str) -> Res<HttpResponse> {
    let mut rest = out;
    let mut status = 0u16;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut hops = 0;
    while rest.starts_with("HTTP/") {
        let (block, after) = match rest.find("\r\n\r\n") {
            Some(i) => (&rest[..i], &rest[i + 4..]),
            None => match rest.find("\n\n") {
                Some(i) => (&rest[..i], &rest[i + 2..]),
                None => (rest, ""),
            },
        };
        let mut lines = block.lines();
        let first = lines.next().unwrap_or("");
        status = first
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .ok_or(format!("bad status line '{first}'"))?;
        headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        rest = after;
        hops += 1;
        if hops > 8 {
            return Err("curl output has too many header blocks".into());
        }
    }
    if hops == 0 {
        return Err("curl produced no status line".into());
    }
    Ok(HttpResponse {
        status,
        headers,
        body: rest.to_string(),
    })
}

/// The real client: spawns `curl`.
pub struct CurlHttp;

impl Http for CurlHttp {
    fn send(&self, req: &HttpRequest) -> Res<HttpResponse> {
        let argv = curl_argv(req)?;
        let cfg = curl_config(&req.headers)?;
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start curl: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(cfg.as_bytes())
                .map_err(|e| format!("curl stdin: {e}"))?;
        }
        let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "curl failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        parse_curl_output(&String::from_utf8_lossy(&out.stdout))
    }
}

/// (url prefix, status, headers, body)
type Route = (String, u16, Vec<(String, String)>, String);

/// Recorded responses for tests: a request matches the first route whose URL is a prefix of it. Every request is logged.
pub struct FixtureHttp {
    routes: Vec<Route>,
    pub log: Mutex<Vec<HttpRequest>>,
}

impl FixtureHttp {
    pub fn new() -> FixtureHttp {
        FixtureHttp {
            routes: Vec::new(),
            log: Mutex::new(Vec::new()),
        }
    }
    #[must_use]
    pub fn route(self, url_prefix: &str, status: u16, body: &str) -> FixtureHttp {
        self.route_with(url_prefix, status, &[], body)
    }
    #[must_use]
    pub fn route_with(
        mut self,
        url_prefix: &str,
        status: u16,
        headers: &[(&str, &str)],
        body: &str,
    ) -> FixtureHttp {
        let h = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        self.routes
            .push((url_prefix.to_string(), status, h, body.to_string()));
        self
    }
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

impl Default for FixtureHttp {
    fn default() -> Self {
        FixtureHttp::new()
    }
}

impl Http for FixtureHttp {
    fn send(&self, req: &HttpRequest) -> Res<HttpResponse> {
        if let Ok(mut l) = self.log.lock() {
            l.push(req.clone());
        }
        self.routes
            .iter()
            .find(|(p, _, _, _)| req.url.starts_with(p.as_str()))
            .map(|(_, s, h, b)| HttpResponse {
                status: *s,
                headers: h.clone(),
                body: b.clone(),
            })
            .ok_or(format!("no fixture for {}", req.url))
    }
}

/// Lets a test keep a handle on its fixture (to read the request log) while the fetcher owns another.
impl<T: Http + ?Sized> Http for Rc<T> {
    fn send(&self, req: &HttpRequest) -> Res<HttpResponse> {
        (**self).send(req)
    }
}

/// Per-host minimum spacing between requests. A host with no entry uses `default_interval_s`.
pub struct RateLimiter {
    pub default_interval_s: f64,
    overrides: Vec<(String, f64)>,
    last: Table<String, f64>,
}

impl RateLimiter {
    pub fn new(default_interval_s: f64) -> RateLimiter {
        RateLimiter {
            default_interval_s,
            overrides: Vec::new(),
            last: Table::new(),
        }
    }
    #[must_use]
    pub fn with_host(mut self, host: &str, interval_s: f64) -> RateLimiter {
        self.overrides.push((host.to_string(), interval_s));
        self
    }
    pub fn interval_for(&self, host: &str) -> f64 {
        self.overrides
            .iter()
            .find(|(h, _)| h == host)
            .map_or(self.default_interval_s, |(_, i)| *i)
    }
    /// Sleeps (on `clock`) until `host` may be called again, then stamps it. Returns the seconds slept.
    pub fn wait(&mut self, host: &str, clock: &dyn Clock) -> f64 {
        let key = host.to_string();
        let gap = self.interval_for(host);
        let mut slept = 0.0;
        if let Some(&prev) = self.last.get_exact(&key) {
            let due = prev + gap;
            let now = clock.now_s();
            if due > now {
                slept = due - now;
                clock.sleep_s(slept);
            }
        }
        self.last.put(key, clock.now_s());
        slept
    }
}

pub fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or("")
}

/// An on-disk cache of 2xx responses keyed by the request hash, valid for `ttl_s` seconds.
pub struct Cache {
    pub dir: PathBuf,
    pub ttl_s: f64,
}

pub struct Cached {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Cache {
    /// The key hashes the URL and whether the request was authenticated, never the secret itself, so a token cannot leak into
    /// a file name and an anonymous answer is never served to an authenticated caller (or the reverse).
    pub fn key(req: &HttpRequest) -> String {
        let authed = req
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("authorization"));
        sha256_hex(format!("GET\n{}\nauth={authed}", req.url).as_bytes())
    }
    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }
    pub fn get(&self, key: &str, now: f64) -> Option<Cached> {
        let text = std::fs::read_to_string(self.path(key)).ok()?;
        let j = Json::parse(&text).ok()?;
        let at = j.get("fetched_at")?.as_f64()?;
        if now < at || now - at > self.ttl_s {
            return None;
        }
        Some(Cached {
            status: j.get("status")?.as_i64()? as u16,
            headers: j
                .get("headers")?
                .as_arr()?
                .iter()
                .filter_map(|h| Some((h.str_at("k")?.to_string(), h.str_at("v")?.to_string())))
                .collect(),
            body: j.str_at("body")?.to_string(),
        })
    }
    pub fn put(&self, key: &str, resp: &HttpResponse, now: f64) -> Res<()> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| format!("cache dir {}: {e}", self.dir.display()))?;
        // Only `link` is kept: the pagination header the callers read.
        let hs = resp
            .headers
            .iter()
            .filter(|(k, _)| k == "link")
            .map(|(k, v)| Json::obj().with("k", Json::s(k)).with("v", Json::s(v)))
            .collect();
        let j = Json::obj()
            .with("fetched_at", Json::Int(now as i64))
            .with("status", Json::Int(i64::from(resp.status)))
            .with("headers", Json::Arr(hs))
            .with("body", Json::s(&resp.body));
        let tmp = self.dir.join(format!("{key}.tmp"));
        std::fs::write(&tmp, j.canonical()).map_err(|e| format!("cache write: {e}"))?;
        std::fs::rename(&tmp, self.path(key)).map_err(|e| format!("cache rename: {e}"))
    }
}

/// What a provider gets back: the body, how it was obtained and its sha256.
#[derive(Clone, Debug)]
pub struct Fetched {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub sha256: String,
    pub from_cache: bool,
}

impl Fetched {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Res<Json> {
        Json::parse(&self.body).map_err(|e| format!("{}: response is not JSON: {e}", self.url))
    }
}

/// Rate limit, cache, send, hash. Providers share one through an `Rc`.
pub struct Fetcher {
    http: Box<dyn Http>,
    clock: Box<dyn Clock>,
    limiter: RefCell<RateLimiter>,
    cache: Option<Cache>,
    pub timeout_s: u64,
}

impl Fetcher {
    pub fn new(
        http: Box<dyn Http>,
        clock: Box<dyn Clock>,
        limiter: RateLimiter,
        cache: Option<Cache>,
    ) -> Fetcher {
        Fetcher {
            http,
            clock,
            limiter: RefCell::new(limiter),
            cache,
            timeout_s: 30,
        }
    }

    /// The real thing: curl, the system clock, 0.5 s between calls to a host (Hugging Face allows 500 per 5 minutes), cache in
    /// `cache_dir` for `ttl_s` seconds.
    pub fn live(cache_dir: Option<PathBuf>, ttl_s: f64) -> Rc<Fetcher> {
        Rc::new(Fetcher::new(
            Box::new(CurlHttp),
            Box::new(SystemClock),
            RateLimiter::new(0.5)
                .with_host("pirateface.co", 1.0)
                .with_host("www.kaggle.com", 1.0),
            cache_dir.map(|dir| Cache { dir, ttl_s }),
        ))
    }

    pub fn now_s(&self) -> f64 {
        self.clock.now_s()
    }

    pub fn get(&self, url: &str, headers: &[(String, String)]) -> Res<Fetched> {
        check_https(url)?;
        let req = HttpRequest {
            url: url.to_string(),
            headers: headers.to_vec(),
            timeout_s: self.timeout_s,
        };
        let key = Cache::key(&req);
        if let Some(c) = &self.cache {
            if let Some(hit) = c.get(&key, self.clock.now_s()) {
                let sha256 = sha256_hex(hit.body.as_bytes());
                return Ok(Fetched {
                    url: req.url,
                    status: hit.status,
                    headers: hit.headers,
                    body: hit.body,
                    sha256,
                    from_cache: true,
                });
            }
        }
        let mut resp = self.send_limited(&req)?;
        if resp.status == 429 {
            // One polite retry, honouring Retry-After up to a minute.
            let wait = resp
                .header("retry-after")
                .and_then(|v| v.trim().parse::<f64>().ok())
                .unwrap_or(5.0)
                .clamp(1.0, 60.0);
            self.clock.sleep_s(wait);
            resp = self.send_limited(&req)?;
        }
        if resp.ok() {
            if let Some(c) = &self.cache {
                // A cache that cannot be written is a missing optimisation, not a failed search.
                let _ = c.put(&key, &resp, self.clock.now_s());
            }
        }
        let sha256 = sha256_hex(resp.body.as_bytes());
        Ok(Fetched {
            url: req.url,
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
            sha256,
            from_cache: false,
        })
    }

    fn send_limited(&self, req: &HttpRequest) -> Res<HttpResponse> {
        self.limiter
            .borrow_mut()
            .wait(host_of(&req.url), self.clock.as_ref());
        self.http.send(req)
    }
}

/// `https://host/path?k=v&...` with each value percent-encoded.
pub fn url_with(base: &str, params: &[(&str, &str)]) -> String {
    let q: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", url_encode(v)))
        .collect();
    if q.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", q.join("&"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(h: &[(&str, &str)]) -> HttpRequest {
        HttpRequest {
            url: "https://api.example.test/x?q=1".into(),
            headers: h
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            timeout_s: 30,
        }
    }

    #[test]
    fn the_secret_is_on_stdin_and_never_on_the_argv() {
        let r = req(&[("Authorization", "Bearer hf_secret")]);
        let argv = curl_argv(&r).unwrap();
        assert!(argv.iter().all(|a| !a.contains("hf_secret")), "{argv:?}");
        assert!(argv.contains(&r.url));
        assert!(argv.iter().any(|a| a.contains("corpusforge")));
        assert!(curl_config(&r.headers)
            .unwrap()
            .contains("header = \"Authorization: Bearer hf_secret\"\n"));
    }

    #[test]
    fn injection_and_clear_text_are_refused() {
        assert!(curl_config(&[("A".into(), "x\nHost: evil".into())]).is_err());
        assert!(curl_config(&[("Bad:Name".into(), "v".into())]).is_err());
        let mut r = req(&[]);
        r.url = "http://api.example.test/".into();
        assert!(curl_argv(&r).unwrap_err().contains("non-https"));
        r.url = "https://a.test/ x".into();
        assert!(curl_argv(&r).is_err());
    }

    #[test]
    fn parses_headers_proxy_block_redirect_and_body() {
        let out = "HTTP/1.1 200 Connection Established\r\n\r\nHTTP/2 302\r\nlocation: https://b.test/\r\n\r\nHTTP/2 200\r\nContent-Type: application/json\r\nLink: <https://n>; rel=\"next\"\r\n\r\n{\"a\":1}";
        let r = parse_curl_output(out).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, "{\"a\":1}");
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert_eq!(r.header("link"), Some("<https://n>; rel=\"next\""));
        assert!(parse_curl_output("no headers").is_err());
        assert_eq!(parse_curl_output("HTTP/2 204\r\n\r\n").unwrap().body, "");
    }

    #[test]
    fn rate_limiter_spaces_calls_per_host_on_an_injected_clock() {
        let clock = FakeClock::new(1000.0);
        let mut rl = RateLimiter::new(0.5).with_host("slow.test", 2.0);
        assert_eq!(rl.wait("a.test", &clock), 0.0);
        clock.advance(0.2);
        let s = rl.wait("a.test", &clock);
        assert!((s - 0.3).abs() < 1e-9, "{s}");
        // another host is independent
        assert_eq!(rl.wait("b.test", &clock), 0.0);
        assert_eq!(rl.wait("slow.test", &clock), 0.0);
        let s = rl.wait("slow.test", &clock);
        assert!((s - 2.0).abs() < 1e-9, "{s}");
        // enough time has passed: no sleep
        clock.advance(5.0);
        assert_eq!(rl.wait("a.test", &clock), 0.0);
        assert_eq!(clock.slept.borrow().len(), 2);
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cfcat-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn cache_ttl_with_an_injected_clock_and_no_secret_in_the_key() {
        let dir = tmpdir("ttl");
        let c = Cache {
            dir: dir.clone(),
            ttl_s: 100.0,
        };
        let r = req(&[("Authorization", "Bearer SECRETTOKEN")]);
        let key = Cache::key(&r);
        assert!(!key.contains("SECRETTOKEN"));
        assert_ne!(
            key,
            Cache::key(&req(&[])),
            "anonymous and authenticated answers must not share an entry"
        );
        assert!(c.get(&key, 1000.0).is_none());
        let resp = HttpResponse {
            status: 200,
            headers: vec![("link".into(), "<n>".into())],
            body: "{\"x\":1}".into(),
        };
        c.put(&key, &resp, 1000.0).unwrap();
        let hit = c.get(&key, 1099.0).unwrap();
        assert_eq!((hit.status, hit.body.as_str()), (200, "{\"x\":1}"));
        assert_eq!(hit.headers, vec![("link".to_string(), "<n>".to_string())]);
        assert!(c.get(&key, 1101.0).is_none(), "expired");
        assert!(c.get(&key, 999.0).is_none(), "from the future");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn fetcher_caches_hashes_limits_and_does_not_cache_errors() {
        let dir = tmpdir("fetch");
        let fx = FixtureHttp::new()
            .route("https://h.test/ok", 200, "{\"a\":1}")
            .route("https://h.test/bad", 500, "boom");
        let clock = Rc::new(FakeClock::new(5000.0));
        struct Shared(Rc<FakeClock>);
        impl Clock for Shared {
            fn now_s(&self) -> f64 {
                self.0.now_s()
            }
            fn sleep_s(&self, s: f64) {
                self.0.sleep_s(s)
            }
        }
        let f = Fetcher::new(
            Box::new(fx),
            Box::new(Shared(clock.clone())),
            RateLimiter::new(1.0),
            Some(Cache {
                dir: dir.clone(),
                ttl_s: 60.0,
            }),
        );
        let a = f.get("https://h.test/ok", &[]).unwrap();
        assert_eq!(a.status, 200);
        assert!(!a.from_cache);
        assert_eq!(a.sha256, sha256_hex(b"{\"a\":1}"));
        let b = f.get("https://h.test/ok", &[]).unwrap();
        assert!(b.from_cache);
        assert_eq!(b.sha256, a.sha256);
        // a miss on another URL on the same host waits out the interval... (the cached call made no request, so only one stamp)
        let e1 = f.get("https://h.test/bad", &[]).unwrap();
        assert_eq!(e1.status, 500);
        let e2 = f.get("https://h.test/bad", &[]).unwrap();
        assert!(!e2.from_cache, "an error is never cached");
        assert!(
            clock.slept.borrow().iter().any(|s| *s > 0.0),
            "the limiter slept between live calls"
        );
        clock.advance(61.0);
        assert!(
            !f.get("https://h.test/ok", &[]).unwrap().from_cache,
            "ttl expired"
        );
        assert!(f.get("http://h.test/ok", &[]).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn host_and_params() {
        assert_eq!(
            host_of("https://huggingface.co/api/x?y=1"),
            "huggingface.co"
        );
        assert_eq!(
            url_with("https://a.test/s", &[("q", "a b"), ("n", "5")]),
            "https://a.test/s?q=a%20b&n=5"
        );
    }
}
