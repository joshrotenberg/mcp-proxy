//! Outbound HTTP for guests.
//!
//! wasmtime-wasi-http's `default_send_request` connects by host name, so it
//! resolves the name itself. Checking the address beforehand would leave a
//! window in which the name can resolve differently (DNS rebinding). This
//! module resolves once, lets the caller vet the addresses, and connects to
//! one of those exact addresses. TLS still verifies the certificate against
//! the host name.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use http::uri::Scheme;
use http::{Request, Response, Uri};
use http_body_util::BodyExt;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use wasmtime_wasi_http::io::TokioIo;
use wasmtime_wasi_http::{Error, RequestOptions, WasiBody};

pub(crate) type ErrorFuture = Box<dyn Future<Output = Result<(), Error>> + Send>;

/// A response over the size cap, as first detected.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Oversize {
    /// The `Content-Length` header declared this many bytes.
    Declared(u64),
    /// The body passed the cap after this many bytes.
    Streamed(u64),
}

/// Called at most once, when a response goes over the cap.
pub(crate) type OnOversize = Box<dyn FnOnce(Oversize) + Send>;

/// Default for every timeout the request options leave unset. Matches
/// wasmtime-wasi-http's default.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

/// Whether `ip` is a globally routable unicast address: not loopback,
/// private, link-local, shared (CGNAT), documentation, benchmarking,
/// multicast, reserved or unspecified. IPv6 forms that embed an IPv4
/// address (mapped, NAT64, 6to4) are judged by the embedded address.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let s = v6.segments();
            let embedded = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_public_v4(embedded(s[6], s[7]));
            }
            if s[0] == 0x2002 {
                return is_public_v4(embedded(s[1], s[2]));
            }
            !(s[..6] == [0; 6] // ::/96: unspecified, loopback, IPv4-compatible
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link-local
                || (s[0] & 0xffc0) == 0xfec0 // site-local (deprecated)
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] == 0x0100 && s[1..4] == [0, 0, 0])) // discard-only
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 168)
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224)
}

/// The request's host, without IPv6 brackets, and port.
pub(crate) fn host_port(uri: &Uri) -> Result<(String, u16), Error> {
    let host = uri.host().ok_or(Error::HttpRequestUriInvalid)?;
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme() == Some(&Scheme::HTTPS) {
            443
        } else {
            80
        });
    Ok((host, port))
}

/// Every address `host` resolves to. An IP literal is returned as is.
pub(crate) async fn resolve(
    host: &str,
    port: u16,
    options: &RequestOptions,
) -> Result<Vec<SocketAddr>, Error> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let timeout = options.connect_timeout.unwrap_or(DEFAULT_TIMEOUT);
    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(timeout, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| Error::DnsTimeout)?
            .map_err(|_| Error::DnsError {
                rcode: None,
                info_code: None,
            })?
            .collect();
    if addrs.is_empty() {
        return Err(Error::DestinationNotFound);
    }
    Ok(addrs)
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Stream for T {}

static TLS: LazyLock<Arc<rustls::ClientConfig>> = LazyLock::new(|| {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.into(),
    };
    // Name the provider: other dependencies enable rustls's aws-lc-rs feature,
    // and with two providers compiled in rustls panics rather than pick one.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
});

async fn connect_any(addrs: &[SocketAddr]) -> Result<TcpStream, Error> {
    let mut last = None;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    Err(last.map_or(Error::DestinationNotFound, Error::Connect))
}

