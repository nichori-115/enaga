// Local machine translation manager: spawns `enaga --mt-worker` subprocess and integrates with ComputeScheduler.
use crate::scheduler::{is_cpu_backend, ComputeScheduler, JobResult};
use crate::store::{ModelKind, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;

/// Whether translating `text` into `to` would be pointless because it is already in that language.
/// Used with automatic speech-language detection, where only the text tells which language was spoken.
/// Errs towards translating: only clear cases return true.
pub fn reads_as(text: &str, to: &str) -> bool {
    let has = |r: std::ops::RangeInclusive<char>| text.chars().any(|c| r.contains(&c));
    let kana = has('\u{3041}'..='\u{30fa}');
    let hangul = has('\u{ac00}'..='\u{d7a3}');
    match to {
        "ja" => kana,
        "ko" => hangul,
        "zh-hans" | "zh-hant" => has('\u{4e00}'..='\u{9fff}') && !kana && !hangul,
        "en" => {
            // Function words that other Latin-script languages do not share.
            const WORDS: [&str; 17] = [
                "the", "and", "are", "were", "that", "this", "it", "you", "they", "have", "with",
                "for", "would", "what", "not", "yes", "from",
            ];
            text.chars().all(|c| !c.is_alphabetic() || c.is_ascii())
                && text
                    .to_ascii_lowercase()
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .any(|w| WORDS.contains(&w))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MtStatus {
    pub state: String, // "off" | "no-model" | "idle" | "loading" | "ready" | "error"
    pub model_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum LiveMtResult {
    Ok {
        text: String,
        wait_ms: u64,
        run_ms: u64,
    },
    Skipped,
}

struct WorkerHandle {
    child: Child,
    stdin: ChildStdin,
    intentional_kill: Arc<AtomicBool>,
}

type PendingMap = HashMap<u64, oneshot::Sender<Result<Value, String>>>;
type MtStatusListener = Arc<dyn Fn(MtStatus) + Send + Sync>;

#[derive(Clone)]
pub struct MtEngine {
    store: Store,
    scheduler: ComputeScheduler,
    worker: Arc<tokio::sync::Mutex<Option<WorkerHandle>>>,
    pending: Arc<Mutex<PendingMap>>,
    loaded_key: Arc<Mutex<String>>,
    load_gate: Arc<tokio::sync::Mutex<()>>,
    seq: Arc<AtomicU64>,
    status: Arc<Mutex<MtStatus>>,
    listener: Arc<Mutex<MtStatusListener>>,
}

impl MtEngine {
    pub fn new(store: Store, scheduler: ComputeScheduler) -> Self {
        Self {
            store,
            scheduler,
            worker: Arc::new(tokio::sync::Mutex::new(None)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            loaded_key: Arc::new(Mutex::new(String::new())),
            load_gate: Arc::new(tokio::sync::Mutex::new(())),
            seq: Arc::new(AtomicU64::new(0)),
            status: Arc::new(Mutex::new(MtStatus {
                state: "idle".to_string(),
                model_path: None,
                gpu: None,
                error: None,
            })),
            listener: Arc::new(Mutex::new(Arc::new(|_| {}))),
        }
    }

    pub fn set_status_listener(&self, f: Arc<dyn Fn(MtStatus) + Send + Sync>) {
        *self.listener.lock().unwrap() = f;
    }

    pub fn emit_current_status(&self) {
        let s = self.get_status();
        let cb = self.listener.lock().unwrap().clone();
        cb(s);
    }

    fn set_status(&self, s: MtStatus) {
        *self.status.lock().unwrap() = s.clone();
        let cb = self.listener.lock().unwrap().clone();
        cb(s);
    }

    pub fn get_status(&self) -> MtStatus {
        let s = self.store.load_settings();
        let found = self.store.find_model(&s, ModelKind::Mt);
        if s.translate_to == "off" {
            return MtStatus {
                state: "off".to_string(),
                model_path: found,
                gpu: None,
                error: None,
            };
        }
        let Some(p) = found else {
            return MtStatus {
                state: "no-model".to_string(),
                model_path: None,
                gpu: None,
                error: None,
            };
        };
        let cur = self.status.lock().unwrap().clone();
        if cur.model_path.as_deref() != Some(p.as_str()) && cur.state != "loading" {
            return MtStatus {
                state: "idle".to_string(),
                model_path: Some(p),
                gpu: None,
                error: None,
            };
        }
        cur
    }

    pub fn is_on_cpu(&self) -> bool {
        let cur = self.status.lock().unwrap();
        cur.state != "ready" || is_cpu_backend(cur.gpu.as_deref())
    }

    pub fn clear_live_queue(&self) {
        self.scheduler.clear_live_mt();
    }

    pub async fn unload(&self) {
        self.scheduler.clear_live_mt();
        *self.loaded_key.lock().unwrap() = String::new();
        if let Some(mut h) = self.worker.lock().await.take() {
            h.intentional_kill.store(true, Ordering::SeqCst);
            let _ = h.child.kill().await;
        }
        let s = self.store.load_settings();
        let p = self.store.find_model(&s, ModelKind::Mt);
        let next_state = if s.translate_to == "off" {
            "off"
        } else if p.is_none() {
            "no-model"
        } else {
            "idle"
        };
        self.set_status(MtStatus {
            state: next_state.to_string(),
            model_path: p,
            gpu: None,
            error: None,
        });
    }

    async fn call_worker(&self, mut payload: Value) -> Result<Value, String> {
        let id = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        payload["id"] = json!(id);
        let line = format!(
            "{}\n",
            serde_json::to_string(&payload).map_err(|e| e.to_string())?
        );

        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);

        {
            let mut guard = self.worker.lock().await;
            if guard.is_none() {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let mut cmd = Command::new(exe);
                cmd.arg("--mt-worker")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());

                #[cfg(target_os = "windows")]
                {
                    // CREATE_NO_WINDOW (0x08000000) | BELOW_NORMAL_PRIORITY_CLASS (0x00004000)
                    cmd.creation_flags(0x0800_4000);
                }

                let mut child = cmd
                    .spawn()
                    .map_err(|e| format!("翻訳ワーカーの起動に失敗しました: {}", e))?;
                let stdin = child.stdin.take().ok_or("worker stdin unavailable")?;
                let stdout = child.stdout.take().ok_or("worker stdout unavailable")?;
                let intentional_kill = Arc::new(AtomicBool::new(false));

                let pending_map = self.pending.clone();
                let loaded_key = self.loaded_key.clone();
                let worker_slot = self.worker.clone();
                let engine = self.clone();
                let killed_flag = intentional_kill.clone();

                tokio::spawn(async move {
                    let mut lines = BufReader::new(stdout).lines();
                    while let Ok(Some(l)) = lines.next_line().await {
                        let Ok(v) = serde_json::from_str::<Value>(&l) else {
                            continue;
                        };
                        let Some(resp_id) = v.get("id").and_then(Value::as_u64) else {
                            continue;
                        };
                        if let Some(waiter) = pending_map.lock().unwrap().remove(&resp_id) {
                            if v.get("ok").and_then(Value::as_bool) == Some(true) {
                                let _ = waiter.send(Ok(v));
                            } else {
                                let err = v
                                    .get("error")
                                    .and_then(Value::as_str)
                                    .unwrap_or("翻訳ワーカーエラー")
                                    .to_string();
                                let _ = waiter.send(Err(err));
                            }
                        }
                    }

                    // Worker exited
                    *loaded_key.lock().unwrap() = String::new();
                    let _ = worker_slot.lock().await.take();
                    let drained: Vec<_> = pending_map
                        .lock()
                        .unwrap()
                        .drain()
                        .map(|(_, tx)| tx)
                        .collect();
                    for tx in drained {
                        let _ = tx.send(Err("翻訳プロセスが終了しました".to_string()));
                    }
                    if !killed_flag.load(Ordering::SeqCst) {
                        let cur = engine.status.lock().unwrap().clone();
                        if cur.state == "ready" || cur.state == "loading" {
                            engine.set_status(MtStatus {
                                state: "error".to_string(),
                                error: Some("翻訳プロセスが終了しました".to_string()),
                                ..cur
                            });
                        }
                    }
                });

                *guard = Some(WorkerHandle {
                    child,
                    stdin,
                    intentional_kill,
                });
            }

            let h = guard.as_mut().unwrap();
            if let Err(e) = h.stdin.write_all(line.as_bytes()).await {
                self.pending.lock().unwrap().remove(&id);
                return Err(format!("翻訳ワーカーへの送信に失敗しました: {}", e));
            }
            let _ = h.stdin.flush().await;
        }

        rx.await
            .map_err(|_| "翻訳ワーカーからの応答がありません".to_string())?
    }

    pub async fn ensure_loaded(&self) -> Result<(), String> {
        let _gate = self.load_gate.lock().await;
        let s = self.store.load_settings();
        let Some(p) = self.store.find_model(&s, ModelKind::Mt) else {
            return Err("翻訳モデルがありません".to_string());
        };
        let key = format!("{}|{}", p, s.threads);
        if *self.loaded_key.lock().unwrap() == key && self.worker.lock().await.is_some() {
            return Ok(());
        }

        self.set_status(MtStatus {
            state: "loading".to_string(),
            model_path: Some(p.clone()),
            gpu: None,
            error: None,
        });

        match self
            .call_worker(json!({
                "type": "load",
                "modelPath": p,
                "threads": s.threads,
            }))
            .await
        {
            Ok(v) => {
                let gpu = v
                    .get("gpu")
                    .and_then(Value::as_str)
                    .unwrap_or("cpu")
                    .to_string();
                *self.loaded_key.lock().unwrap() = key;
                self.set_status(MtStatus {
                    state: "ready".to_string(),
                    model_path: Some(p),
                    gpu: Some(gpu),
                    error: None,
                });
                self.scheduler.poke();
                Ok(())
            }
            Err(e) => {
                self.set_status(MtStatus {
                    state: "error".to_string(),
                    model_path: Some(p),
                    gpu: None,
                    error: Some(e.clone()),
                });
                Err(e)
            }
        }
    }

    pub async fn translate_live(&self, text: String, to: String) -> Result<LiveMtResult, String> {
        if text.trim().is_empty() {
            return Ok(LiveMtResult::Skipped);
        }
        let this = self.clone();
        let to_clone = to.clone();
        match self
            .scheduler
            .enqueue_mt_live(move || async move {
                let st = this.store.load_settings();
                if st.translate_to != to_clone
                    || this.store.find_model(&st, ModelKind::Mt).is_none()
                {
                    return Ok::<Option<String>, String>(None);
                }
                this.ensure_loaded().await?;
                let v = this
                    .call_worker(json!({
                        "type": "translate",
                        "text": text,
                        "to": to_clone,
                    }))
                    .await?;
                Ok(Some(
                    v.get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                ))
            })
            .await
        {
            JobResult::Skipped => Ok(LiveMtResult::Skipped),
            JobResult::Ok {
                value,
                wait_ms,
                run_ms,
            } => match value? {
                None => Ok(LiveMtResult::Skipped),
                Some(t) if t.is_empty() => Ok(LiveMtResult::Skipped),
                Some(t) => Ok(LiveMtResult::Ok {
                    text: t,
                    wait_ms,
                    run_ms,
                }),
            },
        }
    }

    pub async fn translate(&self, text: String, to: String) -> Result<String, String> {
        if text.trim().is_empty() {
            return Ok(String::new());
        }
        let this = self.clone();
        self.scheduler
            .enqueue_mt_offline(move || async move {
                this.ensure_loaded().await?;
                let v = this
                    .call_worker(json!({
                        "type": "translate",
                        "text": text,
                        "to": to,
                    }))
                    .await?;
                Ok(v.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::reads_as;

    #[test]
    fn recognizes_text_already_in_the_target_language() {
        assert!(reads_as("部品は明日届く予定です。", "ja"));
        assert!(!reads_as("The parts arrive tomorrow.", "ja"));
        assert!(!reads_as("今天上午会议取消了。", "ja"));
        assert!(reads_as("今天上午会议取消了。", "zh-hans"));
        assert!(!reads_as("会議は中止です。", "zh-hant"));
        assert!(reads_as("오늘 회의는 취소되었습니다.", "ko"));
        assert!(reads_as("The bridge was weakened.", "en"));
        assert!(!reads_as("Die Besprechung wurde heute abgesagt.", "en"));
        assert!(!reads_as("La reunión de hoy se ha cancelado.", "en"));
        assert!(!reads_as("Dat is een goed idee, of niet?", "en"));
        assert!(!reads_as("部品は明日届きます。", "en"));
    }
}
