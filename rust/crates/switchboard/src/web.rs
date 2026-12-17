//! Stand-in for `caution::http` (crates/caution/API.md §5.1) until the caution crate lands.
//! Same field and method names, so swapping is `use caution::http::*`.

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub raw_query: String,
    pub headers: Vec<(String, String)>,
    pub remote_addr: String,
    pub tls: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SameSite {
    #[default]
    Default,
    Lax,
    Strict,
    None,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
}

impl Cookie {
    /// Go's Cookie.String() for the fields Switchboard sets.
    pub fn to_header_string(&self) -> String {
        let mut s = format!("{}={}", self.name, self.value);
        if !self.path.is_empty() {
            s.push_str(&format!("; Path={}", self.path));
        }
        if self.http_only {
            s.push_str("; HttpOnly");
        }
        if self.secure {
            s.push_str("; Secure");
        }
        match self.same_site {
            SameSite::Default => {}
            SameSite::Lax => s.push_str("; SameSite=Lax"),
            SameSite::Strict => s.push_str("; SameSite=Strict"),
            SameSite::None => s.push_str("; SameSite=None"),
        }
        s
    }
}

impl Request {
    pub fn new(method: &str, target: &str) -> Request {
        let (path, q) = target.split_once('?').unwrap_or((target, ""));
        Request { method: method.into(), path: path.into(), raw_query: q.into(), ..Default::default() }
    }

    /// Go's URL.Query().Get, but None when missing.
    pub fn query(&self, k: &str) -> Option<String> {
        url::form_urlencoded::parse(self.raw_query.as_bytes()).find(|(n, _)| n == k).map(|(_, v)| v.into_owned())
    }

    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }

    pub fn add_cookie(&mut self, c: &Cookie) {
        let pair = format!("{}={}", c.name, c.value);
        if let Some((_, v)) = self.headers.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case("Cookie")) {
            v.push_str("; ");
            v.push_str(&pair);
        } else {
            self.headers.push(("Cookie".into(), pair));
        }
    }

    pub fn cookie(&self, name: &str) -> Option<Cookie> {
        for (n, v) in &self.headers {
            if !n.eq_ignore_ascii_case("Cookie") {
                continue;
            }
            for part in v.split(';') {
                let part = part.trim();
                if let Some((k, val)) = part.split_once('=') {
                    if k == name {
                        let val = val.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(val);
                        return Some(Cookie { name: k.into(), value: val.into(), ..Default::default() });
                    }
                }
            }
        }
        None
    }
}

#[derive(Clone, Debug, Default)]
pub struct Response {
    status: u16,
    pub headers: Vec<(String, String)>,
    body: Vec<u8>,
}

pub const STATUS_OK: u16 = 200;
pub const STATUS_FOUND: u16 = 302;
pub const STATUS_BAD_REQUEST: u16 = 400;
pub const STATUS_UNAUTHORIZED: u16 = 401;
pub const STATUS_NOT_FOUND: u16 = 404;

impl Response {
    pub fn status(&self) -> u16 {
        if self.status == 0 {
            STATUS_OK
        } else {
            self.status
        }
    }
    pub fn set_status(&mut self, s: u16) {
        self.status = s;
    }
    pub fn body(&self) -> &[u8] {
        &self.body
    }
    pub fn write(&mut self, b: &[u8]) {
        self.body.extend_from_slice(b);
    }
    pub fn set_header(&mut self, k: &str, v: &str) {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(k));
        self.headers.push((k.into(), v.into()));
    }
    pub fn add_header(&mut self, k: &str, v: &str) {
        self.headers.push((k.into(), v.into()));
    }
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
    pub fn set_cookie(&mut self, c: &Cookie) {
        self.add_header("Set-Cookie", &c.to_header_string());
    }
    /// Cookies set on the response (Go's Result().Cookies()).
    pub fn cookies(&self) -> Vec<Cookie> {
        self.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("Set-Cookie"))
            .filter_map(|(_, v)| {
                let mut parts = v.split(';').map(str::trim);
                let (name, value) = parts.next()?.split_once('=')?;
                let mut c = Cookie { name: name.into(), value: value.into(), ..Default::default() };
                for a in parts {
                    let (k, val) = a.split_once('=').unwrap_or((a, ""));
                    match k.to_ascii_lowercase().as_str() {
                        "path" => c.path = val.into(),
                        "httponly" => c.http_only = true,
                        "secure" => c.secure = true,
                        "samesite" => {
                            c.same_site = match val.to_ascii_lowercase().as_str() {
                                "lax" => SameSite::Lax,
                                "strict" => SameSite::Strict,
                                "none" => SameSite::None,
                                _ => SameSite::Default,
                            }
                        }
                        _ => {}
                    }
                }
                Some(c)
            })
            .collect()
    }
    /// http.Error
    pub fn error(&mut self, msg: &str, code: u16) {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("Content-Length"));
        self.set_header("Content-Type", "text/plain; charset=utf-8");
        self.set_header("X-Content-Type-Options", "nosniff");
        self.set_status(code);
        self.body = format!("{msg}\n").into_bytes();
    }
    /// http.Redirect for a GET of an absolute path.
    pub fn redirect(&mut self, url: &str, code: u16) {
        self.set_header("Location", url);
        self.set_header("Content-Type", "text/html; charset=utf-8");
        self.set_status(code);
        let text = match code {
            STATUS_FOUND => "Found",
            301 => "Moved Permanently",
            303 => "See Other",
            307 => "Temporary Redirect",
            308 => "Permanent Redirect",
            _ => "",
        };
        self.body = format!("<a href=\"{}\">{text}</a>.\n\n", html_escape(url)).into_bytes();
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;")
}
