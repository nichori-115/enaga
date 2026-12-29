// Resumable, retrying model downloader with stall watchdog and exponential backoff.
use crate::models::{file_name_of_url, least_size, needs_asr_download, sha256_of_url};
use crate::store::{ModelKind, Store};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

const WATCH_WINDOW: Duration = Duration::from_secs(30);
const MIN_BYTES_PER_WINDOW: u64 = 256 * 1024; // < ~8.5 KB/s over 30s -> reconnect
const PROGRESS_RESET: u64 = 8 * 1024 * 1024; // >= 8 MB progress resets strike counter

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlState {
    pub kind: ModelKind,
    pub state: String, // "idle" | "downloading" | "retrying" | "done" | "error"
    pub got: u64,
    pub total: u64,
    pub bytes_per_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The error in full, in English, to search for or to paste into a chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
}

impl DlState {
    pub fn idle(kind: ModelKind) -> Self {
        Self {
            kind,
            state: "idle".to_string(),
            got: 0,
            total: 0,
            bytes_per_sec: 0.0,
            error: None,
            detail: None,
            attempt: None,
        }
    }
}

/// Why a transfer failed: in a few words for the user, and in full.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Failure {
    text: String,
    detail: String,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self {
            detail: text.clone(),
            text,
        }
    }
}

struct RunningDl {
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<Option<Result<PathBuf, String>>>,
}

type DlListener = Arc<dyn Fn(DlState) + Send + Sync>;

#[derive(Clone)]
pub struct Downloader {
    store: Store,
    states: Arc<Mutex<HashMap<ModelKind, DlState>>>,
    running: Arc<Mutex<HashMap<ModelKind, RunningDl>>>,
    listener: Arc<Mutex<DlListener>>,
    retry_now: Arc<tokio::sync::Notify>,
}

impl Downloader {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            states: Arc::new(Mutex::new(HashMap::new())),
            running: Arc::new(Mutex::new(HashMap::new())),
            listener: Arc::new(Mutex::new(Arc::new(|_| {}))),
            retry_now: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn set_listener(&self, f: Arc<dyn Fn(DlState) + Send + Sync>) {
        *self.listener.lock().unwrap() = f;
    }

    pub fn get_state(&self, kind: ModelKind) -> DlState {
        self.states
            .lock()
            .unwrap()
            .get(&kind)
            .cloned()
            .unwrap_or_else(|| DlState::idle(kind))
    }

    fn emit(&self, next: DlState) {
        self.states.lock().unwrap().insert(next.kind, next.clone());
        let cb = self.listener.lock().unwrap().clone();
        cb(next);
    }

    pub fn cancel(&self, kind: ModelKind) {
        if let Some(r) = self.running.lock().unwrap().get(&kind) {
            let _ = r.cancel_tx.send(true);
        }
    }

    pub async fn stop(&self, kind: ModelKind) {
        let mut rx_opt = None;
        if let Some(r) = self.running.lock().unwrap().get(&kind) {
            let _ = r.cancel_tx.send(true);
            rx_opt = Some(r.done_rx.clone());
        }
        if let Some(mut rx) = rx_opt {
            while rx.borrow().is_none() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        }
        self.emit(DlState::idle(kind));
    }

    /// Download (or resume) a model, or take the file if the user has put it into the models folder.
    /// Concurrent calls for the same kind share one download task; one that waits to retry goes on at once.
    pub async fn download(&self, kind: ModelKind) -> Result<PathBuf, String> {
        self.start(kind, false).await
    }

    /// Download even though the file is there: it may be damaged.
    pub async fn download_again(&self, kind: ModelKind) -> Result<PathBuf, String> {
        self.start(kind, true).await
    }

