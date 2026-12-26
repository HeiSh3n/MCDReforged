//! Port of `mcdreforged/utils/request_utils.py`.

use std::fmt;
use std::io::Read;
use std::sync::{Mutex, Once};
use std::time::Duration;

use serde_json::Value;
use ureq::{Agent, Proxy, ResponseExt};

use crate::constants::core;

#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub struct Proxies {
    pub http: Option<String>,
    pub https: Option<String>,
}

static PROXIES: Mutex<Proxies> = Mutex::new(Proxies { http: None, https: None });

pub fn set_proxies(http_proxy: Option<&str>, https_proxy: Option<&str>) {
    *PROXIES.lock().unwrap() = Proxies { http: http_proxy.map(str::to_string), https: https_proxy.map(str::to_string) };
}

pub fn get_proxies() -> Proxies {
    PROXIES.lock().unwrap().clone()
}

pub fn ua(what: Option<&str>) -> String {
    let mut s = format!("MCDReforged/{}", core::VERSION);
    if let Some(what) = what.filter(|what| !what.is_empty()) {
        s.push_str(&format!(" ({what})"));
    }
    s
}

/// Why a request failed
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestError(pub String);

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RequestError {}

impl From<ureq::Error> for RequestError {
    fn from(error: ureq::Error) -> Self {
        Self(error.to_string())
    }
}

/// What the server answered with, without its body
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status_code: u16,
    pub reason: String,
    /// The url of the response, which is not the requested one if it got redirected
    pub url: String,
    pub headers: Vec<(String, String)>,
}

impl Response {
    /// The value of the header, whose name is case-insensitive
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    /// It is an error if the status code is a client error or a server error
    pub fn raise_for_status(&self) -> Result<(), RequestError> {
        let kind = match self.status_code {
            400..=499 => "Client Error",
            500..=599 => "Server Error",
            _ => return Ok(()),
        };
        Err(RequestError(format!("{} {kind}: {} for url: {}", self.status_code, self.reason, self.url)))
    }
}

pub type ResponseBody = Box<dyn Read + Send>;

fn create_agent(url: &str, what: &str, timeout: Option<f64>, allow_redirects: bool) -> Result<Agent, RequestError> {
    // ponytail: TLS runs on ring, which builds with a C compiler alone but has no post-quantum key exchange.
    // Switch to aws-lc-rs (the default of ureq) once needing cmake and nasm to build MCDR is acceptable
    static CRYPTO_PROVIDER: Once = Once::new();
    #[allow(deprecated)]
    CRYPTO_PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });

    let timeout = timeout.filter(|timeout| *timeout > 0.0).map(Duration::from_secs_f64);
    let mut config = Agent::config_builder()
        .http_status_as_error(false)
        .user_agent(ua(Some(what)))
        .timeout_resolve(timeout)
        .timeout_connect(timeout)
        .timeout_recv_response(timeout)
        .timeout_per_read(timeout);
    if !allow_redirects {
        config = config.max_redirects(0).max_redirects_will_error(false);
    }
    // the proxy of the scheme, as configured. Without it, the environment variables for proxies are respected
    let proxies = get_proxies();
    let is_https = url.get(..6).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https:"));
    if let Some(proxy) = if is_https { proxies.https } else { proxies.http } {
        config = config.proxy(Some(Proxy::new(&proxy)?));
    }
    Ok(config.build().into())
}

fn into_response(response: ureq::http::Response<ureq::Body>) -> (Response, ResponseBody) {
    let status = response.status();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned()))
        .collect();
    let info = Response {
        status_code: status.as_u16(),
        reason: status.canonical_reason().unwrap_or_default().to_string(),
        url: response.get_uri().to_string(),
        headers,
    };
    (info, Box::new(response.into_body().into_reader()))
}

/// Send a GET request, and return the response with its body to read.
///
/// * `timeout`: the time in seconds to wait for a connection, and for each piece of data, at most
pub fn get_direct(
    url: &str,
    what: &str,
    timeout: Option<f64>,
    allow_redirects: bool,
) -> Result<(Response, ResponseBody), RequestError> {
    let response = create_agent(url, what, timeout, allow_redirects)?.get(url).call()?;
    Ok(into_response(response))
}

fn read_body_with_size_limited(mut body: ResponseBody, max_size: Option<usize>) -> Result<Vec<u8>, RequestError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = body.read(&mut chunk).map_err(|e| RequestError(e.to_string()))?;
        if n == 0 {
            return Ok(buf);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(max_size) = max_size.filter(|max_size| buf.len() > *max_size) {
            return Err(RequestError(format!("body too large, read {}, max size {max_size}", buf.len())));
        }
    }
}

pub fn get_buf(
    url: &str,
    what: &str,
    timeout: Option<f64>,
    max_size: Option<usize>,
) -> Result<(Response, Vec<u8>), RequestError> {
    let (response, body) = get_direct(url, what, timeout, true)?;
    Ok((response, read_body_with_size_limited(body, max_size)?))
}

