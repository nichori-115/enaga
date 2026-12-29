// Translates a part of the screen: choose an area, read its text, show it with the translation.
// macOS brings its own area selection; on Windows a still picture of each screen is laid over it to choose on.
// The text is read by a small model downloaded on first use. What Windows itself offers depends on the installed
// languages, and the Japanese one garbles English; the one in macOS takes 25 s when an app first uses it.
use crate::audio::check_screen_access;
use crate::commands::AppState;
use crate::ocr_layout::{blocks, table_cells, table_text, Block};
use crate::ocr_small::{Line, Picture, Reader};
use crate::store::{ModelKind, Slide, Store};
use crate::translate::reads_as;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

const RESULT: &str = "ocr";
const CHOOSER: &str = "snip-";
/// Rows of a table translated at once, next to its first row.
const TABLE_ROWS: usize = 8;

/// What the result window shows.
#[derive(Debug, Clone, Default, Serialize)]
pub struct View {
    /// "reading" | "model" | "translating" | "done" | "error" | "permission"
    pub phase: &'static str,
    /// The model being waited for in phase "model".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelKind>,
    pub blocks: Vec<Block>,
    pub to: String,
    /// A recording was in progress: the user can put the text into it. Never by itself, as it may have nothing to do with it.
    #[serde(rename = "canKeep")]
    pub can_keep: bool,
    pub kept: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default)]
struct Inner {
    /// Each capture gets a number; an older one stops when a newer one starts.
    job: u64,
    choosing: bool,
    /// The recording in progress when the shortcut was pressed, and its length then.
    pressed: Option<(String, f64)>,
    /// The same for the text being shown.
    recording: Option<(String, f64)>,
    keep: bool,
    /// The main window was hidden to choose, and has to come back.
    main_hidden: bool,
    view: View,
    shots: Vec<Picture>,
}

#[derive(Clone, Default)]
pub struct ScreenText {
    inner: Arc<Mutex<Inner>>,
}

enum Source {
    File(PathBuf),
    Picture(Picture),
}

/// The own one can be forced on macOS, to test there what Windows does.
fn uses_own_chooser() -> bool {
    cfg!(not(target_os = "macos")) || std::env::var("ENAGA_SNIP").is_ok_and(|v| v == "own")
}

impl ScreenText {
    /// The shortcut or the button. Pressed again while choosing, it cancels.
    pub fn start(&self, app: &AppHandle) {
        let job = {
            let mut i = self.inner.lock().unwrap();
            if i.choosing {
                drop(i);
                if uses_own_chooser() {
                    self.chosen(app, None);
                }
                return;
            }
            i.choosing = true;
            i.pressed = app.state::<AppState>().store.recording_now();
            i.job += 1;
            i.job
        };
        let (this, app) = (self.clone(), app.clone());
        tauri::async_runtime::spawn(async move {
            if check_screen_access() != "granted" {
                this.inner.lock().unwrap().choosing = false;
                this.show(
                    &app,
                    job,
                    View {
                        phase: "permission",
                        ..Default::default()
                    },
                );
                return;
            }
            this.hide_own_windows(&app);
            let res = if uses_own_chooser() {
                this.open_chooser(&app).await
            } else {
                this.choose_with_macos(&app, job).await
            };
            if let Err(e) = res {
                app.state::<AppState>()
                    .store
                    .log_line(&format!("screen capture failed: {}", e));
                this.close_chooser(&app);
                this.show_main(&app);
                this.show(
                    &app,
                    job,
                    View {
                        phase: "error",
                        error: Some(format!("画面を取り込めませんでした（{}）", e)),
                        ..Default::default()
                    },
                );
            }
        });
    }

    async fn choose_with_macos(&self, app: &AppHandle, job: u64) -> Result<(), String> {
        let path = std::env::temp_dir().join(format!("enaga-{}-{}.png", std::process::id(), job));
        let done = tokio::process::Command::new("/usr/sbin/screencapture")
            .args(["-i", "-x", "-t", "png"])
            .arg(&path)
            .status()
            .await;
        self.inner.lock().unwrap().choosing = false;
        done.map_err(|e| e.to_string())?;
        self.show_main(app);
        if path.exists() {
            self.run(app, job, Source::File(path)).await;
        } else {
            self.show_again(app);
        }
        Ok(())
    }

