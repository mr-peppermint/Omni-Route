//! Coordinates the multi-link downloader (Milestone 4): probe, scheduler,
//! one worker per link, and final hash verification. Public entry point for
//! future CLI/IPC integration (not wired up there yet — remains a standalone
//! `pub async fn`, as `resumable_download` did before it was integrated).
//!
//! **Known simplifications relative to the spec, documented here rather
//! than discovered silently**:
//! - No resume after restart: each call creates a new `download` (multi-
//!   segment resume from an existing DB requires per-segment ETag
//!   revalidation, not yet implemented — use `resumable_download`, Milestone
//!   3, for single-link resume).
//! - One worker per link, rather than `AimdController` starting/increasing
//!   N: the AIMD controller (`concurrency.rs`) exists but is not yet wired to
//!   the worker pool lifecycle.
//! - Segment sizes are set at startup from bootstrap values (no EWMA history
//!   collected yet), not recalculated during a download.
//! - DNS is not pinned per link (see `network::connector`).

use crate::core::errors::OmniRouteError;
use crate::download::chunk::segment_size_bytes;
use crate::download::circuit_breaker::CircuitBreaker;
use crate::download::http_client::{empty_body, empty_request, send_via_connector_with_retry};
use crate::download::probe::probe;
use crate::download::scheduler::Scheduler;
use crate::download::worker::{run_worker, WorkerContext};
use crate::network::connector::LinkConnector;
use crate::storage::{sha256_of_file, FileWriter, StateDb};
use hyper::Uri;
use http_body_util::BodyExt;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Bootstrap prima di avere una storia EWMA reale per nessun link (§4.4:
/// il dimensionamento adattivo si basa su `ewma_bps`/RTT osservati, che
/// all'avvio non esistono ancora). Valori scelti conservativi: 20 Mbps,
/// 30 ms — producono segmenti da qualche MB, non ai due estremi del clamp.
const BOOTSTRAP_EWMA_BPS: f64 = 20_000_000.0;
const BOOTSTRAP_RTT_MS: u64 = 30;

pub struct LinkSpec {
    pub key: String,
    pub connector: LinkConnector,
    /// Initial link state. Workers are also created for validated but
    /// temporarily excluded links, so the UI switch can enable them during
    /// an active download without restarting it.
    pub enabled: bool,
    /// Connessioni concorrenti da aprire su questo link (§4.4: "start: 4
    /// connessioni per link"). Ogni worker apre una connessione nuova per
    /// segmento (nessun pooling, §4.2), quindi N worker con lo stesso
    /// `link_key` **sono** le N connessioni — non serve un meccanismo
    /// separately. The AIMD controller (`concurrency.rs`) that increases or
    /// decreases this value during a run is not wired up here yet: the
    /// supplied value remains fixed for the whole download.
    pub connections: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiLinkOutcome {
    pub download_id: i64,
    pub bytes_written: u64,
    pub sha256_hex: String,
}

/// Stato osservabile dall'esterno di un download in corso (§6.2 della UI:
/// barra di progresso, stato testuale). Aggiornato dall'orchestrator,
/// letto dal loop di monitor per popolare `StatsSnapshot.download`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadRunState {
    Running,
    Verifying,
    Done,
    Error(String),
    Cancelled,
}

/// External handle to an in-progress download: lets its caller (Tauri
/// command `start_download`) read progress and pause/cancel without awaiting
/// the `Future` until completion. `scheduler` is the **same** `Arc` used by
/// workers; reading it externally needs no dedicated channel because the
/// written-byte count is already there.
pub struct DownloadHandle {
    pub download_id: i64,
    pub name: String,
    pub total: Option<u64>,
    pub scheduler: Arc<Mutex<Scheduler>>,
    pub paused: Arc<std::sync::atomic::AtomicBool>,
    pub cancelled: Arc<std::sync::atomic::AtomicBool>,
    /// Controlli live condivisi con tutti i worker. `set_link_enabled`
    /// aggiorna questi flag oltre al registro persistente.
    pub link_enabled: Arc<HashMap<String, Arc<AtomicBool>>>,
    pub state: Arc<Mutex<DownloadRunState>>,
}

pub async fn multi_link_download(
    db: Arc<Mutex<StateDb>>,
    url: &str,
    dest: &Path,
    expected_sha256: Option<&str>,
    links: Vec<LinkSpec>,
) -> Result<MultiLinkOutcome, OmniRouteError> {
    multi_link_download_with_handle(db, url, dest, expected_sha256, links, None).await
}

/// Like `multi_link_download`, but if `handle_tx` is provided, sends a
/// `DownloadHandle` to the caller as soon as the scheduler/workers are ready
/// (before waiting for completion). This lets `start_download` (Tauri
/// command) return immediately and run the download in the background, with
/// pause/cancel/progress available right away.
pub async fn multi_link_download_with_handle(
    db: Arc<Mutex<StateDb>>,
    url: &str,
    dest: &Path,
    expected_sha256: Option<&str>,
    links: Vec<LinkSpec>,
    handle_tx: Option<tokio::sync::oneshot::Sender<DownloadHandle>>,
) -> Result<MultiLinkOutcome, OmniRouteError> {
    if links.is_empty() {
        return Err(OmniRouteError::Http(
            "nessun link disponibile per il download multi-link".into(),
        ));
    }

    let pr = probe(url).await?;
    let total = pr.total_size.ok_or_else(|| {
        OmniRouteError::Http("dimensione sconosciuta: multi-link richiede Content-Length".into())
    })?;
    if total == 0 {
        return Err(OmniRouteError::Http(
            "file vuoto: nulla da schedulare".into(),
        ));
    }

    let uri: Uri = pr
        .final_url
        .parse()
        .map_err(|e| OmniRouteError::Http(format!("URL finale non valido: {e}")))?;
    let dest_str = dest.to_string_lossy().to_string();

    let initial_segment_size = if pr.supports_ranges {
        segment_size_bytes(BOOTSTRAP_EWMA_BPS, Duration::from_millis(BOOTSTRAP_RTT_MS)).min(total)
    } else {
        // A server that ignores Range can still be downloaded through one
        // stream. Use one scheduler segment so the regular progress UI works.
        total
    };

    let scheduler = Scheduler::new(total, initial_segment_size);
    let segment_ranges: Vec<(u64, u64)> = scheduler
        .segments()
        .iter()
        .map(|s| (s.start, s.end))
        .collect();

    let download_id = {
        let db_guard = db.lock().unwrap();
        db_guard.create_download_with_segments(
            url,
            &pr.final_url,
            &dest_str,
            total,
            pr.etag.as_deref(),
            pr.last_modified.as_deref(),
            expected_sha256,
            &segment_ranges,
        )?
    };

    // §4.9: impedisce la sospensione del sistema per tutta la durata del
    // download (rilasciata al Drop, qualunque sia il percorso d'uscita —
    // completato, fallito, annullato).
    let _stay_awake = crate::core::power::StayAwakeGuard::acquire();

    let writer = Arc::new(FileWriter::create(dest, total)?);
    let scheduler = Arc::new(Mutex::new(scheduler));
    let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let link_enabled = Arc::new(
        links
            .iter()
            .map(|link| (link.key.clone(), Arc::new(AtomicBool::new(link.enabled))))
            .collect::<HashMap<_, _>>(),
    );
    let state = Arc::new(Mutex::new(DownloadRunState::Running));
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| url.to_string());

    crate::core::events::push("info", format!("Download avviato: {name}"));

    if let Some(tx) = handle_tx {
        let _ = tx.send(DownloadHandle {
            download_id,
            name,
            total: Some(total),
            scheduler: scheduler.clone(),
            paused: paused.clone(),
            cancelled: cancelled.clone(),
            link_enabled: link_enabled.clone(),
            state: state.clone(),
        });
    }

    if !pr.supports_ranges {
        let connector = links
            .iter()
            .find(|link| link.enabled)
            .map(|link| link.connector)
            .ok_or_else(|| OmniRouteError::Http("nessun link abilitato per il download".into()))?;
        return download_single_stream(
            connector,
            &uri,
            total,
            download_id,
            dest,
            &db,
            &writer,
            &scheduler,
            &paused,
            &cancelled,
            &state,
            expected_sha256,
        )
        .await;
    }

    let mut handles = Vec::new();
    let (tx, mut rx) =
        tokio::sync::mpsc::channel::<Result<(), OmniRouteError>>(links.len().max(1) * 4);
    for link in links {
        let connections = link.connections.max(1);
        let enabled = link_enabled
            .get(&link.key)
            .expect("ogni LinkSpec deve avere un controllo live")
            .clone();
        // Un solo circuit breaker per link, condiviso tra le sue N
        // connessioni (§4.4): un fallimento su una conta per tutto il link.
        let circuit_breaker = Arc::new(Mutex::new(CircuitBreaker::new()));
        for _ in 0..connections {
            let ctx = WorkerContext {
                download_id,
                link_key: link.key.clone(),
                connector: link.connector,
                uri: uri.clone(),
                etag: pr.etag.clone(),
                scheduler: scheduler.clone(),
                db: db.clone(),
                writer: writer.clone(),
                segment_size_for_stealing: initial_segment_size,
                circuit_breaker: circuit_breaker.clone(),
                paused: paused.clone(),
                cancelled: cancelled.clone(),
                enabled: enabled.clone(),
            };
            let tx = tx.clone();
            handles.push(tokio::spawn(async move {
                let _ = tx.send(run_worker(ctx).await).await;
            }));
        }
    }
    drop(tx); // il canale si chiude quando l'ultimo worker ha finito

    // On the first fatal error from any worker, abort all others immediately
    // instead of letting them write to the file in the background while the
    // orchestrator has moved on to calculate the hash (which could otherwise
    // silently corrupt the file).
    let mut first_error = None;
    let mut remaining = handles.len();
    while remaining > 0 {
        match rx.recv().await {
            Some(Ok(())) => remaining -= 1,
            Some(Err(e)) => {
                first_error = Some(e);
                break;
            }
            None => break,
        }
    }
    if let Some(e) = first_error {
        for h in &handles {
            h.abort();
        }
        for h in handles {
            let _ = h.await;
        }
        db.lock()
            .unwrap()
            .mark_download_status(download_id, "failed")
            .ok();
        *state.lock().unwrap() = DownloadRunState::Error(e.to_string());
        crate::core::events::push("error", format!("Download fallito: {e}"));
        return Err(e);
    }

    if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
        // Workers stopped cleanly (no errors), at the user's explicit
        // request: the file intentionally remains incomplete and is not
        // verified or marked "done".
        db.lock()
            .unwrap()
            .mark_download_status(download_id, "paused")
            .ok();
        *state.lock().unwrap() = DownloadRunState::Cancelled;
        return Err(OmniRouteError::Cancelled);
    }

    drop(writer);

    *state.lock().unwrap() = DownloadRunState::Verifying;
    {
        let db_guard = db.lock().unwrap();
        db_guard.mark_download_status(download_id, "verifying")?;
    }
    let sha256_hex = sha256_of_file(dest)?;
    let db_guard = db.lock().unwrap();
    if let Some(expected) = expected_sha256 {
        if !expected.eq_ignore_ascii_case(&sha256_hex) {
            db_guard.mark_download_status(download_id, "failed")?;
            *state.lock().unwrap() = DownloadRunState::Error(format!(
                "SHA-256 non corrisponde: atteso {expected}, ottenuto {sha256_hex}"
            ));
            return Err(OmniRouteError::Http(format!(
                "SHA-256 non corrisponde: atteso {expected}, ottenuto {sha256_hex}"
            )));
        }
    }
    db_guard.set_actual_sha256(download_id, &sha256_hex)?;
    db_guard.mark_download_status(download_id, "done")?;
    *state.lock().unwrap() = DownloadRunState::Done;
    crate::core::events::push("info", format!("Download completato: {}", dest.display()));

    Ok(MultiLinkOutcome {
        download_id,
        bytes_written: total,
        sha256_hex,
    })
}

