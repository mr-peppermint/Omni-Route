use crate::core::errors::OmniRouteError;
use crate::network::connector::LinkConnector;
use bytes::Bytes;
use http_body_util::Empty;
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper::{Request, Response, Uri};
use hyper_util::rt::TokioIo;
use std::sync::{Arc, Once};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;

/// `rustls` 0.23 richiede un `CryptoProvider` di processo. Con una sola
/// feature di crypto abilitata (qui `aws-lc-rs`, default della crate)
/// basterebbe la scelta implicita, ma installarlo esplicitamente una sola
/// volta rende il comportamento deterministico anche se in futuro si
/// abilitasse anche `ring`.
fn ensure_crypto_provider() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

fn tls_connector() -> Result<TlsConnector, OmniRouteError> {
    let mut root_store = rustls::RootCertStore::empty();
    let certs = rustls_native_certs::load_native_certs().map_err(OmniRouteError::from)?;
    for cert in certs {
        root_store
            .add(cert)
            .map_err(|e| OmniRouteError::Http(format!("certificato radice non valido: {e}")))?;
    }
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Apre una connessione nuova (nessun pooling: il pooling per-link arriva
/// con lo scheduler multi-link in Milestone 4, §4.2) e invia una singola
/// richiesta HTTP/1.1, restituendo la risposta con il body ancora da
/// consumare (streaming).
pub async fn send_once(
    uri: &Uri,
    req: Request<Empty<Bytes>>,
) -> Result<Response<Incoming>, OmniRouteError> {
    ensure_crypto_provider();

    let (host, port, is_https) = host_port_https(uri)?;

    let tcp = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| OmniRouteError::Transport(format!("timeout di connessione a {host}:{port}")))?
    .map_err(|e| OmniRouteError::Transport(format!("connessione fallita a {host}:{port}: {e}")))?;

    send_over_tcp(tcp, &host, is_https, req).await
}

/// Estrae host, porta (con default 80/443) e flag HTTPS da un `Uri`.
/// Condiviso tra `send_once` e i chiamanti che si connettono da soli
/// (`network::connector`, Milestone 4) per non duplicare la logica di
/// default-port.
pub fn host_port_https(uri: &Uri) -> Result<(String, u16, bool), OmniRouteError> {
    let host = uri
        .host()
        .ok_or_else(|| OmniRouteError::Http(format!("URL senza host: {uri}")))?
        .to_string();
    let is_https = uri.scheme_str() == Some("https");
    let port = uri.port_u16().unwrap_or(if is_https { 443 } else { 80 });
    Ok((host, port, is_https))
}

/// Like `send_once`, but on an already-connected `TcpStream`. Used by the
/// multi-link worker (Milestone 4), which connects through
/// `network::connector` (a socket bound to the link with `IP_UNICAST_IF`)
/// instead of using the default route as `send_once` does.
pub async fn send_over_tcp(
    tcp: TcpStream,
    host: &str,
    is_https: bool,
    req: Request<Empty<Bytes>>,
) -> Result<Response<Incoming>, OmniRouteError> {
    ensure_crypto_provider();
    tcp.set_nodelay(true).ok();

    if is_https {
        let connector = tls_connector()?;
        let server_name = ServerName::try_from(host.to_string())
            .map_err(|_| OmniRouteError::Http(format!("hostname TLS non valido: {host}")))?
            .to_owned();
        let tls_stream = connector
            .connect(server_name, tcp)
            .await
            .map_err(|e| OmniRouteError::Transport(format!("handshake TLS fallito con {host}: {e}")))?;
        send_over(TokioIo::new(tls_stream), req).await
    } else {
        send_over(TokioIo::new(tcp), req).await
    }
}

async fn send_over<S>(
    io: TokioIo<S>,
    req: Request<Empty<Bytes>>,
) -> Result<Response<Incoming>, OmniRouteError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = http1::handshake(io)
        .await
        .map_err(|e| OmniRouteError::Transport(format!("handshake HTTP fallito: {e}")))?;

    tokio::spawn(async move {
        let _ = conn.await;
    });

    sender
        .send_request(req)
        .await
        .map_err(|e| OmniRouteError::Transport(format!("richiesta HTTP fallita: {e}")))
}

