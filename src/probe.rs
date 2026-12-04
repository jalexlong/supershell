//! Checks on the live system for guide courses (design/guide-mode.md, section
//! 5.2): services, listening ports, web pages, name lookups, the hostname, and
//! `Probe`, a shell command. Each check has a hard time limit and answers
//! true or false: a check that can't run (no systemctl, no network) is false.
//!
//! Some of these block for up to seconds (an HTTP request, a DNS lookup), so
//! the guide runs them on a background thread, never in its screen loop.

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// How long `HttpGet` waits, connecting and reading together.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(2);
/// The most of a response `HttpGet` reads.
const HTTP_MAX_BYTES: u64 = 1 << 20;
/// `Probe`'s time limit when the course gives none.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// The longest `timeout` a course may give a probe.
pub const PROBE_MAX_SECS: f64 = 30.0;
/// systemctl answers fast; this only guards against a hung bus.
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(5);
/// A name lookup (`getent`), which can wait on a DNS server that isn't there.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);

/// A length of time in a course file: a number of seconds (`2`, `0.5`) or
/// text with a unit (`"3s"`, `"500ms"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Seconds(pub f64);

impl Seconds {
    /// `None` for a negative, zero or absurd value.
    pub fn duration(self) -> Option<Duration> {
        (self.0.is_finite() && self.0 > 0.0 && self.0 <= 86_400.0)
            .then(|| Duration::from_secs_f64(self.0))
    }
}

impl<'de> Deserialize<'de> for Seconds {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(f64),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Number(n) => Ok(Seconds(n)),
            Raw::Text(t) => parse_seconds(&t).map(Seconds).ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "bad time {t:?}: use seconds, like 2, \"2s\" or \"500ms\""
                ))
            }),
        }
    }
}

fn parse_seconds(text: &str) -> Option<f64> {
    let t = text.trim();
    let (number, scale) = if let Some(n) = t.strip_suffix("ms") {
        (n, 0.001)
    } else if let Some(n) = t.strip_suffix('s') {
        (n, 1.0)
    } else {
        (t, 1.0)
    };
    number.trim().parse::<f64>().ok().map(|n| n * scale)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Proto {
    #[default]
    Tcp,
    Udp,
}

impl std::fmt::Display for Proto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Proto::Tcp => "TCP",
            Proto::Udp => "UDP",
        })
    }
}

// --- Running commands with a time limit ---

/// Runs `cmd` with no input or output, in its own process group, and kills the
/// whole group if it is still running after `limit`. `None` if it could not
/// start or ran out of time.
pub fn run_with_timeout(mut cmd: Command, limit: Duration) -> Option<ExitStatus> {
    use std::os::unix::process::CommandExt;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                // The group: a probe's `sleep` or pipeline goes with it.
                let _ = Command::new("kill")
                    .args(["-s", "KILL", "--", &format!("-{}", child.id())])
                    .stderr(Stdio::null())
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// A systemd unit name as `systemctl` takes it: never an option.
pub fn valid_unit(unit: &str) -> bool {
    !unit.is_empty()
        && !unit.starts_with('-')
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ":_.@-\\".contains(c))
}

fn systemctl(verb: &str, unit: &str) -> bool {
    if !valid_unit(unit) {
        return false;
    }
    let mut cmd = Command::new("systemctl");
    cmd.args([verb, "--quiet", "--", unit]);
    run_with_timeout(cmd, SYSTEMCTL_TIMEOUT).is_some_and(|s| s.success())
}

/// `systemctl is-active`: the unit is running.
pub fn service_active(unit: &str) -> bool {
    systemctl("is-active", unit)
}

/// `systemctl is-enabled`: the unit starts at boot.
pub fn service_enabled(unit: &str) -> bool {
    systemctl("is-enabled", unit)
}

/// `bash -c <run>` as the student, from their home folder, with no input.
/// True if it exits with `expect_status` within `limit`.
pub fn run_probe(run: &str, expect_status: i32, limit: Duration) -> bool {
    let mut cmd = Command::new("bash");
    cmd.args(["-c", run]);
    if let Some(home) = std::env::var_os("HOME") {
        cmd.current_dir(home);
    }
    run_with_timeout(cmd, limit).is_some_and(|s| s.code() == Some(expect_status))
}

// --- Ports ---