    /// Windows of the size of each screen, showing a still picture of it. They become visible when their page has drawn it.
    async fn open_chooser(&self, app: &AppHandle) -> Result<(), String> {
        let monitors = app.available_monitors().map_err(|e| e.to_string())?;
        // Give the hidden windows time to disappear from the screen.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let areas: Vec<_> = monitors
            .iter()
            .map(|m| {
                (
                    m.position().x,
                    m.position().y,
                    m.size().width,
                    m.size().height,
                )
            })
            .collect();
        let shots = tauri::async_runtime::spawn_blocking(move || {
            areas
                .iter()
                .enumerate()
                .map(|(n, &(x, y, w, h))| screen_picture(n, x, y, w as usize, h as usize))
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|e| e.to_string())??;
        if shots.is_empty() {
            return Err("no screen".into());
        }
        self.inner.lock().unwrap().shots = shots;
        for (n, m) in monitors.iter().enumerate() {
            let w = WebviewWindowBuilder::new(
                app,
                format!("{CHOOSER}{n}"),
                WebviewUrl::App("snip.html".into()),
            )
            .title("Enaga")
            .decorations(false)
            .shadow(false)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .background_color(Color(0, 0, 0, 0xff))
            .build()
            .map_err(|e| e.to_string())?;
            // Twice: moving to a screen with another scale changes the size.
            for _ in 0..2 {
                w.set_position(*m.position()).map_err(|e| e.to_string())?;
                w.set_size(*m.size()).map_err(|e| e.to_string())?;
            }
        }
        // Without this, Enaga would stay hidden if the pages failed to load.
        let (this, app) = (self.clone(), app.clone());
        let job = self.inner.lock().unwrap().job;
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
            let waiting = {
                let i = this.inner.lock().unwrap();
                i.choosing && i.job == job
            };
            let shown = app
                .webview_windows()
                .iter()
                .any(|(l, w)| l.starts_with(CHOOSER) && w.is_visible().unwrap_or(false));
            if waiting && !shown {
                app.state::<AppState>()
                    .store
                    .log_line("screen chooser did not appear");
                this.chosen(&app, None);
            }
        });
        Ok(())
    }

    fn close_chooser(&self, app: &AppHandle) {
        {
            let mut i = self.inner.lock().unwrap();
            i.choosing = false;
            i.shots.clear();
        }
        for (label, w) in app.webview_windows() {
            if label.starts_with(CHOOSER) {
                let _ = w.destroy();
            }
        }
    }

    /// The area as parts (0 to 1) of the screen with this number, or None if cancelled.
    fn chosen(&self, app: &AppHandle, area: Option<(usize, [f64; 4])>) {
        let (job, picture) = {
            let i = self.inner.lock().unwrap();
            (i.job, area.and_then(|(n, a)| cut(i.shots.get(n)?, a)))
        };
        self.close_chooser(app);
        self.show_main(app);
        match picture {
            Some(p) => {
                let (this, app) = (self.clone(), app.clone());
                tauri::async_runtime::spawn(async move {
                    this.run(&app, job, Source::Picture(p)).await
                });
            }
            None => self.show_again(app),
        }
    }

    /// What is to be translated is usually behind them.
    fn hide_own_windows(&self, app: &AppHandle) {
        if let Some(w) = app.get_webview_window(RESULT) {
            let _ = w.hide(); // comes back with the next result, or if nothing is chosen
        }
        if let Some(w) = app.get_webview_window("main") {
            if w.is_visible().unwrap_or(false)
                && !w.is_minimized().unwrap_or(false)
                && w.hide().is_ok()
            {
                self.inner.lock().unwrap().main_hidden = true;
            }
        }
    }

    fn show_main(&self, app: &AppHandle) {
        let hidden = std::mem::take(&mut self.inner.lock().unwrap().main_hidden);
        if let (true, Some(w)) = (hidden, app.get_webview_window("main")) {
            let _ = w.show();
        }
    }

    fn show_again(&self, app: &AppHandle) {
        if let Some(w) = app.get_webview_window(RESULT) {
            let _ = w.show();
        }
    }

    /// Changes what the window shows, opening it if needed. False if a newer capture has taken over.
    fn show(&self, app: &AppHandle, job: u64, mut view: View) -> bool {
        {
            let mut i = self.inner.lock().unwrap();
            if i.job != job {
                return false;
            }
            view.can_keep = i.recording.is_some();
            view.kept = i.keep;
            i.view = view.clone();
        }
        if let Some(w) = app.get_webview_window(RESULT) {
            let _ = w.emit_to(RESULT, "ocr:view", view.clone());
            if !w.is_visible().unwrap_or(true) {
                let _ = w.show();
                let _ = w.set_focus();
            }
            return true;
        }
        let made = WebviewWindowBuilder::new(app, RESULT, WebviewUrl::App("ocr.html".into()))
            .title("画面の翻訳 - Enaga")
            .inner_size(560.0, 600.0)
            .min_inner_size(360.0, 240.0)
            .always_on_top(true)
            .background_color(Color(0x1c, 0x1d, 0x24, 0xff))
            .visible(false)
            .build();
        match made {
            Ok(w) => {
                keep_on_screen(&w);
                crate::follow_theme(&w);
                let _ = w.show();
                let _ = w.set_focus();
                let this = self.clone();
                w.on_window_event(move |e| {
                    if matches!(e, tauri::WindowEvent::Destroyed) {
                        this.inner.lock().unwrap().job += 1; // nobody waits for the rest
                    }
                });
                true
            }
            Err(e) => {
                app.state::<AppState>()
                    .store
                    .log_line(&format!("result window: {}", e));
                false
            }
        }
    }

    async fn run(&self, app: &AppHandle, job: u64, source: Source) {
        let st = app.state::<AppState>().inner().clone();
        let to = match st.store.load_settings().translate_to.as_str() {
            "off" | "" => "ja".to_string(),
            t => t.to_string(),
        };
        let mut view = View {
            phase: "reading",
            to: to.clone(),
            ..Default::default()
        };
        let fail = |view: View, e: String| {
            st.store
                .log_line(&format!("screen translation failed: {}", e));
            self.show(
                app,
                job,
                View {
                    phase: "error",
                    model: None,
                    error: Some(e),
                    ..view
                },
            );
        };
        {
            let mut i = self.inner.lock().unwrap();
            if i.job == job {
                i.recording = i.pressed.take();
                i.keep = false;
            }
        }
        match self.read(app, job, &st, source, &view).await {
            Ok(Some((lines, ms))) => {
                view.blocks = blocks(lines);
                st.store.log_line(&format!(
                    "screen text: {} blocks read in {} ms",
                    view.blocks.len(),
                    ms
                ));
            }
            Ok(None) => return,
            Err(e) => return fail(view, e),
        }

        let todo: Vec<usize> = (0..view.blocks.len())
            .filter(|&i| needs_translation(&view.blocks[i], &to))
            .collect();
        if !todo.is_empty()
            && st
                .store
                .find_model(&st.store.load_settings(), ModelKind::Mt)
                .is_none()
        {
            if !self.show(
                app,
                job,
                View {
                    phase: "model",
                    model: Some(ModelKind::Mt),
                    ..view.clone()
                },
            ) {
                return;
            }
            if let Err(e) = st.dl.download(ModelKind::Mt).await {
                return fail(
                    view,
                    format!("翻訳モデルをダウンロードできませんでした。{}", e),
                );
            }
            let _ = app.emit("mt:status", st.mt.get_status());
        }
        view.phase = "translating";
        let start = std::time::Instant::now();
        for i in todo {
            if !self.show(app, job, view.clone()) {
                return;
            }
            match translated(|t| st.mt.translate(t, to.clone()), &view.blocks[i].cells).await {
                Ok(tr) => view.blocks[i].tr = Some(tr),
                Err(e) => return fail(view, format!("翻訳できませんでした。{}", e)),
            }
        }
        view.phase = "done";
        st.store.log_line(&format!(
            "screen text: translated in {} ms",
            start.elapsed().as_millis()
        ));
        // Asked for while it was being translated: now with the translation.
        if self.show(app, job, view) && self.inner.lock().unwrap().keep {
            if let Err(e) = self.keep(&st.store) {
                st.store
                    .log_line(&format!("translation not saved to the recording: {}", e));
            }
        }
    }

    /// Puts the text being shown into the recording.
    fn keep(&self, store: &Store) -> Result<View, String> {
        let (job, id, at, blocks) = {
            let mut i = self.inner.lock().unwrap();
            let (id, at) = i
                .recording
                .clone()
                .ok_or("録音中に読み取った文字ではありません")?;
            if i.view.blocks.is_empty() {
                return Err("文字がありません".into());
            }
            // First of all, so that a translation that ends right now is not missed.
            i.keep = true;
            i.view.kept = true;
            (i.job, id, at, i.view.blocks.clone())
        };
        let res = store.update_meta(&id, |m| m.put_slide(Slide { at, blocks }));
        let mut i = self.inner.lock().unwrap();
        if res.is_err() && i.job == job {
            i.keep = false;
            i.view.kept = false;
        }
        res.map(|_| i.view.clone())
    }

    async fn read(
        &self,
        app: &AppHandle,
        job: u64,
        st: &AppState,
        source: Source,
        view: &View,
    ) -> Result<Option<(Vec<Line>, u128)>, String> {
        let _remove = match &source {
            Source::File(p) => Some(RemoveLater(p.clone())),
            _ => None,
        };
        if !self.show(app, job, view.clone()) {
            return Ok(None);
        }
        let mut files = Vec::new();
        for kind in [ModelKind::OcrFind, ModelKind::Ocr] {
            let find = || st.store.find_model(&st.store.load_settings(), kind);
            if find().is_none() {
                if !self.show(
                    app,
                    job,
                    View {
                        phase: "model",
                        model: Some(kind),
                        ..view.clone()
                    },
                ) {
                    return Ok(None);
                }
                st.dl.download(kind).await.map_err(|e| {
                    format!("文字を読むモデルをダウンロードできませんでした。{}", e)
                })?;
            }
            files.push(PathBuf::from(
                find().ok_or("文字を読むモデルが壊れています。もう一度お試しください")?,
            ));
        }
        if !self.show(app, job, view.clone()) {
            return Ok(None);
        }
        tauri::async_runtime::spawn_blocking(move || {
            let picture = match source {
                Source::File(p) => read_png(&p)?,
                Source::Picture(p) => p,
            };
            // Loaded for each use: it takes some milliseconds, and the memory is free again afterwards.
            let start = std::time::Instant::now();
            let lines = Reader::load(&files[0], &files[1])?.lines(&picture)?;
            Ok::<_, String>((lines, start.elapsed().as_millis()))
        })
        .await
        .map_err(|e| e.to_string())?
        .map(Some)
    }
}