/// Costruisce una richiesta con body vuoto e `Host` impostato esplicitamente
/// (obbligatorio in HTTP/1.1, `hyper::client::conn` non lo aggiunge da solo).
pub fn empty_request(
    method: hyper::Method,
    uri: &Uri,
) -> Result<hyper::http::request::Builder, OmniRouteError> {
    let authority = uri
        .authority()
        .ok_or_else(|| OmniRouteError::Http(format!("URL senza authority: {uri}")))?
        .as_str()
        .to_string();
    Ok(Request::builder()
        .method(method)
        .uri(uri.clone())
        .header(hyper::header::HOST, authority))
}

pub fn empty_body() -> Empty<Bytes> {
    Empty::new()
}

/// Retry `send_once` up to three times, but only for
/// `OmniRouteError::Transport` (connection, handshake, or send failures,
/// which are transient by nature — §4.7 of the spec: "Timeout / connection
/// reset → requeue segment"). Never retry `OmniRouteError::Http`, which
/// indicates a protocol decision (unexpected status or mismatched ETag) and
/// should not be retried blindly. Each attempt rebuilds the request:
/// `Request` is not cloneable, and a failed attempt consumes its body.
pub async fn send_once_with_retry(
    uri: &Uri,
    build_req: impl Fn() -> Result<Request<Empty<Bytes>>, OmniRouteError>,
) -> Result<Response<Incoming>, OmniRouteError> {
    const MAX_ATTEMPTS: u32 = 3;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let req = build_req()?;
        match send_once(uri, req).await {
            Ok(resp) => return Ok(resp),
            Err(OmniRouteError::Transport(_)) if attempt < MAX_ATTEMPTS => {
                tokio::time::sleep(full_jitter_backoff(attempt - 1)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Exponential backoff with *full jitter* (§4.7 of the spec):
/// `delay = random(0, min(60s, 0.5s × 2^n))`. Jitter prevents all workers
/// from retrying in sync after a shared network event (for example, a link
/// that drops and reconnects). `n` is the zero-based index of the failed attempt.
fn full_jitter_backoff(n: u32) -> std::time::Duration {
    const CAP_MS: u64 = 60_000;
    const BASE_MS: u64 = 500;
    let max_delay_ms = BASE_MS.saturating_mul(1u64 << n.min(20)).min(CAP_MS);
    let jitter_seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let delay_ms = jitter_seed % (max_delay_ms + 1);
    std::time::Duration::from_millis(delay_ms)
}

/// Come `send_once_with_retry`, ma la connessione passa da un
/// `LinkConnector` (Milestone 4, worker multi-link) invece che dalla route
/// di default: stessa politica di retry, solo su `OmniRouteError::Transport`.
pub async fn send_via_connector_with_retry(
    connector: &LinkConnector,
    uri: &Uri,
    build_req: impl Fn() -> Result<Request<Empty<Bytes>>, OmniRouteError>,
) -> Result<Response<Incoming>, OmniRouteError> {
    const MAX_ATTEMPTS: u32 = 3;
    let (host, port, is_https) = host_port_https(uri)?;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let req = build_req()?;
        let attempt_result: Result<Response<Incoming>, OmniRouteError> = async {
            let tcp = connector.connect(&host, port).await?;
            send_over_tcp(tcp, &host, is_https, req).await
        }
        .await;
        match attempt_result {
            Ok(resp) => return Ok(resp),
            Err(OmniRouteError::Transport(_)) if attempt < MAX_ATTEMPTS => {
                tokio::time::sleep(full_jitter_backoff(attempt - 1)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::test_server;
    use hyper::Method;

    #[tokio::test]
    async fn sends_get_and_reads_status_and_body_over_plain_http() {
        let server = test_server::spawn(test_server::Scenario::PlainOk(b"hello omni-route".to_vec())).await;
        let uri: Uri = format!("http://127.0.0.1:{}/file", server.port).parse().unwrap();

        let req = empty_request(Method::GET, &uri)
            .unwrap()
            .body(empty_body())
            .unwrap();
        let resp = send_once(&uri, req).await.unwrap();

        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let body = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(&body[..], b"hello omni-route");

        server.stop();
    }

    #[tokio::test]
    async fn connect_failure_is_transport_error_not_http() {
        // Bind to get an available port, then close it immediately: nothing
        // is listening on that port, so `connect()` fails (ECONNREFUSED).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let uri: Uri = format!("http://127.0.0.1:{port}/x").parse().unwrap();
        let req = empty_request(Method::GET, &uri)
            .unwrap()
            .body(empty_body())
            .unwrap();
        let err = send_once(&uri, req).await.unwrap_err();

        assert!(
            matches!(err, OmniRouteError::Transport(_)),
            "atteso OmniRouteError::Transport, ottenuto {err:?}"
        );
    }

    #[test]
    fn full_jitter_backoff_never_exceeds_the_exponential_cap() {
        for n in 0..8 {
            let expected_cap_ms = (500u64 * (1u64 << n)).min(60_000);
            for _ in 0..20 {
                let delay = full_jitter_backoff(n);
                assert!(
                    delay.as_millis() as u64 <= expected_cap_ms,
                    "n={n}: delay {delay:?} supera il cap atteso {expected_cap_ms}ms"
                );
            }
        }
    }

    #[test]
    fn full_jitter_backoff_saturates_at_60_seconds_for_large_n() {
        for _ in 0..20 {
            assert!(full_jitter_backoff(30).as_millis() as u64 <= 60_000);
        }
    }

    #[tokio::test]
    async fn send_via_connector_with_retry_works_over_plain_connector() {
        let server = test_server::spawn(test_server::Scenario::PlainOk(b"via connector".to_vec())).await;
        let uri: Uri = format!("http://127.0.0.1:{}/f", server.port).parse().unwrap();

        let resp = send_via_connector_with_retry(&LinkConnector::Plain, &uri, || {
            empty_request(Method::GET, &uri)?.body(empty_body()).map_err(|e| OmniRouteError::Http(e.to_string()))
        })
        .await
        .unwrap();

        assert_eq!(resp.status(), hyper::StatusCode::OK);
        server.stop();
    }

    #[tokio::test]
    async fn send_via_connector_with_retry_absorbs_transient_transport_failures() {
        let server = test_server::spawn(test_server::Scenario::FlakyThenRangeSupported {
            fail_first: 2,
            body: b"resiliente".to_vec(),
        })
        .await;
        let uri: Uri = format!("http://127.0.0.1:{}/f", server.port).parse().unwrap();

        let resp = send_via_connector_with_retry(&LinkConnector::Plain, &uri, || {
            empty_request(Method::GET, &uri)?.body(empty_body()).map_err(|e| OmniRouteError::Http(e.to_string()))
        })
        .await
        .unwrap_or_else(|e| panic!("il retry doveva assorbire il fallimento transitorio: {e}"));

        assert_eq!(resp.status(), hyper::StatusCode::OK);
        server.stop();
    }

    #[tokio::test]
    async fn host_header_is_set_from_authority() {
        let server = test_server::spawn(test_server::Scenario::EchoHostHeader).await;
        let uri: Uri = format!("http://127.0.0.1:{}/whoami", server.port).parse().unwrap();

        let req = empty_request(Method::GET, &uri)
            .unwrap()
            .body(empty_body())
            .unwrap();
        let resp = send_once(&uri, req).await.unwrap();
        let body = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();

        assert_eq!(&body[..], format!("127.0.0.1:{}", server.port).as_bytes());

        server.stop();
    }
}