/// Something on this machine listens on `port`. On Linux this reads
/// `/proc/net` (no root needed, and no packet sent); elsewhere it tries the
/// port on the loopback addresses.
pub fn port_listening(port: u16, proto: Proto) -> bool {
    let tables: &[&str] = match proto {
        Proto::Tcp => &["/proc/net/tcp", "/proc/net/tcp6"],
        Proto::Udp => &["/proc/net/udp", "/proc/net/udp6"],
    };
    let mut any_table = false;
    for table in tables {
        if let Ok(text) = std::fs::read_to_string(table) {
            any_table = true;
            if proc_net_listens(&text, port, proto) {
                return true;
            }
        }
    }
    if any_table {
        return false;
    }
    match proto {
        Proto::Tcp => ["127.0.0.1", "::1"].iter().any(|ip| {
            let addr = SocketAddr::new(ip.parse().expect("literal address"), port);
            TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
        }),
        // A socket we can't bind is one someone else holds.
        Proto::Udp => UdpSocket::bind(("0.0.0.0", port)).is_err(),
    }
}

/// Whether a `/proc/net/{tcp,udp}[6]` table has a socket on `port` in the
/// listening state (TCP `0A`; UDP `07`, an unconnected socket).
pub fn proc_net_listens(table: &str, port: u16, proto: Proto) -> bool {
    let want_state = match proto {
        Proto::Tcp => "0A",
        Proto::Udp => "07",
    };
    table.lines().skip(1).any(|line| {
        let mut fields = line.split_whitespace();
        let (Some(_slot), Some(local), Some(_remote), Some(state)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return false;
        };
        let local_port = local
            .rsplit_once(':')
            .and_then(|(_, hex)| u16::from_str_radix(hex, 16).ok());
        local_port == Some(port) && state.eq_ignore_ascii_case(want_state)
    })
}

// --- HTTP ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpUrl {
    /// As written, for the Host header (`[::1]:8080`, `localhost`).
    pub authority: String,
    /// For connecting: no brackets.
    pub host: String,
    pub port: u16,
    /// Starts with `/`.
    pub path: String,
}

/// `http://host[:port][/path]`. No https: a lab's own servers speak plain
/// HTTP, and TLS would need a new crate.
pub fn parse_http_url(url: &str) -> Option<HttpUrl> {
    let rest = url.trim().strip_prefix("http://")?;
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) if rest[i..].starts_with('/') => (&rest[..i], rest[i..].to_string()),
        Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        let (host, tail) = after.split_once(']')?;
        let port = match tail {
            "" => 80,
            t => t.strip_prefix(':')?.parse().ok()?,
        };
        (host.to_string(), port)
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().ok()?),
            None => (authority.to_string(), 80),
        }
    };
    if host.is_empty() || port == 0 || path.chars().any(char::is_whitespace) {
        return None;
    }
    Some(HttpUrl {
        authority: authority.to_string(),
        host,
        port,
        path,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    /// `Name: value` lines, as sent.
    pub headers: Vec<String>,
    pub body: String,
}

/// One `GET` (HTTP/1.0, so the server closes when done), within `limit` from
/// first connect to last byte, reading at most 1 MiB. `None` if anything fails.
pub fn http_get(url: &str, limit: Duration) -> Option<HttpResponse> {
    http_get_max(url, limit, HTTP_MAX_BYTES)
}

/// `http_get` reading at most `max_bytes` of the response.
pub fn http_get_max(url: &str, limit: Duration, max_bytes: u64) -> Option<HttpResponse> {
    let url = parse_http_url(url)?;
    let deadline = Instant::now() + limit;
    let left = || deadline.checked_duration_since(Instant::now());

    let mut stream = None;
    for addr in (url.host.as_str(), url.port).to_socket_addrs().ok()? {
        if let Ok(s) = TcpStream::connect_timeout(&addr, left()?) {
            stream = Some(s);
            break;
        }
    }
    let mut stream = stream?;
    stream.set_write_timeout(left()).ok()?;
    let request = format!(
        "GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: supershell-guide\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        url.path, url.authority
    );
    stream.write_all(request.as_bytes()).ok()?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    while (raw.len() as u64) < max_bytes {
        stream.set_read_timeout(Some(left()?)).ok()?;
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    raw.truncate(max_bytes as usize);
    parse_http_response(&raw)
}

pub fn parse_http_response(raw: &[u8]) -> Option<HttpResponse> {
    let (head_len, sep_len) = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)))
        .unwrap_or((raw.len(), 0));
    let head = String::from_utf8_lossy(&raw[..head_len]);
    let mut lines = head.lines().map(|l| l.trim_end_matches('\r'));
    let status_line = lines.next()?;
    let mut parts = status_line.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    let status = parts.next()?.parse().ok()?;
    Some(HttpResponse {
        status,
        headers: lines.map(str::to_string).collect(),
        body: String::from_utf8_lossy(&raw[head_len + sep_len..]).into_owned(),
    })
}