#[allow(clippy::too_many_arguments)]
async fn download_single_stream(
    connector: LinkConnector,
    uri: &Uri,
    total: u64,
    download_id: i64,
    dest: &Path,
    db: &Arc<Mutex<StateDb>>,
    writer: &Arc<FileWriter>,
    scheduler: &Arc<Mutex<Scheduler>>,
    paused: &Arc<std::sync::atomic::AtomicBool>,
    cancelled: &Arc<std::sync::atomic::AtomicBool>,
    state: &Arc<Mutex<DownloadRunState>>,
    expected_sha256: Option<&str>,
) -> Result<MultiLinkOutcome, OmniRouteError> {
    use hyper::{Method, StatusCode};
    let build_request = || {
        empty_request(Method::GET, uri)?
            .body(empty_body())
            .map_err(|e| OmniRouteError::Http(e.to_string()))
    };
    let result = async {
        let response = send_via_connector_with_retry(&connector, uri, build_request).await?;
        if response.status() != StatusCode::OK {
            return Err(OmniRouteError::Http(format!(
                "attesa risposta 200 per il download, ricevuto {}",
                response.status()
            )));
        }

        let mut body = response.into_body();
        let mut offset = 0u64;
        while let Some(frame) = body.frame().await {
            while paused.load(std::sync::atomic::Ordering::Acquire) {
                if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(OmniRouteError::Cancelled);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                return Err(OmniRouteError::Cancelled);
            }
            let frame = frame.map_err(|e| OmniRouteError::Http(format!("errore di streaming: {e}")))?;
            if let Some(bytes) = frame.data_ref() {
                if bytes.len() as u64 > total.saturating_sub(offset) {
                    return Err(OmniRouteError::Http(
                        "The server sent more bytes than the declared size".into(),
                    ));
                }
                writer.write_at(offset, bytes)?;
                offset = offset.saturating_add(bytes.len() as u64);
                scheduler.lock().unwrap().report_progress(0, offset.min(total));
            }
        }
        if offset != total {
            return Err(OmniRouteError::Http(format!(
                "scaricati {offset} byte, attesi {total}: risposta troncata"
            )));
        }
        writer.sync()?;
        scheduler.lock().unwrap().complete(0);
        *state.lock().unwrap() = DownloadRunState::Verifying;
        db.lock().unwrap().mark_download_status(download_id, "verifying")?;
        let sha256_hex = sha256_of_file(dest)?;
        if let Some(expected) = expected_sha256 {
            if !expected.eq_ignore_ascii_case(&sha256_hex) {
                return Err(OmniRouteError::Http(format!(
                    "SHA-256 non corrisponde: atteso {expected}, ottenuto {sha256_hex}"
                )));
            }
        }
        db.lock().unwrap().set_actual_sha256(download_id, &sha256_hex)?;
        db.lock().unwrap().mark_download_status(download_id, "done")?;
        *state.lock().unwrap() = DownloadRunState::Done;
        crate::core::events::push("info", format!("Download completato: {}", dest.display()));
        Ok(MultiLinkOutcome { download_id, bytes_written: offset, sha256_hex })
    }
    .await;

    if let Err(error) = &result {
        if matches!(error, OmniRouteError::Cancelled) {
            *state.lock().unwrap() = DownloadRunState::Cancelled;
            db.lock().unwrap().mark_download_status(download_id, "paused").ok();
        } else {
            *state.lock().unwrap() = DownloadRunState::Error(error.to_string());
            db.lock().unwrap().mark_download_status(download_id, "failed").ok();
            crate::core::events::push("error", format!("Download fallito: {error}"));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::test_server::{self, Scenario};
    use sha2::{Digest, Sha256};

    fn sha256_hex(data: &[u8]) -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "omni-route-orchestrator-{}-{}",
            std::process::id(),
            name
        ));
        p
    }

    /// Two "links" (both actually use `LinkConnector::Plain` to reach the
    /// same local server — binding to separate interfaces requires multi-NIC
    /// hardware unavailable in this development environment; see
    /// `network::connector`) download the same file concurrently. The small
    /// segment size forces multiple real leases to contend for the queue,
    /// rather than letting the first worker take the only segment.
    #[tokio::test]
    async fn two_links_download_the_same_file_concurrently_and_produce_correct_hash() {
        // > 10 MB (dimensione bootstrap del segmento, vedi BOOTSTRAP_*):
        // Force at least 2 real segments so the test exercises multi-worker
        // contention on the queue, rather than a single segment taken by the
        // first worker to arrive.
        let body: Vec<u8> = (0..15_000_000u32).map(|i| ((i * 13) % 256) as u8).collect();
        let expected_hash = sha256_hex(&body);
        let server = test_server::spawn(Scenario::RangeSupported(body.clone())).await;
        let url = format!("http://127.0.0.1:{}/multi.bin", server.port);
        let dest = temp_path("multi.bin");
        let db = Arc::new(Mutex::new(StateDb::open_in_memory().unwrap()));

        let links = vec![
            LinkSpec {
                key: "link-a".into(),
                connector: LinkConnector::Plain,
                enabled: true,
                connections: 2,
            },
            LinkSpec {
                key: "link-b".into(),
                connector: LinkConnector::Plain,
                enabled: true,
                connections: 2,
            },
        ];

        let outcome = multi_link_download(db.clone(), &url, &dest, Some(&expected_hash), links)
            .await
            .unwrap();

        assert_eq!(outcome.sha256_hex, expected_hash);
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert_eq!(
            db.lock()
                .unwrap()
                .get_download(outcome.download_id)
                .unwrap()
                .unwrap()
                .status,
            "done"
        );

        std::fs::remove_file(&dest).ok();
        server.stop();
    }

    #[tokio::test]
    async fn rejects_server_without_range_support() {
        let server = test_server::spawn(Scenario::PlainOk(vec![1u8; 100])).await;
        let url = format!("http://127.0.0.1:{}/plain.bin", server.port);
        let dest = temp_path("norange.bin");
        let db = Arc::new(Mutex::new(StateDb::open_in_memory().unwrap()));

        let err = multi_link_download(
            db,
            &url,
            &dest,
            None,
            vec![LinkSpec {
                key: "only".into(),
                connector: LinkConnector::Plain,
                enabled: true,
                connections: 1,
            }],
        )
        .await
        .unwrap_err();

        assert!(matches!(err, OmniRouteError::Http(_)));
        server.stop();
    }

    #[tokio::test]
    async fn an_initially_disabled_link_does_not_block_download_completion() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let server = test_server::spawn(Scenario::RangeSupported(body.clone())).await;
        let url = format!("http://127.0.0.1:{}/one-active.bin", server.port);
        let dest = temp_path("one-active.bin");
        let db = Arc::new(Mutex::new(StateDb::open_in_memory().unwrap()));

        let result = tokio::time::timeout(
            Duration::from_secs(3),
            multi_link_download(
                db,
                &url,
                &dest,
                None,
                vec![
                    LinkSpec {
                        key: "active".into(),
                        connector: LinkConnector::Plain,
                        enabled: true,
                        connections: 1,
                    },
                    LinkSpec {
                        key: "disabled".into(),
                        connector: LinkConnector::Plain,
                        enabled: false,
                        connections: 1,
                    },
                ],
            ),
        )
        .await
        .expect("il worker disabilitato non deve tenere aperto il download")
        .unwrap();

        assert_eq!(result.bytes_written, body.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        std::fs::remove_file(&dest).ok();
        server.stop();
    }

    /// Manual check (requires real hardware and if_index/local_ip from
    /// `omni-route doctor`): reproduces the real `download-multi` path to
    /// isolate whether the WSAEFAULT seen in the CLI is in the
    /// orchestrator/worker or only in CLI runtime setup.
    #[tokio::test]
    #[ignore]
    async fn debug_real_multi_link_download_against_hetzner() {
        let db = Arc::new(Mutex::new(StateDb::open_in_memory().unwrap()));
        let dest = temp_path("debug-real.bin");
        let links = vec![LinkSpec {
            key: "wifi".into(),
            connector: LinkConnector::Bound {
                if_index: 10,
                local_ip: "192.168.1.234".parse().unwrap(),
            },
            enabled: true,
            connections: 4,
        }];

        let result = multi_link_download(
            db,
            "https://ash-speed.hetzner.com/100MB.bin",
            &dest,
            None,
            links,
        )
        .await;
        eprintln!("RISULTATO: {result:?}");
        std::fs::remove_file(&dest).ok();
        result.unwrap();
    }

    #[tokio::test]
    async fn rejects_empty_link_list() {
        let server = test_server::spawn(Scenario::RangeSupported(vec![1u8; 100])).await;
        let url = format!("http://127.0.0.1:{}/f.bin", server.port);
        let dest = temp_path("nolinks.bin");
        let db = Arc::new(Mutex::new(StateDb::open_in_memory().unwrap()));

        let err = multi_link_download(db, &url, &dest, None, vec![])
            .await
            .unwrap_err();
        assert!(matches!(err, OmniRouteError::Http(_)));
        server.stop();
    }
}