    async fn start(&self, kind: ModelKind, again: bool) -> Result<PathBuf, String> {
        let existing_rx;
        let mut spawn_args = None;
        {
            let mut map = self.running.lock().unwrap();
            if let Some(r) = map.get(&kind) {
                existing_rx = r.done_rx.clone();
                self.retry_now.notify_waiters();
            } else {
                let (cancel_tx, cancel_rx) = watch::channel(false);
                let (done_tx, done_rx) = watch::channel(None);
                map.insert(
                    kind,
                    RunningDl {
                        cancel_tx,
                        done_rx: done_rx.clone(),
                    },
                );
                spawn_args = Some((cancel_rx, done_tx));
                existing_rx = done_rx;
            }
        }

        if let Some((cancel_rx, done_tx)) = spawn_args {
            let dl = self.clone();
            tokio::spawn(async move {
                let res = dl.run_loop(kind, again, cancel_rx).await;
                dl.running.lock().unwrap().remove(&kind);
                let _ = done_tx.send(Some(res));
            });
        }

        let mut rx = existing_rx;
        loop {
            if let Some(res) = rx.borrow().clone() {
                return res;
            }
            if rx.changed().await.is_err() {
                return Err("ダウンロードタスクが終了しました".to_string());
            }
        }
    }

    async fn run_loop(
        &self,
        kind: ModelKind,
        again: bool,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<PathBuf, String> {
        let url = self.store.model_download_url(kind);
        let fallback = match kind {
            ModelKind::Asr => "asr.gguf",
            ModelKind::Mt => "mt.gguf",
            ModelKind::Spk => "speakers.gguf",
            ModelKind::Ocr => "PP-OCRv6_small_rec.onnx",
            ModelKind::OcrFind => "PP-OCRv6_small_det.onnx",
        };
        let name = match kind {
            // Both are called "inference.onnx" there.
            ModelKind::Ocr | ModelKind::OcrFind => fallback.to_string(),
            _ => file_name_of_url(&url, fallback),
        };
        let models_dir = self.store.models_dir();
        fs::create_dir_all(&models_dir)
            .await
            .map_err(|e| e.to_string())?;
        let dest = models_dir.join(name);

        let mut strikes: u32 = 0;
        let mut last_err = Failure::default();
        let mut odd = None; // a file placed by hand that is not the expected one

        while strikes < 30 {
            if *cancel_rx.borrow() {
                let msg = "キャンセルしました".to_string();
                self.emit(DlState {
                    error: Some(msg.clone()),
                    state: "error".to_string(),
                    ..self.get_state(kind)
                });
                return Err(msg);
            }

            if !again {
                if let Some(path) = self.placed_by_user(kind, &url, &mut odd).await {
                    let _ = fs::remove_file(part_path(&dest)).await;
                    self.emit(DlState {
                        state: "done".to_string(),
                        error: None,
                        detail: None,
                        attempt: None,
                        ..self.get_state(kind)
                    });
                    return Ok(path);
                }
            }

            let before = part_size(&dest).await;
            match self.transfer_once(kind, &url, &dest, &mut cancel_rx).await {
                Ok(()) => {
                    let cur = self.get_state(kind);
                    self.emit(DlState {
                        state: "done".to_string(),
                        error: None,
                        detail: None,
                        attempt: None,
                        ..cur
                    });
                    return Ok(dest);
                }
                Err(e) => {
                    if *cancel_rx.borrow() {
                        let msg = "キャンセルしました".to_string();
                        self.emit(DlState {
                            error: Some(msg.clone()),
                            state: "error".to_string(),
                            ..self.get_state(kind)
                        });
                        return Err(msg);
                    }
                    last_err = e;
                    if let Some(name) = &odd {
                        last_err.text = format!(
                            "置かれた「{name}」は壊れているか本来のものと違うため使いません。{}",
                            last_err.text
                        );
                    }
                    if strikes == 0 {
                        self.store
                            .log_line(&format!("download failed: {} {}", url, last_err.detail));
                    }
                    let after = part_size(&dest).await;
                    if after.saturating_sub(before) >= PROGRESS_RESET {
                        strikes = 0;
                    }
                    strikes += 1;
                    let cur = self.get_state(kind);
                    self.emit(DlState {
                        state: "retrying".to_string(),
                        error: Some(last_err.text.clone()),
                        detail: Some(report(&url, &last_err.detail)),
                        attempt: Some(strikes),
                        ..cur
                    });

                    let shift = (strikes - 1).min(5);
                    let delay_ms = (2000u64 * (1u64 << shift)).min(60_000);
                    let until = Instant::now() + Duration::from_millis(delay_ms);
                    while Instant::now() < until {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                            _ = self.retry_now.notified() => break,
                            _ = cancel_rx.changed() => break,
                        }
                        if !again && self.candidate(kind, &url).is_some() {
                            break;
                        }
                    }
                }
            }
        }

        let cur = self.get_state(kind);
        self.emit(DlState {
            state: "error".to_string(),
            error: Some(last_err.text.clone()),
            detail: Some(report(&url, &last_err.detail)),
            ..cur
        });
        Err(last_err.text)
    }