/// The `HttpGet` condition: a response with `status` (default 200) whose body
/// matches `body_matches` and some header line matches `header_matches`.
pub fn http_check(
    url: &str,
    status: Option<u16>,
    body_matches: Option<&str>,
    header_matches: Option<&str>,
) -> bool {
    let Some(resp) = http_get(url, HTTP_TIMEOUT) else {
        return false;
    };
    let regex_ok = |pattern: Option<&str>, f: &dyn Fn(&Regex) -> bool| {
        pattern.is_none_or(|p| Regex::new(p).is_ok_and(|re| f(&re)))
    };
    resp.status == status.unwrap_or(200)
        && regex_ok(body_matches, &|re| re.is_match(&resp.body))
        && regex_ok(header_matches, &|re| {
            resp.headers.iter().any(|h| re.is_match(h))
        })
}

// --- Names ---

/// This machine's name.
pub fn hostname() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| {
            let out = Command::new("hostname")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        })?;
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// The `HostnameMatches` condition.
pub fn hostname_matches(pattern: &str) -> bool {
    match (hostname(), Regex::new(pattern)) {
        (Some(name), Ok(re)) => re.is_match(&name),
        _ => false,
    }
}

/// Where `HostResolves` must point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveTarget {
    /// Anywhere.
    Any,
    /// An address of this machine.
    This,
    Address(IpAddr),
}

/// `to:` in a course: missing, `self`, or an address. `None` if it is none
/// of these.
pub fn resolve_target(to: Option<&str>) -> Option<ResolveTarget> {
    match to.map(str::trim) {
        None => Some(ResolveTarget::Any),
        Some("self") => Some(ResolveTarget::This),
        Some(addr) => addr.parse().ok().map(ResolveTarget::Address),
    }
}

/// The `HostResolves` condition. `{hostname}` in `name` is this machine's name
/// (`{hostname}.local`).
pub fn host_resolves(name: &str, to: Option<&str>) -> bool {
    let Some(target) = resolve_target(to) else {
        return false;
    };
    let name = if name.contains("{hostname}") {
        let Some(h) = hostname() else { return false };
        name.replace("{hostname}", &h)
    } else {
        name.to_string()
    };
    let ips = resolve_ips(name.trim());
    match target {
        ResolveTarget::Any => !ips.is_empty(),
        ResolveTarget::This => ips.iter().any(|ip| is_local_address(*ip)),
        ResolveTarget::Address(want) => ips.contains(&want),
    }
}

/// The addresses `name` resolves to, as the system resolves them. `getent`
/// goes through the system's resolver plugins (`.local` names over mDNS, for
/// one), which a static binary can't load itself; without `getent` (a Mac),
/// Rust's own lookup.
fn resolve_ips(name: &str) -> Vec<IpAddr> {
    if name.is_empty() || name.starts_with('-') {
        return Vec::new();
    }
    let mut getent = Command::new("getent");
    getent.args(["ahosts", "--", name]);
    match run_with_output(getent, RESOLVE_TIMEOUT) {
        Ran::Finished(status, out) => {
            if status.success() {
                parse_getent_hosts(&out)
            } else {
                Vec::new() // 2: not found
            }
        }
        Ran::TimedOut => Vec::new(),
        Ran::NotStarted => (name, 0)
            .to_socket_addrs()
            .map(|addrs| addrs.map(|a| a.ip()).collect())
            .unwrap_or_default(),
    }
}

