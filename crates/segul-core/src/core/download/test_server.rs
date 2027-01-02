//! A local archive for tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::client::ArchiveClient;
use super::job::Endpoints;

pub(super) type Requests = Arc<Mutex<Vec<String>>>;

pub(super) struct TestServer {
    base: String,
    pub(super) requests: Requests,
}

impl TestServer {
    /// Answers each request with the status and body of `reply`.
    pub(super) async fn start(
        reply: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Requests::default();
        let seen = Arc::clone(&requests);
        let reply = Arc::new(reply);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (seen, reply) = (Arc::clone(&seen), Arc::clone(&reply));
                tokio::spawn(async move {
                    let request = read_request(&mut socket).await;
                    let (status, body) = reply(&request);
                    seen.lock().unwrap().push(request);
                    let header = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all((header + &body).as_bytes()).await;
                });
            }
        });
        Self { base, requests }
    }

    pub(super) fn base(&self) -> &str {
        &self.base
    }

    pub(super) fn client(&self) -> Arc<ArchiveClient> {
        let client = ArchiveClient::with_validator(
            true,
            Arc::new(|url| url.host_str() == Some("127.0.0.1")),
            Duration::from_millis(5),
        );
        Arc::new(client.unwrap())
    }

    pub(super) fn endpoints(&self) -> Endpoints {
        let base = &self.base;
        Endpoints {
            genbank_efetch: format!("{base}/efetch"),
            genbank_esearch: format!("{base}/esearch"),
            genbank_esummary: format!("{base}/esummary"),
            ena_portal: format!("{base}/portal"),
            ena_taxonomy: format!("{base}/taxonomy"),
            ena_fasta_base: format!("{base}/fasta"),
            ena_report_base: format!("{base}/assembly"),
            ucsc_api: base.clone(),
            ucsc_files: base.clone(),
            zenodo_api: format!("{base}/zenodo"),
            figshare_api: format!("{base}/figshare"),
            open_tree_api: format!("{base}/opentree"),
        }
    }
}

async fn read_request(socket: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let read = socket.read(&mut buf).await.unwrap_or(0);
        request.extend_from_slice(&buf[..read]);
        let text = String::from_utf8_lossy(&request).into_owned();
        let expected = text
            .to_lowercase()
            .split("content-length: ")
            .nth(1)
            .and_then(|rest| rest.lines().next()?.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let received = text.split_once("\r\n\r\n").map(|(_, body)| body.len());
        if read == 0 || received.is_some_and(|len| len >= expected) {
            return text;
        }
    }
}