    /// A model file of the wanted kind in the models folder. Its name need not match exactly: browsers add "(1)".
    fn candidate(&self, kind: ModelKind, url: &str) -> Option<PathBuf> {
        let mut s = self.store.load_settings();
        s.model_path.clear();
        s.mt_model_path.clear();
        let found = self.store.find_model(&s, kind)?;
        if kind == ModelKind::Asr && needs_asr_download(Some(&found), "", url) {
            return None;
        }
        looks_complete(Path::new(&found)).then(|| found.into())
    }

    /// The candidate, once it has stopped growing (it may still be being copied).
    async fn placed_by_user(
        &self,
        kind: ModelKind,
        url: &str,
        odd: &mut Option<String>,
    ) -> Option<PathBuf> {
        let path = self.candidate(kind, url)?;
        let before = std::fs::metadata(&path).ok()?.len();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        if std::fs::metadata(&path).ok()?.len() != before {
            return None;
        }
        // A file that calls itself the one to download must be that one; others are the user's own choice.
        let ours = file_name_of_url(url, "").to_ascii_lowercase();
        let name = path.file_name()?.to_string_lossy().into_owned();
        let stem = ours.rsplit_once('.').map_or(ours.as_str(), |(s, _)| s);
        if let (Some(want), true) = (
            sha256_of_url(url),
            !stem.is_empty() && name.to_ascii_lowercase().starts_with(stem),
        ) {
            if !has_sha256(&path, want).await {
                // Under another name nothing loads it, and the user still has it.
                let aside = path.with_file_name(format!("{name}.mismatch"));
                let moved = fs::rename(&path, &aside).await;
                self.store.log_line(&format!(
                    "not the expected file: {} (set aside: {:?})",
                    path.display(),
                    moved
                ));
                *odd = Some(name);
                return None;
            }
        }
        Some(path)
    }

    async fn transfer_once(
        &self,
        kind: ModelKind,
        url: &str,
        dest: &Path,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<(), Failure> {
        let part = part_path(dest);
        let have = part_size(dest).await;
        // Made anew for each attempt, so that a changed proxy (here or in the OS) is used right away.
        let mut req = http_client(&self.store.load_settings().proxy)?.get(url);
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={}-", have));
        }

        let res = tokio::select! {
            r = req.send() => r.map_err(|e| explain(&e))?,
            _ = cancel_rx.changed() => return Err("キャンセルしました".to_string().into()),
        };

        let status = res.status().as_u16();
        if status == 416 && have > 0 {
            check(&part, sha256_of_url(url)).await?;
            fs::rename(&part, dest).await.map_err(|e| e.to_string())?;
            return Ok(());
        }
        if status == 407 {
            return Err(PROXY_AUTH.to_string().into());
        }
        if status != 200 && status != 206 {
            return Err(format!("HTTP {}", status).into());
        }

        let resumed = status == 206;
        let len = res.content_length().unwrap_or(0);
        let total = if resumed { have + len } else { len };
        let mut got = if resumed { have } else { 0 };

        self.emit(DlState {
            kind,
            state: "downloading".to_string(),
            got,
            total,
            bytes_per_sec: 0.0,
            error: None,
            detail: None,
            attempt: None,
        });

        let mut out = OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&part)
            .await
            .map_err(|e| e.to_string())?;