struct RemoveLater(PathBuf);
impl Drop for RemoveLater {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn needs_translation(b: &Block, to: &str) -> bool {
    let text = b
        .cells
        .iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    text.chars().any(char::is_alphabetic) && !reads_as(&text, to)
}

async fn translated<F: std::future::Future<Output = Result<String, String>>>(
    ask: impl Fn(String) -> F,
    cells: &[Vec<String>],
) -> Result<Vec<Vec<String>>, String> {
    if cells.len() == 1 && cells[0].len() == 1 {
        return Ok(vec![vec![ask(cells[0][0].clone()).await?]]);
    }
    // As a whole, the words of a table explain each other: "Due" above dates is a deadline.
    let mut out: Vec<Vec<String>> = Vec::new();
    for part in cells[1..].chunks(TABLE_ROWS) {
        let with_head: Vec<Vec<String>> = std::iter::once(&cells[0]).chain(part).cloned().collect();
        if let Some(rows) = table_cells(&ask(table_text(&with_head)).await?, &with_head) {
            out.extend(rows.into_iter().skip(usize::from(!out.is_empty())));
            continue;
        }
        let skip = usize::from(!out.is_empty());
        for row in with_head.iter().skip(skip) {
            let one = std::slice::from_ref(row);
            if let Some(rows) = table_cells(&ask(table_text(one)).await?, one) {
                out.extend(rows);
                continue;
            }
            let mut r = Vec::new();
            for c in row {
                r.push(if c.chars().any(char::is_alphabetic) {
                    ask(c.clone()).await?
                } else {
                    c.clone()
                });
            }
            out.push(r);
        }
    }
    Ok(out)
}

fn cut(p: &Picture, [x0, y0, x1, y1]: [f64; 4]) -> Option<Picture> {
    let at = |v: f64, n: usize| (v.clamp(0.0, 1.0) * n as f64).round() as usize;
    let (x0, y0, x1, y1) = (at(x0, p.w), at(y0, p.h), at(x1, p.w), at(y1, p.h));
    if x1 < x0 + 4 || y1 < y0 + 4 {
        return None;
    }
    let rgb = (y0..y1)
        .flat_map(|y| &p.rgb[(y * p.w + x0) * 3..(y * p.w + x1) * 3])
        .copied()
        .collect();
    Some(Picture {
        w: x1 - x0,
        h: y1 - y0,
        rgb,
    })
}

fn read_png(path: &Path) -> Result<Picture, String> {
    let mut d = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(path).map_err(|e| e.to_string())?,
    ));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = d.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("picture too large")?];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let n = info.color_type.samples();
    let rgb = buf[..info.buffer_size()]
        .chunks_exact(n)
        .flat_map(|c| {
            if n >= 3 {
                [c[0], c[1], c[2]]
            } else {
                [c[0]; 3]
            }
        })
        .collect();
    Ok(Picture {
        w: info.width as usize,
        h: info.height as usize,
        rgb,
    })
}

