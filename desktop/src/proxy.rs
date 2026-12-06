use crate::inspection::Inspection;
use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Empty};
use hyper::{
    body::{Bytes, Incoming},
    header::{self, HeaderMap, HeaderName},
    http::uri::Authority,
    Method, Request, Response, StatusCode, Uri,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    collections::HashSet,
    convert::Infallible,
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    runtime::Runtime,
    sync::{Mutex, Semaphore},
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};

type Body = UnsyncBoxBody<Bytes, hyper::Error>;

#[derive(Default)]
pub struct Hosts {
    block: HashSet<String>,
    allow: HashSet<String>,
}

impl Hosts {
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut rules = Self::default();
        for (n, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let host = line
                .trim_start_matches("@@")
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if host.len() > 253
                || host.split('.').any(|s| {
                    s.is_empty()
                        || s.len() > 63
                        || s.starts_with('-')
                        || s.ends_with('-')
                        || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid host on line {}", n + 1),
                ));
            }
            if line.starts_with("@@") {
                rules.allow.insert(host);
            } else {
                rules.block.insert(host);
            }
        }
        Ok(rules)
    }
    pub fn extend(&mut self, other: Self) {
        self.block.extend(other.block);
        self.allow.extend(other.allow);
    }

    pub fn rule_count(&self) -> usize {
        self.block.len() + self.allow.len()
    }

    pub fn blocks(&self, host: &str) -> bool {
        let normalized = host.trim_end_matches('.').to_ascii_lowercase();
        let mut domain = normalized.as_str();
        let mut blocked = false;
        loop {
            if self.allow.contains(domain) {
                return false;
            }
            blocked |= self.block.contains(domain);
            match domain.split_once('.') {
                Some((_, suffix)) => domain = suffix,
                None => return blocked,
            }
        }
    }
}

fn host_header(authority: &Authority, default_port: u16) -> String {
    match authority.port_u16() {
        Some(port) if port != default_port => format!("{}:{port}", authority.host()),
        _ => authority.host().to_owned(),
    }
}

type UpstreamSender = Arc<Mutex<Option<hyper::client::conn::http1::SendRequest<Incoming>>>>;

fn empty(code: StatusCode) -> Response<Body> {
    Response::builder()
        .status(code)
        .body(Empty::new().map_err(|never| match never {}).boxed_unsync())
        .unwrap()
}

fn strip_hop_headers(headers: &mut HeaderMap) {
    let names: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    for h in names {
        headers.remove(h);
    }
    for h in [
        "connection",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "keep-alive",
        "upgrade",
    ] {
        headers.remove(h);
    }
}

async fn forward(
    mut req: Request<Incoming>,
    rules: Arc<Hosts>,
    blocked: Arc<AtomicUsize>,
    slot: Arc<tokio::sync::OwnedSemaphorePermit>,
    inspection: Option<Arc<Inspection>>,
) -> Response<Body> {
    let connect = req.method() == Method::CONNECT;
    let Some(authority) = req.uri().authority().cloned() else {
        return empty(StatusCode::BAD_REQUEST);
    };
    if authority.as_str().contains('@')
        || (!connect && req.uri().scheme_str() != Some("http"))
        || (connect && authority.port_u16().is_none())
    {
        return empty(StatusCode::BAD_REQUEST);
    }
    if rules.blocks(authority.host()) {
        blocked.fetch_add(1, Ordering::Relaxed);
        return empty(StatusCode::FORBIDDEN);
    }
    if let Some((inspection, config)) = inspection.and_then(|inspection| {
        if !connect {
            return None;
        }
        inspection
            .server(authority.host())
            .map(|config| (inspection, config))
    }) {
        let upgrade = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            let _slot = slot;
            let Ok(peer) = upgrade.await else { return };
            let tls = TlsAcceptor::from(config).accept(TokioIo::new(peer));
            let Ok(Ok(tls)) = timeout(Duration::from_secs(15), tls).await else {
                return;
            };
            let upstream: UpstreamSender = Arc::new(Mutex::new(None));
            let service = hyper::service::service_fn(move |req| {
                let authority = authority.clone();
                let inspection = inspection.clone();
                let blocked = blocked.clone();
                let upstream = upstream.clone();
                async move {
                    Ok::<_, Infallible>(
                        forward_inspected(req, &authority, &inspection, &blocked, &upstream).await,
                    )
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(15))
                .serve_connection(TokioIo::new(tls), service)
                .await;
        });
        return empty(StatusCode::OK);
    }
    let upstream = dial(&authority).await;
    let Ok(socket) = upstream else {
        return empty(StatusCode::BAD_GATEWAY);
    };
    if connect {
        let upgrade = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            let _slot = slot;
            if let Ok(peer) = upgrade.await {
                let mut peer = TokioIo::new(peer);
                let mut socket = socket;
                let _ = tokio::io::copy_bidirectional(&mut peer, &mut socket).await;
            }
        });
        return empty(StatusCode::OK);
    }
    send_upstream(req, &authority, 80, socket).await
}