        let mut stream = res.bytes_stream();
        let mut rate_start = Instant::now();
        let mut rate_bytes = 0u64;
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        let mut watch_start = Instant::now();
        let mut watch_bytes = 0u64;
        let mut watchdog = tokio::time::interval(Duration::from_secs(5));
        watchdog.tick().await; // consume immediate tick

        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    let _ = out.flush().await;
                    return Err("キャンセルしました".to_string().into());
                }
                _ = watchdog.tick() => {
                    if watch_start.elapsed() >= WATCH_WINDOW {
                        if watch_bytes < MIN_BYTES_PER_WINDOW {
                            let _ = out.flush().await;
                            return Err("通信が止まったので接続し直します".to_string().into());
                        }
                        watch_bytes = 0;
                        watch_start = Instant::now();
                    }
                }
                chunk = stream.next() => {
                    match chunk {
                        Some(Ok(bytes)) => {
                            let n = bytes.len() as u64;
                            out.write_all(&bytes).await.map_err(|e| e.to_string())?;
                            got += n;
                            rate_bytes += n;
                            watch_bytes += n;

                            if last_emit.elapsed() >= Duration::from_millis(400) {
                                let dt = rate_start.elapsed().as_secs_f64().max(0.001);
                                let bps = (rate_bytes as f64) / dt;
                                if rate_start.elapsed() > Duration::from_secs(3) {
                                    rate_start = Instant::now();
                                    rate_bytes = 0;
                                }
                                last_emit = Instant::now();
                                self.emit(DlState {
                                    kind,
                                    state: "downloading".to_string(),
                                    got,
                                    total,
                                    bytes_per_sec: bps,
                                    error: None,
                                    detail: None,
                                    attempt: None,
                                });
                            }
                        }
                        Some(Err(e)) => {
                            let _ = out.flush().await;
                            return Err(explain(&e));
                        }
                        None => break,
                    }
                }
            }
        }

        out.flush().await.map_err(|e| e.to_string())?;
        drop(out);

        if total > 0 && got < total {
            return Err("接続が途中で切れました".to_string().into());
        }
        check(&part, sha256_of_url(url)).await?;
        fs::rename(&part, dest).await.map_err(|e| e.to_string())?;
        self.emit(DlState {
            kind,
            state: "downloading".to_string(),
            got,
            total,
            bytes_per_sec: self.get_state(kind).bytes_per_sec,
            error: None,
            detail: None,
            attempt: None,
        });
        Ok(())
    }
}

fn sha256(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let (mut hash, mut buf) = (Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => hash.update(&buf[..n]),
        }
    }
}

async fn has_sha256(path: &Path, want: &str) -> bool {
    let path = path.to_path_buf();
    let got = tokio::task::spawn_blocking(move || sha256(&path)).await;
    matches!(got, Ok(Ok(h)) if h == want)
}

/// Removes a finished download that is not the expected file, so that the next attempt starts over.
async fn check(part: &Path, want: Option<&str>) -> Result<(), Failure> {
    let Some(want) = want else { return Ok(()) };
    if has_sha256(part, want).await {
        return Ok(());
    }
    let _ = fs::remove_file(part).await;
    Err(
        "ダウンロードしたファイルが壊れているか、本来のものと違います"
            .to_string()
            .into(),
    )
}

const PROXY_AUTH: &str = "プロキシが ID とパスワードを求めています（未対応）";

/// Checks a proxy typed by the user and completes it: "proxy:8080" becomes "http://proxy:8080".
/// Passwords are refused because the settings are stored as plain text.
pub fn parse_proxy(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    let full = if text.contains("://") {
        text.to_string()
    } else {
        format!("http://{}", text)
    };
    let bad = || "プロキシは「http://proxy.example.com:8080」の形で入力してください".to_string();
    let url = reqwest::Url::parse(&full).map_err(|_| bad())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "プロキシの ID やパスワードは保存できません。アドレスだけを入力してください"
                .to_string(),
        );
    }
    let plain = url.path() == "/" && url.query().is_none() && url.fragment().is_none();
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() || !plain {
        return Err(bad());
    }
    Ok(full.trim_end_matches('/').to_string())
}