/// What is on the screen now. Position and size are in physical pixels.
#[cfg(target_os = "windows")]
fn screen_picture(_n: usize, x: i32, y: i32, w: usize, h: usize) -> Result<Picture, String> {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let mem = CreateCompatibleDC(screen);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w as i32;
        info.bmiHeader.biHeight = -(h as i32); // top row first
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(
            screen,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        let mut res = Err("BitBlt failed".to_string());
        if !bmp.is_null() && !bits.is_null() {
            let old = SelectObject(mem, bmp);
            if BitBlt(
                mem,
                0,
                0,
                w as i32,
                h as i32,
                screen,
                x,
                y,
                SRCCOPY | CAPTUREBLT,
            ) != 0
            {
                GdiFlush();
                let px = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
                res = Ok(Picture {
                    w,
                    h,
                    rgb: px
                        .chunks_exact(4)
                        .flat_map(|c| [c[2], c[1], c[0]])
                        .collect(),
                });
            }
            SelectObject(mem, old);
            DeleteObject(bmp);
        }
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        res
    }
}

/// Only used to test the own chooser on a Mac.
#[cfg(not(target_os = "windows"))]
fn screen_picture(n: usize, _x: i32, _y: i32, _w: usize, _h: usize) -> Result<Picture, String> {
    let path = std::env::temp_dir().join(format!("enaga-{}-screen{}.png", std::process::id(), n));
    let _remove = RemoveLater(path.clone());
    std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", &format!("-D{}", n + 1)])
        .arg(&path)
        .status()
        .map_err(|e| e.to_string())?;
    read_png(&path)
}