/// [`get_buf`] with the first url that works
pub fn get_buf_multi<'a>(
    urls: impl IntoIterator<Item = &'a str>,
    what: &str,
    timeout: Option<f64>,
    max_size: Option<usize>,
) -> Result<(Response, Vec<u8>), RequestError> {
    let mut errors = Vec::new();
    for url in urls {
        match get_buf(url, what, timeout, max_size) {
            Ok(result) => return Ok(result),
            Err(e) => errors.push(e.to_string()),
        }
    }
    Err(RequestError(format!("All attempts failed: {}", errors.join("; "))))
}

pub fn post_json(
    url: &str,
    what: &str,
    payload: &Value,
    timeout: Option<f64>,
    max_size: Option<usize>,
) -> Result<(Response, Vec<u8>), RequestError> {
    let response =
        create_agent(url, what, timeout, true)?.post(url).header("Content-Type", "application/json").send(payload.to_string())?;
    let (response, body) = into_response(response);
    Ok((response, read_body_with_size_limited(body, max_size)?))
}

/// A http server for the tests, which answers what its handler tells it to
#[cfg(test)]
pub(crate) mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    use serde_json::json;

    use super::*;

    /// The request line, the lower-cased headers, and the body of a request
    pub(crate) struct TestRequest {
        pub request_line: String,
        pub headers: Vec<String>,
        pub body: String,
    }

    /// Serve the requests with `(status line, body)` from the handler, and return the url of the server
    pub(crate) fn serve<B: Into<Vec<u8>>>(handler: impl Fn(&TestRequest) -> (&'static str, B) + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    lines.push(line.trim().to_string());
                }
                if lines.is_empty() {
                    continue;
                }
                let headers: Vec<String> = lines[1..].iter().map(|line| line.to_lowercase()).collect();
                let length =
                    headers.iter().find_map(|line| line.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
                let mut body = vec![0u8; length];
                reader.read_exact(&mut body).unwrap();
                let request = TestRequest { request_line: lines[0].clone(), headers, body: String::from_utf8(body).unwrap() };
                let (status, body) = handler(&request);
                let body: Vec<u8> = body.into();
                let head =
                    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\nX-Test: yes\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
            }
        });
        url
    }

    #[test]
    fn user_agent() {
        assert_eq!(ua(None), format!("MCDReforged/{}", core::VERSION));
        assert_eq!(ua(Some("Tester")), format!("MCDReforged/{} (Tester)", core::VERSION));
    }

    #[test]
    fn requests() {
        let url = serve(|request| {
            let user_agent = request.headers.iter().find(|line| line.starts_with("user-agent:")).cloned().unwrap_or_default();
            match request.request_line.as_str() {
                "GET /hello HTTP/1.1" => ("200 OK", user_agent),
                "GET /big HTTP/1.1" => ("200 OK", "x".repeat(10000)),
                "POST /json HTTP/1.1" => (
                    "200 OK",
                    format!("{}|{}", request.body, request.headers.contains(&"content-type: application/json".to_string())),
                ),
                _ => ("404 Not Found", "nothing here".to_string()),
            }
        });

        let (response, buf) = get_buf(&format!("{url}/hello"), "Tester", Some(10.0), Some(1024)).unwrap();
        assert_eq!((response.status_code, response.reason.as_str()), (200, "OK"));
        assert_eq!(response.header("x-test"), Some("yes"));
        assert_eq!(response.raise_for_status(), Ok(()));
        assert_eq!(String::from_utf8(buf).unwrap(), format!("user-agent: mcdreforged/{} (tester)", core::VERSION));

        let error = get_buf(&format!("{url}/big"), "Tester", Some(10.0), Some(5000)).unwrap_err();
        assert!(error.0.starts_with("body too large, read ") && error.0.ends_with(", max size 5000"), "{error}");
        assert_eq!(get_buf(&format!("{url}/big"), "Tester", None, None).unwrap().1.len(), 10000);

        // a bad status is not an error by itself
        let (response, buf) = get_buf(&format!("{url}/nothing"), "Tester", Some(10.0), None).unwrap();
        assert_eq!((response.status_code, buf.as_slice()), (404, b"nothing here".as_slice()));
        let error = response.raise_for_status().unwrap_err();
        assert_eq!(error.0, format!("404 Client Error: Not Found for url: {url}/nothing"));

        let (response, buf) =
            post_json(&format!("{url}/json"), "Tester", &json!({"a": [1, "b"]}), Some(10.0), Some(1024)).unwrap();
        assert_eq!((response.status_code, String::from_utf8(buf).unwrap().as_str()), (200, r#"{"a":[1,"b"]}|true"#));

        // the first url that can be requested wins
        let closed = "http://127.0.0.1:1/closed";
        let (response, _) = get_buf_multi([closed, &format!("{url}/hello")], "Tester", Some(10.0), None).unwrap();
        assert_eq!(response.status_code, 200);
        let error = get_buf_multi([closed, closed], "Tester", Some(10.0), None).unwrap_err();
        assert!(error.0.starts_with("All attempts failed: ") && error.0.contains("; "), "{error}");
    }
}