/// Send `request` over a connection to one of `addrs`, which the caller has
/// already vetted. Never resolves the host name again.
pub(crate) async fn send(
    mut request: Request<WasiBody>,
    addrs: Vec<SocketAddr>,
    options: RequestOptions,
    max_body: u64,
    on_oversize: OnOversize,
) -> Result<(Response<WasiBody>, ErrorFuture), Error> {
    let tls = request.uri().scheme() == Some(&Scheme::HTTPS);
    let (host, _) = host_port(request.uri())?;
    let connect_timeout = options.connect_timeout.unwrap_or(DEFAULT_TIMEOUT);
    let first_byte = options.first_byte_timeout.unwrap_or(DEFAULT_TIMEOUT);
    let between_bytes = options
        .between_bytes_timeout
        .unwrap_or(DEFAULT_TIMEOUT)
        .max(Duration::from_nanos(1));

    // Covers the TCP connect, the TLS handshake and the HTTP handshake.
    let connect = async {
        let tcp = connect_any(&addrs).await?;
        let stream: Box<dyn Stream> = if tls {
            let name = match host.parse::<IpAddr>() {
                Ok(ip) => ServerName::from(ip),
                Err(_) => {
                    ServerName::try_from(host.clone()).map_err(|_| Error::HttpRequestUriInvalid)?
                }
            };
            let connector = tokio_rustls::TlsConnector::from(TLS.clone());
            Box::new(connector.connect(name, tcp).await.map_err(Error::Tls)?)
        } else {
            Box::new(tcp)
        };
        hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(Error::from)
    };
    let (mut sender, conn) = tokio::time::timeout(connect_timeout, connect)
        .await
        .map_err(|_| Error::ConnectionTimeout)??;
    let conn = tokio::spawn(conn);

    // The request carries the scheme and authority; on the wire only the
    // path goes in the request line (the Host header is already set).
    let path = request
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_string();
    *request.uri_mut() = Uri::builder()
        .path_and_query(path)
        .build()
        .map_err(|_| Error::HttpRequestUriInvalid)?;

    let response = tokio::time::timeout(first_byte, sender.send_request(request))
        .await
        .map_err(|_| Error::ConnectionReadTimeout)?
        .map_err(Error::from)?;
    // Refuse a declared oversize body before the guest sees the response.
    // Dropping the response closes the connection.
    let declared = response
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if let Some(declared) = declared.filter(|&n| n > max_body) {
        on_oversize(Oversize::Declared(declared));
        return Err(Error::HttpResponseBodySize(Some(declared)));
    }
    let response = response.map(|incoming| {
        let mut timer = tokio::time::interval(between_bytes);
        timer.reset();
        TimedBody {
            incoming,
            timer,
            received: 0,
            max_body,
            on_oversize: Some(on_oversize),
            failed: false,
        }
        .boxed_unsync()
    });
    let io: ErrorFuture = Box::new(async move {
        match conn.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) if e.is_timeout() => Err(Error::HttpResponseTimeout),
            Ok(Err(e)) => Err(e.into()),
            Err(e) => Err(Error::InternalError(Some(format!("connection task: {e}")))),
        }
    });
    Ok((response, io))
}

/// A response body that fails if no frame arrives within the
/// between-bytes timeout, or once more than `max_body` bytes arrive (a
/// chunked body, or one whose length was not declared).
struct TimedBody {
    incoming: hyper::body::Incoming,
    timer: tokio::time::Interval,
    received: u64,
    max_body: u64,
    on_oversize: Option<OnOversize>,
    failed: bool,
}

impl http_body::Body for TimedBody {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Error>>> {
        if self.failed {
            return Poll::Ready(None);
        }
        match Pin::new(&mut self.incoming).poll_frame(cx) {
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Ready(Some(Err(e))) if e.is_timeout() => {
                Poll::Ready(Some(Err(Error::HttpResponseTimeout)))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e.into()))),
            Poll::Ready(Some(Ok(frame))) => {
                self.timer.reset();
                if let Some(data) = frame.data_ref() {
                    self.received += data.len() as u64;
                    if self.received > self.max_body {
                        self.failed = true;
                        let received = self.received;
                        if let Some(report) = self.on_oversize.take() {
                            report(Oversize::Streamed(received));
                        }
                        return Poll::Ready(Some(Err(Error::HttpResponseBodySize(Some(received)))));
                    }
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Pending => {
                ready!(self.timer.poll_tick(cx));
                Poll::Ready(Some(Err(Error::ConnectionReadTimeout)))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.incoming.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.incoming.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With every feature on, two rustls providers are compiled in, and
    /// building this config without naming one panics.
    #[test]
    fn tls_config_builds() {
        LazyLock::force(&TLS);
    }

    fn public(s: &str) -> bool {
        is_public(s.parse().unwrap())
    }

    #[test]
    fn non_public_addresses() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.8",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "2002:a9fe:a9fe::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "100::1",
        ] {
            assert!(!public(ip), "{ip} should not be public");
        }
    }

    #[test]
    fn public_addresses() {
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "198.20.0.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ] {
            assert!(public(ip), "{ip} should be public");
        }
    }
}