async fn forward_inspected(
    mut req: Request<Incoming>,
    authority: &Authority,
    inspection: &Inspection,
    blocked: &AtomicUsize,
    upstream: &UpstreamSender,
) -> Response<Body> {
    let mut hosts = req.headers().get_all(header::HOST).iter();
    let host = hosts
        .next()
        .and_then(|value| Authority::try_from(value.as_bytes()).ok());
    let allowed_host = host.is_some_and(|host| {
        !host.as_str().contains('@')
            && host.host().eq_ignore_ascii_case(authority.host())
            && host.port_u16().unwrap_or(443) == authority.port_u16().unwrap_or(443)
    });
    if !allowed_host
        || hosts.next().is_some()
        || req.method() == Method::CONNECT
        || req.uri().authority().is_some()
        || !req.uri().path().starts_with('/')
    {
        return empty(StatusCode::BAD_REQUEST);
    }
    if req.headers().contains_key(header::UPGRADE) {
        return empty(StatusCode::NOT_IMPLEMENTED);
    }
    if inspection.blocks(&format!("https://{authority}{}", req.uri()), req.headers()) {
        blocked.fetch_add(1, Ordering::Relaxed);
        return empty(StatusCode::FORBIDDEN);
    }
    let mut guard = upstream.lock().await;
    let mut reusable = None;
    if let Some(mut existing) = guard.take() {
        if existing.ready().await.is_ok() {
            reusable = Some(existing);
        }
    }
    let mut sender = match reusable {
        Some(existing) => existing,
        None => {
            let Ok(name) = rustls::pki_types::ServerName::try_from(authority.host().to_owned())
            else {
                return empty(StatusCode::BAD_REQUEST);
            };
            let Ok(socket) = dial(authority).await else {
                return empty(StatusCode::BAD_GATEWAY);
            };
            let tls = TlsConnector::from(inspection.client.clone()).connect(name, socket);
            let Ok(Ok(socket)) = timeout(Duration::from_secs(15), tls).await else {
                return empty(StatusCode::BAD_GATEWAY);
            };
            let Ok((sender, connection)) =
                hyper::client::conn::http1::handshake(TokioIo::new(socket)).await
            else {
                return empty(StatusCode::BAD_GATEWAY);
            };
            tokio::spawn(connection);
            sender
        }
    };
    prepare_upstream_request(&mut req, authority, 443);
    let response = match timeout(Duration::from_secs(60), sender.send_request(req)).await {
        Ok(Ok(mut res)) => {
            strip_hop_headers(res.headers_mut());
            *guard = Some(sender);
            res.map(|b| b.boxed_unsync())
        }
        Ok(Err(_)) => empty(StatusCode::BAD_GATEWAY),
        Err(_) => empty(StatusCode::GATEWAY_TIMEOUT),
    };
    response
}

fn prepare_upstream_request(req: &mut Request<Incoming>, authority: &Authority, default_port: u16) {
    strip_hop_headers(req.headers_mut());
    if let Ok(value) = host_header(authority, default_port).parse() {
        req.headers_mut().insert(header::HOST, value);
    }
    *req.uri_mut() = Uri::from(
        req.uri()
            .path_and_query()
            .cloned()
            .unwrap_or_else(|| "/".parse().unwrap()),
    );
}

async fn send_upstream(
    mut req: Request<Incoming>,
    authority: &Authority,
    default_port: u16,
    socket: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
) -> Response<Body> {
    let Ok((mut sender, connection)) =
        hyper::client::conn::http1::handshake(TokioIo::new(socket)).await
    else {
        return empty(StatusCode::BAD_GATEWAY);
    };
    tokio::spawn(connection);
    prepare_upstream_request(&mut req, authority, default_port);
    // send_request resolves when the response headers arrive. Stream the body
    // separately so this deadline does not limit playback duration.
    match timeout(Duration::from_secs(60), sender.send_request(req)).await {
        Ok(Ok(mut res)) => {
            strip_hop_headers(res.headers_mut());
            res.map(|b| b.boxed_unsync())
        }
        Ok(Err(_)) => empty(StatusCode::BAD_GATEWAY),
        Err(_) => empty(StatusCode::GATEWAY_TIMEOUT),
    }
}

async fn dial(authority: &Authority) -> io::Result<TcpStream> {
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']');
    timeout(
        Duration::from_secs(15),
        TcpStream::connect((host, authority.port_u16().unwrap_or(80))),
    )
    .await?
}

