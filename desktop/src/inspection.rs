use adblock::{lists::ParseOptions, request::Request, Engine};
use gtk::gio;
use hyper::{header, HeaderMap};
use rcgen::CertifiedKey;
use rustls::{pki_types::PrivatePkcs8KeyDer, ClientConfig, RootCertStore, ServerConfig};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::Arc,
};
use webkit2gtk::{WebContext, WebContextExt};

pub const HOSTS_FILE: &str = "https-inspection-hosts.txt";

pub fn parse_hosts(text: &str) -> io::Result<BTreeSet<String>> {
    let mut hosts = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let host = line
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if host.is_empty() {
            continue;
        }
        if host.len() > 253
            || host.split('.').any(|part| {
                part.is_empty()
                    || part.len() > 63
                    || part.starts_with('-')
                    || part.ends_with('-')
                    || !part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Enter an exact hostname on line {}", index + 1),
            ));
        }
        hosts.insert(host);
        if hosts.len() > 32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Enter up to 32 hostnames",
            ));
        }
    }
    Ok(hosts)
}

pub fn save_hosts(config: &Path, hosts: &BTreeSet<String>) -> io::Result<()> {
    fs::create_dir_all(config)?;
    let temporary = config.join(format!(".{HOSTS_FILE}.{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        for host in hosts {
            writeln!(file, "{host}")?;
        }
        file.sync_all()?;
        fs::rename(&temporary, config.join(HOSTS_FILE))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub struct Inspection {
    certificates: HashMap<String, (String, Arc<ServerConfig>)>,
    pub client: Arc<ClientConfig>,
    filter: Engine,
}

impl Inspection {
    pub fn new(
        hosts: &BTreeSet<String>,
        custom_rules: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let native = rustls_native_certs::load_native_certs();
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(native.certs);
        if roots.is_empty() {
            return Err("No upstream TLS trust roots available".into());
        }
        Self::with_roots(hosts, custom_rules, roots)
    }

    fn with_roots(
        hosts: &BTreeSet<String>,
        custom_rules: &str,
        roots: RootCertStore,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut certificates = HashMap::new();
        for host in hosts {
            let CertifiedKey { cert, signing_key } =
                rcgen::generate_simple_self_signed(vec![host.clone()])?;
            let config = ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
                )?;
            certificates.insert(host.clone(), (cert.pem(), Arc::new(config)));
        }
        let client = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let rules = crate::filter::BUNDLED_RULES
            .lines()
            .chain(custom_rules.lines());
        let filter = Engine::from_rules(rules, ParseOptions::default());
        Ok(Self {
            certificates,
            client: Arc::new(client),
            filter,
        })
    }

    pub fn server(&self, host: &str) -> Option<Arc<ServerConfig>> {
        self.certificates
            .get(&host.to_ascii_lowercase())
            .map(|(_, config)| config.clone())
    }

    pub fn install(&self, session: &WebContext) -> Result<(), gtk::glib::Error> {
        let certificates = self
            .certificates
            .iter()
            .map(|(host, (pem, _))| gio::TlsCertificate::from_pem(pem).map(|cert| (host, cert)))
            .collect::<Result<Vec<_>, _>>()?;
        for (host, cert) in certificates {
            session.allow_tls_certificate_for_host(&cert, host);
        }
        Ok(())
    }

    pub fn blocks(&self, url: &str, headers: &HeaderMap) -> bool {
        let destination = headers
            .get("sec-fetch-dest")
            .and_then(|value| value.to_str().ok());
        let kind = match destination {
            Some("document") => return false,
            Some("iframe" | "frame") => "sub_frame",
            Some("audio" | "video" | "track") => "media",
            Some("script" | "worker" | "sharedworker" | "serviceworker") => "script",
            Some("style") => "stylesheet",
            Some("font") => "font",
            Some("image") => "image",
            Some("empty") => "xhr",
            _ => "other",
        };
        let source = headers
            .get(header::REFERER)
            .and_then(|value| value.to_str().ok());
        // Without a referrer, party and source-domain rules cannot be evaluated reliably.
        source
            .and_then(|source| Request::new(url, source, kind).ok())
            .is_some_and(|request| self.filter.check_network_request(&request).matched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{Hosts, Proxy};
    use rustls::pki_types::ServerName;
    use std::{io::ErrorKind, sync::atomic::Ordering};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    #[test]
    fn verified_upstream_and_exact_host_filtering() {
        let allowed = parse_hosts("127.0.0.1\n").unwrap();
        assert!(parse_hosts("*.example.org").is_err());
        assert!(parse_hosts("https://example.org").is_err());
        assert!(parse_hosts("example.org:443").is_err());
        let CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
            )
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.der().clone()).unwrap();
        let inspection =
            Arc::new(Inspection::with_roots(&allowed, "/blocked.js$script", roots).unwrap());
        assert!(inspection.server("sub.127.0.0.1").is_none());
        let proxy = Proxy::start(Hosts::default(), Some(inspection.clone())).unwrap();
        let client = browser_client(&inspection);
        let untrusted =
            Arc::new(Inspection::with_roots(&allowed, "", RootCertStore::empty()).unwrap());
        let proxy_without_root = Proxy::start(Hosts::default(), Some(untrusted.clone())).unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authority = listener.local_addr().unwrap().to_string();
        let upstream = tokio::spawn(async move {
            let acceptor = TlsAcceptor::from(Arc::new(config));
            let (peer, _) = listener.accept().await.unwrap();
            let mut peer = acceptor.accept(peer).await.unwrap();
            let request = read_headers(&mut peer).await;
            assert!(request.starts_with("GET /clip HTTP/1.1\r\n"), "{request}");
            assert!(request.contains("range: bytes=1-3"), "{request}");
            peer.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 1-3/7\r\nConnection: close\r\n\r\nabc").await.unwrap();
            peer.shutdown().await.unwrap();
            // The next upstream connection must fail certificate verification before HTTP.
            let (peer, _) = listener.accept().await.unwrap();
            assert!(acceptor.accept(peer).await.is_err());
        });
        let response = request(&proxy, &client, &authority, "bad.example", "/clip").await;
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        let response = request(&proxy, &client, &authority, &authority, "/blocked.js").await;
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
        assert_eq!(proxy.blocked.load(Ordering::Relaxed), 1);
        let response = request(&proxy, &client, &authority, &authority, "/clip").await;
        assert!(response.starts_with("HTTP/1.1 206"), "{response}");
        assert!(response.contains("content-length: 3\r\n"), "{response}");
        assert!(response.ends_with("\r\n\r\nabc"), "{response}");

        let response = request(&proxy_without_root, &browser_client(&untrusted), &authority, &authority, "/clip").await;
        assert!(response.starts_with("HTTP/1.1 502"), "{response}");
        tokio::time::timeout(std::time::Duration::from_secs(5), upstream).await.unwrap().unwrap();
        });
    }

    fn browser_client(inspection: &Inspection) -> Arc<ClientConfig> {
        let mut roots = RootCertStore::empty();
        let mut pem = inspection.certificates["127.0.0.1"].0.as_bytes();
        roots
            .add(rustls::pki_types::pem::PemObject::from_pem_reader(&mut pem).unwrap())
            .unwrap();
        Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    async fn read_headers(peer: &mut (impl AsyncReadExt + Unpin)) -> String {
        let mut response = Vec::new();
        while !response.ends_with(b"\r\n\r\n") {
            assert!(response.len() < 16_384);
            response.push(peer.read_u8().await.unwrap());
        }
        String::from_utf8(response).unwrap()
    }

    async fn request(
        proxy: &Proxy,
        client: &Arc<ClientConfig>,
        authority: &str,
        host: &str,
        path: &str,
    ) -> String {
        let mut tunnel = TcpStream::connect(proxy.address).await.unwrap();
        tunnel
            .write_all(
                format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes(),
            )
            .await
            .unwrap();
        assert!(read_headers(&mut tunnel).await.starts_with("HTTP/1.1 200"));
        let mut peer = TlsConnector::from(client.clone())
            .connect(ServerName::try_from("127.0.0.1").unwrap(), tunnel)
            .await
            .unwrap();
        peer.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=1-3\r\nSec-Fetch-Dest: script\r\nReferer: https://{authority}/\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = Vec::new();
        if let Err(error) = peer.read_to_end(&mut response).await {
            assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        }
        String::from_utf8(response).unwrap()
    }
}