/// The addresses in `getent ahosts` output (`127.0.0.1  STREAM localhost`).
pub fn parse_getent_hosts(output: &str) -> Vec<IpAddr> {
    let mut ips = Vec::new();
    for ip in output
        .lines()
        .filter_map(|l| l.split_whitespace().next()?.parse::<IpAddr>().ok())
    {
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    ips
}

enum Ran {
    Finished(ExitStatus, String),
    TimedOut,
    /// Not installed, say.
    NotStarted,
}

/// Like `run_with_timeout`, keeping what the command prints (up to 64 KiB).
fn run_with_output(mut cmd: Command, limit: Duration) -> Ran {
    use std::os::unix::process::CommandExt;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let Ok(mut child) = cmd.spawn() else {
        return Ran::NotStarted;
    };
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(64 * 1024).read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    });
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Ran::Finished(status, reader.join().unwrap_or_default());
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = Command::new("kill")
                    .args(["-s", "KILL", "--", &format!("-{}", child.id())])
                    .stderr(Stdio::null())
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                return Ran::TimedOut;
            }
        }
    }
}

/// An address of this machine: loopback, or one we can bind to.
pub fn is_local_address(ip: IpAddr) -> bool {
    ip.is_loopback() || UdpSocket::bind((ip, 0)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn seconds_take_numbers_and_units() {
        let parse = |y: &str| serde_yml::from_str::<Seconds>(y).map(|s| s.0).ok();
        assert_eq!(parse("2"), Some(2.0));
        assert_eq!(parse("0.5"), Some(0.5));
        assert_eq!(parse("\"3s\""), Some(3.0));
        assert_eq!(parse("\"500ms\""), Some(0.5));
        assert_eq!(parse("\"soon\""), None);
        assert_eq!(Seconds(0.0).duration(), None);
        assert_eq!(Seconds(-1.0).duration(), None);
        assert_eq!(Seconds(1.5).duration(), Some(Duration::from_millis(1500)));
    }

    #[test]
    fn unit_names_never_look_like_options() {
        assert!(valid_unit("nginx"));
        assert!(valid_unit("nginx.service"));
        assert!(valid_unit("getty@tty1.service"));
        assert!(valid_unit("dev-disk-by\\x2duuid.device"));
        assert!(!valid_unit("--all"));
        assert!(!valid_unit(""));
        assert!(!valid_unit("nginx; reboot"));
        assert!(!service_active("--version"));
    }

    #[test]
    fn probe_checks_the_exit_status() {
        assert!(run_probe("true", 0, PROBE_TIMEOUT));
        assert!(!run_probe("false", 0, PROBE_TIMEOUT));
        assert!(run_probe("exit 3", 3, PROBE_TIMEOUT));
        assert!(
            !run_probe("read -r x", 0, PROBE_TIMEOUT),
            "no input to read"
        );
    }

    #[test]
    fn probe_runs_in_home() {
        let home = std::env::var("HOME").unwrap();
        assert!(run_probe(
            &format!("test \"$PWD\" = '{home}'"),
            0,
            PROBE_TIMEOUT
        ));
    }

    #[test]
    fn a_slow_probe_is_killed_with_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let flag = dir.path().join("late");
        let started = Instant::now();
        let script = format!("(sleep 1; touch '{}') & sleep 5", flag.display());
        assert!(!run_probe(&script, 0, Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!flag.exists(), "the background child was killed too");
    }

    const TCP_TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1 0 100 0 0 10 0
   1: 0100007F:0050 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 2 1 0 100 0 0 10 0
";

    #[test]
    fn reads_listening_ports_from_proc_net() {
        assert!(proc_net_listens(TCP_TABLE, 8080, Proto::Tcp));
        assert!(!proc_net_listens(TCP_TABLE, 80, Proto::Tcp), "established");
        assert!(!proc_net_listens(TCP_TABLE, 22, Proto::Tcp));
        let tcp6 =
            "  sl  local_address                         remote_address                        st
   0: 00000000000000000000000000000000:0016 00000000000000000000000000000000:0000 0A 0";
        assert!(proc_net_listens(tcp6, 22, Proto::Tcp));
        let udp = "  sl  local_address rem_address   st
  12: 00000000:0035 00000000:0000 07 0";
        assert!(proc_net_listens(udp, 53, Proto::Udp));
        assert!(!proc_net_listens(udp, 53, Proto::Tcp));
    }

    #[test]
    fn sees_a_real_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(port_listening(port, Proto::Tcp));
        drop(listener);
        // Not `port` again: a test running alongside may take it once freed.
        assert!(!port_listening(1, Proto::Tcp), "tcpmux: nobody runs it");
    }

    #[test]
    fn parses_http_urls() {
        let u = parse_http_url("http://localhost:8080/notes/a.txt").unwrap();
        assert_eq!(
            (u.host.as_str(), u.port, u.path.as_str()),
            ("localhost", 8080, "/notes/a.txt")
        );
        let u = parse_http_url("http://pi-07.local").unwrap();
        assert_eq!((u.port, u.path.as_str()), (80, "/"));
        let u = parse_http_url("http://[::1]:81?x=1").unwrap();
        assert_eq!(
            (
                u.host.as_str(),
                u.port,
                u.path.as_str(),
                u.authority.as_str()
            ),
            ("::1", 81, "/?x=1", "[::1]:81")
        );
        assert_eq!(parse_http_url("https://example.org/"), None);
        assert_eq!(parse_http_url("http://:80/"), None);
        assert_eq!(parse_http_url("http://h:0/"), None);
        assert_eq!(parse_http_url("http://user@h/"), None);
        assert_eq!(parse_http_url("http://h/a b"), None);
    }

    #[test]
    fn parses_http_responses() {
        let r = parse_http_response(
            b"HTTP/1.0 404 File not found\r\nServer: SimpleHTTP\r\nContent-Type: text/html\r\n\r\n<h1>nope</h1>",
        )
        .unwrap();
        assert_eq!(r.status, 404);
        assert_eq!(
            r.headers,
            vec!["Server: SimpleHTTP", "Content-Type: text/html"]
        );
        assert_eq!(r.body, "<h1>nope</h1>");
        assert_eq!(parse_http_response(b"SSH-2.0-OpenSSH\r\n"), None);
    }

    /// Answers one request with `response`, and returns what it was sent.
    fn one_shot_server(response: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let n = conn.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            conn.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (port, handle)
    }

    #[test]
    fn http_check_matches_status_body_and_headers() {
        let reply = "HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nhello from pi-07\n";
        let (port, server) = one_shot_server(reply);
        let url = format!("http://127.0.0.1:{port}/note.txt");
        assert!(http_check(
            &url,
            None,
            Some("hello from pi-\\d+"),
            Some("(?i)^content-type: text/plain")
        ));
        let request = server.join().unwrap();
        assert!(
            request.starts_with("GET /note.txt HTTP/1.0\r\n"),
            "{request}"
        );
        assert!(request.contains(&format!("Host: 127.0.0.1:{port}\r\n")));

        let (port, _server) = one_shot_server(reply);
        let url = format!("http://127.0.0.1:{port}/");
        assert!(!http_check(&url, Some(404), None, None), "wrong status");
    }

    #[test]
    fn http_check_fails_with_nobody_listening() {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(!http_check(
            &format!("http://127.0.0.1:{port}/"),
            None,
            None,
            None
        ));
    }

    #[test]
    fn http_get_gives_up_on_a_silent_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let started = Instant::now();
        let got = http_get(
            &format!("http://127.0.0.1:{port}/"),
            Duration::from_millis(300),
        );
        assert_eq!(got, None);
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(listener);
    }

    #[test]
    fn resolves_names() {
        assert!(host_resolves("localhost", None));
        assert!(host_resolves("localhost", Some("self")));
        assert!(host_resolves("127.0.0.1", Some("127.0.0.1")));
        assert!(!host_resolves("127.0.0.1", Some("192.0.2.1")));
        assert!(
            !host_resolves("192.0.2.1", Some("self")),
            "TEST-NET is not us"
        );
        assert!(!host_resolves("localhost", Some("elsewhere")));
        assert_eq!(resolve_target(Some("nope")), None);
    }

    #[test]
    fn reads_getent_output() {
        let out = "127.0.0.1       STREAM localhost\n127.0.0.1       DGRAM\n::1             RAW\n";
        assert_eq!(
            parse_getent_hosts(out),
            vec![
                "127.0.0.1".parse::<IpAddr>().unwrap(),
                "::1".parse().unwrap()
            ]
        );
        assert_eq!(parse_getent_hosts(""), Vec::<IpAddr>::new());
        assert!(resolve_ips("--help").is_empty(), "never an option");
    }

    #[test]
    fn knows_its_hostname() {
        let name = hostname().expect("this machine has a name");
        assert!(hostname_matches(&format!("^{}$", regex::escape(&name))));
        assert!(!hostname_matches("^$"));
    }
}