pub struct Proxy {
    pub address: SocketAddr,
    pub blocked: Arc<AtomicUsize>,
    pub host_rules: usize,
    pub inspection: Option<Arc<Inspection>>,
    _runtime: Runtime,
}
impl Proxy {
    pub fn start(hosts: Hosts, inspection: Option<Arc<Inspection>>) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let listener = runtime.block_on(TcpListener::bind(("127.0.0.1", 0)))?;
        let address = listener.local_addr()?;
        let host_rules = hosts.rule_count();
        let hosts = Arc::new(hosts);
        let blocked = Arc::new(AtomicUsize::new(0));
        let count = blocked.clone();
        let active_inspection = inspection.clone();
        runtime.spawn(async move {
            let slots = Arc::new(Semaphore::new(192));
            while let Ok((socket, _)) = listener.accept().await {
                let Ok(permit) = slots.clone().acquire_owned().await else {
                    break;
                };
                let hosts = hosts.clone();
                let count = count.clone();
                let inspection = active_inspection.clone();
                tokio::spawn(async move {
                    let permit = Arc::new(permit);
                    let service = hyper::service::service_fn(move |r| {
                        let future = forward(
                            r,
                            hosts.clone(),
                            count.clone(),
                            permit.clone(),
                            inspection.clone(),
                        );
                        async move { Ok::<_, Infallible>(future.await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(15))
                        .serve_connection(TokioIo::new(socket), service)
                        .with_upgrades()
                        .await;
                });
            }
        });
        Ok(Self {
            address,
            blocked,
            host_rules,
            inspection,
            _runtime: runtime,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn domain_boundaries_and_exceptions() {
        let hosts = Hosts::parse("ads.test\n@@video.ads.test").unwrap();
        assert!(hosts.blocks("a.ADS.test."));
        assert!(!hosts.blocks("badads.test"));
        assert!(!hosts.blocks("cdn.video.ads.test"));
        assert!(Hosts::parse("https://invalid.test").is_err());
        assert_eq!(hosts.rule_count(), 2);
    }

    #[test]
    fn host_header_omits_default_port() {
        let https_default: Authority = "example.org:443".parse().unwrap();
        let https_custom: Authority = "example.org:8443".parse().unwrap();
        let http_default: Authority = "example.org:80".parse().unwrap();
        assert_eq!(host_header(&https_default, 443), "example.org");
        assert_eq!(host_header(&https_custom, 443), "example.org:8443");
        assert_eq!(host_header(&http_default, 80), "example.org");
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        thread,
        time::Instant,
    };

    #[test]
    fn rejects_before_connect_and_tunnels_allowed_bytes() {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        upstream.set_nonblocking(true).unwrap();
        let port = upstream.local_addr().unwrap().port();
        let proxy = Proxy::start(Hosts::parse("127.0.0.1").unwrap(), None).unwrap();
        for request in [
            format!("CONNECT 127.0.0.1:{port} HTTP/1.1"),
            format!("GET http://127.0.0.1:{port}/pixel HTTP/1.1"),
        ] {
            let mut peer = TcpStream::connect(proxy.address).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let t = Instant::now();
            write!(peer, "{request}\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
            let mut status = String::new();
            BufReader::new(peer).read_line(&mut status).unwrap();
            assert!(status.contains("403"), "{status}");
            assert!(
                t.elapsed() < Duration::from_millis(50),
                "block took {:?}",
                t.elapsed()
            );
        }
        assert_eq!(
            upstream.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        upstream.set_nonblocking(false).unwrap();
        let worker = thread::spawn(move || {
            let (mut socket, _) = upstream.accept().unwrap();
            let mut data = [0; 4];
            socket.read_exact(&mut data).unwrap();
            socket.write_all(&data).unwrap();
        });
        let mut peer = TcpStream::connect(proxy.address).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(
            peer,
            "CONNECT localhost:{port} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
        )
        .unwrap();
        let mut reader = BufReader::new(peer);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("200"));
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert!(!line.is_empty());
            if line == "\r\n" {
                break;
            }
        }
        reader.get_mut().write_all(b"ping").unwrap();
        let mut echo = [0; 4];
        reader.read_exact(&mut echo).unwrap();
        assert_eq!(&echo, b"ping");
        worker.join().unwrap();
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        thread,
    };

    #[test]
    fn forwards_http_body_and_removes_proxy_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "POST /media?q=one HTTP/1.1\r\n");
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                assert!(!line.is_empty());
                if line == "\r\n" {
                    break;
                }
                assert!(!line.to_lowercase().starts_with("proxy-authorization:"));
            }
            let mut body = [0; 4];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(&body, b"test");
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });
        let proxy = Proxy::start(Hosts::default(), None).unwrap();
        let mut peer = TcpStream::connect(proxy.address).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(peer,"POST http://{addr}/media?q=one HTTP/1.1\r\nHost: {addr}\r\nProxy-Authorization: test\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntest").unwrap();
        let mut result = String::new();
        peer.read_to_string(&mut result).unwrap();
        assert!(result.starts_with("HTTP/1.1 200") && result.ends_with("ok"));
        worker.join().unwrap();
    }
}