/// With no proxy given, the one set in the OS (or HTTPS_PROXY) is used.
fn http_client(proxy: &str) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .user_agent(concat!("Enaga/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20));
    let proxy = parse_proxy(proxy)?;
    if !proxy.is_empty() {
        b = b.proxy(reqwest::Proxy::all(&proxy).map_err(|e| e.to_string())?);
    }
    b.build().map_err(|e| e.to_string())
}

/// What to search for or to paste into a chat.
fn report(url: &str, detail: &str) -> String {
    format!(
        "Enaga {} ({} {}) could not download a file.\nURL: {}\nError: {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        url,
        detail
    )
}

/// Whether a file starts like a model and is about as large as the one the app would download.
fn looks_complete(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let (mut magic, mut tail) = ([0u8; 4], [0u8; 1024]);
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    // Windows gives a file its full size before copying the contents: the end is still empty then.
    f.read_exact(&mut magic).is_ok()
        && (&magic == b"GGUF"
            || path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("onnx")))
        && size >= least_size(&path.to_string_lossy()).max(1024)
        && f.seek(SeekFrom::End(-1024)).is_ok()
        && f.read_exact(&mut tail).is_ok()
        && tail.iter().any(|&b| b != 0)
}

/// The reason is in the innermost error; reqwest itself only says that sending failed.
fn explain(e: &reqwest::Error) -> Failure {
    let mut detail = e.to_string();
    let mut cause: &dyn std::error::Error = e;
    while let Some(next) = cause.source() {
        cause = next;
        detail = format!("{}: {}", detail, cause);
    }
    let text = if detail.contains("proxy auth") {
        PROXY_AUTH
    } else if detail.contains("certificate") {
        "安全な接続を確認できません（証明書のエラー）。会社や学校のネットワークで起こりやすいエラーです"
    } else if detail.contains("dns error") {
        "サーバーが見つかりません。インターネットにつながっているか確認してください"
    } else if e.is_timeout() {
        "サーバーから返事がありません（時間切れ）"
    } else if e.is_connect() {
        "サーバーにつながりません"
    } else {
        "通信が途中で切れました"
    };
    Failure {
        text: text.to_string(),
        detail,
    }
}

fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