// ---------- commands ----------

#[tauri::command]
pub fn ocr_start(app: AppHandle, state: State<'_, AppState>) {
    state.screen_text.start(&app);
}

#[tauri::command]
pub fn ocr_view(state: State<'_, AppState>) -> View {
    state.screen_text.inner.lock().unwrap().view.clone()
}

#[tauri::command]
pub fn ocr_keep(state: State<'_, AppState>) -> Result<View, String> {
    state.screen_text.keep(&state.store)
}

/// The main window explains what to do when a model cannot be downloaded.
#[tauri::command]
pub fn ocr_help(app: AppHandle, kind: ModelKind) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.set_focus();
        let _ = app.emit("dl:help", kind);
    }
}

#[tauri::command(async)]
pub fn ocr_close(window: WebviewWindow) {
    if window.label() == RESULT {
        let _ = window.close();
    }
}

fn number(w: &WebviewWindow) -> Option<usize> {
    w.label().strip_prefix(CHOOSER)?.parse().ok()
}

/// Width and height (32 bit, little endian), then the pixels as RGBA.
#[tauri::command(async)]
pub fn snip_picture(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<tauri::ipc::Response, String> {
    let i = state.screen_text.inner.lock().unwrap();
    let p = number(&window)
        .and_then(|n| i.shots.get(n))
        .ok_or("no picture")?;
    let mut out = Vec::with_capacity(8 + p.w * p.h * 4);
    out.extend((p.w as u32).to_le_bytes());
    out.extend((p.h as u32).to_le_bytes());
    for &c in p.rgb.as_chunks::<3>().0 {
        out.extend([c[0], c[1], c[2], 255]);
    }
    Ok(tauri::ipc::Response::new(out))
}

#[tauri::command(async)]
pub fn snip_ready(window: WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

#[tauri::command(async)]
pub fn snip_done(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    area: Option<[f64; 4]>,
) {
    if state.screen_text.inner.lock().unwrap().choosing {
        state
            .screen_text
            .chosen(&app, area.and_then(|a| Some((number(&window)?, a))));
    }
}

/// The system places a new window without looking at the taskbar, which then covers the buttons on a small or enlarged screen.
fn keep_on_screen(w: &tauri::WebviewWindow) {
    let (Ok(Some(m)), Ok(at), Ok(outer), Ok(inner)) = (
        w.current_monitor(),
        w.outer_position(),
        w.outer_size(),
        w.inner_size(),
    ) else {
        return;
    };
    let area = m.work_area();
    let (x, width) = fitted(at.x, outer.width, area.position.x, area.size.width);
    let (y, height) = fitted(at.y, outer.height, area.position.y, area.size.height);
    if (width, height) != (outer.width, outer.height) {
        let frame = (
            outer.width.saturating_sub(inner.width),
            outer.height.saturating_sub(inner.height),
        );
        let _ = w.set_size(tauri::PhysicalSize::new(
            width.saturating_sub(frame.0),
            height.saturating_sub(frame.1),
        ));
    }
    if (x, y) != (at.x, at.y) {
        let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

/// Start and length of a window along one side of the screen, moved and only if needed shortened to fit.
fn fitted(at: i32, length: u32, area_at: i32, area_length: u32) -> (i32, u32) {
    let length = length.min(area_length);
    (
        at.clamp(area_at, area_at + (area_length - length) as i32),
        length,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_text_goes_into_a_recording_only_when_asked() {
        let dir = std::env::temp_dir().join(format!("enaga-keep-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        let m = store
            .create_recording(
                "mic",
                "ja",
                "audio.wav",
                crate::store::RecStatus::Recording,
                None,
            )
            .unwrap();
        let slides = || store.read_meta(&m.id).unwrap().slides;
        let t = ScreenText::default();
        let block = |tr: Option<&str>| Block {
            cells: vec![vec!["Sales".into()]],
            tr: tr.map(|t| vec![vec![t.into()]]),
        };
        t.inner.lock().unwrap().view.blocks = vec![block(None)];
        assert!(t.keep(&store).is_err(), "not read during a recording");
        t.inner.lock().unwrap().recording = Some((m.id.clone(), 12.5));
        assert!(slides().is_empty());
        assert!(t.keep(&store).unwrap().kept);
        t.inner.lock().unwrap().view.blocks = vec![block(Some("売上"))];
        t.keep(&store).unwrap();
        assert_eq!((slides().len(), slides()[0].at), (1, 12.5));
        assert_eq!(
            slides()[0].blocks[0].tr,
            Some(vec![vec!["売上".to_string()]])
        );
        t.inner.lock().unwrap().recording = Some(("gone".into(), 1.0));
        assert!(t.keep(&store).is_err() && !t.inner.lock().unwrap().keep);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_result_stays_clear_of_the_taskbar() {
        assert_eq!(fitted(100, 600, 0, 1000), (100, 600)); // fits: left where it is
        assert_eq!(fitted(200, 790, 0, 912), (122, 790)); // moved up
        assert_eq!(fitted(30, 790, 0, 720), (0, 720)); // too long: shortened
        assert_eq!(fitted(-1900, 700, -1920, 1920), (-1900, 700)); // a screen to the left
        assert_eq!(fitted(10, 600, 48, 1000), (48, 600)); // a taskbar at the top
    }

    #[test]
    fn cuts_the_chosen_area() {
        let p = Picture {
            w: 10,
            h: 10,
            rgb: (0..100u8).flat_map(|i| [i; 3]).collect(),
        };
        let c = cut(&p, [0.2, 0.1, 0.6, 0.5]).unwrap();
        assert_eq!((c.w, c.h, c.rgb[0], c.rgb[c.rgb.len() - 1]), (4, 4, 12, 45));
        assert!(cut(&p, [0.2, 0.1, 0.3, 0.9]).is_none());
        assert_eq!(cut(&p, [-1.0, 0.0, 2.0, 1.0]).unwrap().rgb.len(), 300);
    }

    #[test]
    fn leaves_text_in_the_target_language_and_numbers_alone() {
        let b = |t: &str| Block {
            cells: vec![vec![t.into()]],
            tr: None,
        };
        assert!(needs_translation(&b("At risk"), "ja"));
        assert!(!needs_translation(&b("リスクあり"), "ja"));
        assert!(!needs_translation(&b("8 % / 11"), "ja"));
    }

    #[tokio::test]
    async fn translates_a_table_in_parts_and_cell_by_cell_if_its_shape_is_lost() {
        let table: Vec<Vec<String>> = (0..20)
            .map(|r| vec![format!("a{r}"), "7".to_string()])
            .collect();
        let upper: Vec<Vec<String>> = table
            .iter()
            .map(|r| r.iter().map(|c| c.to_uppercase()).collect())
            .collect();
        assert_eq!(
            translated(|t| async move { Ok(t.to_uppercase()) }, &table)
                .await
                .unwrap(),
            upper
        );
        assert_eq!(
            translated(
                |t| async move { Ok(t.replace([' ', '|'], "").to_uppercase()) },
                &table[..3]
            )
            .await
            .unwrap(),
            upper[..3]
        );
        assert!(translated(|_| async { Err("x".to_string()) }, &table)
            .await
            .is_err());
    }

    /// Downloads 31 MB: cargo test -- --ignored reads_a_slide
    #[tokio::test]
    #[ignore]
    async fn reads_a_slide_with_the_downloaded_model() {
        let root = std::env::temp_dir().join(format!("enaga-ocr-test-{}", std::process::id()));
        let store = crate::store::Store::new(root.clone(), root.join("exe"));
        let dl = crate::download::Downloader::new(store.clone());
        let (a, b) = tokio::join!(dl.download(ModelKind::OcrFind), dl.download(ModelKind::Ocr));
        a.unwrap();
        b.unwrap();
        let find = |k| PathBuf::from(store.find_model(&store.load_settings(), k).unwrap());
        let reader = Reader::load(&find(ModelKind::OcrFind), &find(ModelKind::Ocr)).unwrap();
        let start = std::time::Instant::now();
        let lines = reader
            .lines(&read_png(Path::new("tests/slide.png")).unwrap())
            .unwrap();
        println!("read in {:?}", start.elapsed());
        let b = blocks(lines);
        assert_eq!(b.len(), 2, "{b:?}");
        assert_eq!(b[0].cells, [["Pilot schedule"]]);
        assert_eq!(
            b[1].cells[2],
            ["Data pipeline to the historian", "IT", "Nov 22", "At risk"]
        );
        assert_eq!(b[1].cells.len(), 5);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn takes_a_picture_of_the_screen() {
        let p = screen_picture(0, 0, 0, 320, 200).unwrap();
        assert_eq!(p.rgb.len(), 320 * 200 * 3);
    }
}