async fn part_size(dest: &Path) -> u64 {
    fs::metadata(part_path(dest))
        .await
        .map(|m| m.len())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn completes_a_proxy_address_and_refuses_passwords_and_nonsense() {
        assert_eq!(parse_proxy("  ").unwrap(), "");
        assert_eq!(
            parse_proxy("proxy.corp:8080").unwrap(),
            "http://proxy.corp:8080"
        );
        assert_eq!(
            parse_proxy("http://10.0.0.1:3128/").unwrap(),
            "http://10.0.0.1:3128"
        );
        for bad in [
            "http://me:secret@proxy:8080",
            "me@proxy:8080",
            "ftp://proxy",
            "http://",
            "http://p/file.pac",
        ] {
            assert!(parse_proxy(bad).is_err(), "{}", bad);
        }
    }

    /// Answers one request like a proxy and returns the request line it received.
    fn fake_proxy(answer: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let t = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = c.read(&mut buf).unwrap();
            c.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .unwrap()
                .to_string()
        });
        (addr, t)
    }

    #[test]
    fn requests_go_through_the_proxy() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (addr, seen) =
            fake_proxy("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let body = rt.block_on(async {
            let c = http_client(&addr).unwrap();
            c.get("http://models.invalid/m.gguf")
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        });
        assert_eq!(body, "ok");
        assert_eq!(
            seen.join().unwrap(),
            "GET http://models.invalid/m.gguf HTTP/1.1"
        );

        // https, as used for the models: the proxy is asked for a tunnel, and a refusal is explained.
        let (addr, seen) =
            fake_proxy("HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n");
        let err = rt.block_on(async {
            let c = http_client(&addr).unwrap();
            c.get("https://models.invalid/m.gguf")
                .send()
                .await
                .unwrap_err()
        });
        assert!(seen
            .join()
            .unwrap()
            .starts_with("CONNECT models.invalid:443"));
        let why = explain(&err);
        assert_eq!(why.text, PROXY_AUTH);
        assert!(
            why.detail.contains("https://models.invalid/m.gguf"),
            "{}",
            why.detail
        );
    }

    #[test]
    fn only_the_expected_file_passes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let part =
            std::env::temp_dir().join(format!("enaga-sha-test-{:x}.part", rand::random::<u32>()));
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        std::fs::write(&part, b"abc").unwrap();
        assert!(rt.block_on(check(&part, Some(abc))).is_ok() && part.exists());
        std::fs::write(&part, b"abd").unwrap();
        assert!(
            rt.block_on(check(&part, None)).is_ok() && part.exists(),
            "an address set by an organisation"
        );
        assert!(
            rt.block_on(check(&part, Some(abc))).is_err() && !part.exists(),
            "starts over"
        );
    }

    fn put(dir: &Path, name: &str, size: u64) {
        std::fs::create_dir_all(dir).unwrap();
        let mut f = std::fs::File::create(dir.join(name)).unwrap();
        f.write_all(b"GGUF").unwrap();
        f.set_len(size - 4).unwrap(); // sparse: takes no room on the disk
        std::io::Seek::seek(&mut f, std::io::SeekFrom::End(0)).unwrap();
        f.write_all(b"tail").unwrap();
    }

    #[test]
    fn without_a_connection_the_reason_is_told_and_a_file_placed_by_hand_is_taken() {
        let root = std::env::temp_dir().join(format!("enaga-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(root.clone(), root.join("exe"));
        store
            .save_settings(crate::store::SettingsPatch {
                proxy: Some("http://127.0.0.1:9".to_string()), // nothing listens there
                ..Default::default()
            })
            .unwrap();
        let models = store.models_dir();
        put(&models, "cohere-transcribe-2.0-nano-Q5_K_M.gguf", 1000); // cut off: not taken
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let got = rt.block_on(async {
            let dl = Downloader::new(store);
            let seen = Arc::new(Mutex::new(None));
            let (s, m) = (seen.clone(), models.clone());
            let mine = Arc::new(Mutex::new(false));
            dl.set_listener(Arc::new(move |d| {
                if d.state == "retrying" && s.lock().unwrap().is_none() {
                    *s.lock().unwrap() = Some(d);
                    let _ = std::fs::remove_file(m.join("cohere-transcribe-2.0-nano-Q5_K_M.gguf"));
                    put(
                        &m,
                        "cohere-transcribe-2.0-nano-Q5_K_M (1).gguf",
                        385_788_960,
                    ); // not what it says
                } else if d.state == "retrying"
                    && !std::mem::replace(&mut *mine.lock().unwrap(), true)
                {
                    assert!(d.error.unwrap().contains("Q5_K_M (1).gguf」は壊れている"));
                    assert!(m
                        .join("cohere-transcribe-2.0-nano-Q5_K_M (1).gguf.mismatch")
                        .exists());
                    put(&m, "cohere-transcribe-2.0-nano-mine.gguf", 2000); // the user's own choice
                }
            }));
            let path =
                tokio::time::timeout(Duration::from_secs(40), dl.download(ModelKind::Asr)).await;
            assert_eq!(dl.get_state(ModelKind::Asr).state, "done");
            let d = seen.lock().unwrap().clone().unwrap();
            (path.unwrap().unwrap(), d)
        });
        let _ = std::fs::remove_dir_all(&root);
        assert!(got.0.ends_with("cohere-transcribe-2.0-nano-mine.gguf"));
        assert_eq!(got.1.error.as_deref(), Some("サーバーにつながりません"));
        let detail = got.1.detail.unwrap();
        assert!(
            detail.contains("https://huggingface.co/") && detail.contains("os error"),
            "{}",
            detail
        );
    }
}
