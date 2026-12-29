pub mod asr;
pub mod audio;
pub mod autoselect;
pub mod commands;
pub mod download;
pub mod format;
pub mod held;
pub mod loudness;
pub mod models;
pub mod mt_worker;
pub mod ocr;
pub mod ocr_layout;
pub mod ocr_small;
pub mod outside;
pub mod scheduler;
pub mod sentences;
pub mod speakers;
pub mod store;
pub mod transcribe_ffi;
pub mod translate;
pub mod vcruntime;
mod wav;

use crate::asr::AsrEngine;
use crate::audio::AudioCaptureManager;
use crate::autoselect::AutoSelect;
use crate::commands::AppState;
use crate::download::Downloader;
use crate::ocr::ScreenText;
use crate::scheduler::ComputeScheduler;
use crate::speakers::Speakers;
use crate::store::Store;
use crate::translate::MtEngine;
use std::sync::Arc;
use tauri::window::Color;
use tauri::{Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

/// The page's own background (styles.css). macOS draws the title bar on it as well.
fn paper(theme: tauri::Theme) -> Color {
    match theme {
        tauri::Theme::Light => Color(0xfc, 0xfb, 0xf9, 0xff),
        _ => Color(0x19, 0x19, 0x1e, 0xff),
    }
}

/// Keeps the window behind the page light or dark, also when the system changes while it is open.
pub(crate) fn follow_theme(w: &tauri::WebviewWindow) {
    let _ = w.set_background_color(w.theme().ok().map(paper));
    let this = w.clone();
    w.on_window_event(move |e| {
        if let tauri::WindowEvent::ThemeChanged(t) = e {
            let _ = this.set_background_color(Some(paper(*t)));
        }
    });
}

pub fn run() {
    let store = Store::default();
    store.repair_interrupted();

    let scheduler = ComputeScheduler::default();
    let asr = AsrEngine::new(store.clone(), scheduler.clone());
    let mt = MtEngine::new(store.clone(), scheduler.clone());
    let dl = Downloader::new(store.clone());
    let audio = AudioCaptureManager::default();

    {
        let asr_cpu = asr.clone();
        let mt_cpu = mt.clone();
        scheduler.set_should_share_cpu(Arc::new(move || asr_cpu.is_on_cpu() && mt_cpu.is_on_cpu()));
    }

    let auto = AutoSelect::new(store.clone(), asr.clone(), mt.clone(), dl.clone());
    let app_state = AppState {
        speakers: Speakers::new(store.clone()),
        auto,
        store,
        asr,
        mt,
        dl,
        audio,
        screen_text: ScreenText::default(),
    };
    let cleanup_state = app_state.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        if shortcut.key == Code::KeyT {
                            app.state::<AppState>().screen_text.start(app);
                        } else {
                            let _ = app.emit("hotkey:toggle", ());
                        }
                    }
                })
                .build(),
        )
        .manage(app_state)
        .setup(|app| {
            let handle = app.handle().clone();
            let state = app.state::<AppState>().inner().clone();

            {
                let h = handle.clone();
                state.asr.set_status_listener(Arc::new(move |s| {
                    let _ = h.emit("asr:status", s);
                }));
            }
            {
                let h = handle.clone();
                state.mt.set_status_listener(Arc::new(move |s| {
                    let _ = h.emit("mt:status", s);
                }));
            }
            {
                let h = handle.clone();
                state.dl.set_listener(Arc::new(move |s| {
                    let _ = h.emit("dl:progress", s);
                }));
            }

            #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
            let mut win_builder =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("Enaga")
                    .inner_size(980.0, 640.0)
                    .min_inner_size(720.0, 420.0)
                    .background_color(Color(0x1c, 0x1d, 0x24, 0xff));

            #[cfg(target_os = "macos")]
            {
                win_builder = win_builder
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true);
            }

            let main = win_builder.build()?;
            follow_theme(&main);
            main.on_window_event({
                let h = handle.clone();
                move |e| {
                    // The app ends with its main window, not with the last one.
                    if matches!(e, tauri::WindowEvent::Destroyed) {
                        for (_, w) in h.webview_windows() {
                            let _ = w.destroy();
                        }
                    }
                }
            });

            // Command or Ctrl + Alt + R records, + T translates a part of the screen.
            #[cfg(target_os = "macos")]
            let mods = Modifiers::SUPER | Modifiers::ALT;
            #[cfg(not(target_os = "macos"))]
            let mods = Modifiers::CONTROL | Modifiers::ALT;
            let shortcut = Shortcut::new(Some(mods), Code::KeyR);
            let _ = app.global_shortcut().register(shortcut);
            if let Err(e) = app
                .global_shortcut()
                .register(Shortcut::new(Some(mods), Code::KeyT))
            {
                state
                    .store
                    .log_line(&format!("shortcut for screen translation: {}", e));
            }

            state.ensure_models(handle);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_platform,
            commands::settings_get,
            commands::outside_info,
            commands::settings_set,
            commands::asr_status,
            commands::asr_load,
            commands::asr_devices,
            commands::asr_pick_model,
            commands::asr_open_models_dir,
            commands::dl_state,
            commands::dl_start,
            commands::dl_open_in_browser,
            commands::dl_cancel,
            ocr::ocr_start,
            ocr::ocr_view,
            ocr::ocr_keep,
            ocr::ocr_help,
            ocr::ocr_close,
            ocr::snip_picture,
            ocr::snip_ready,
            ocr::snip_done,
            commands::mt_status,
            commands::mt_clear_live,
            commands::mt_set_target,
            commands::sys_screen_access,
            commands::sys_open_screen_settings,
            commands::app_log,
            commands::win_pin,
            commands::win_attention,
            commands::audio_list_mics,
            commands::audio_start,
            commands::audio_stop,
            commands::rec_list,
            commands::rec_get,
            commands::rec_begin,
            commands::rec_end,
            commands::rec_set_status,
            commands::rec_set_duration,
            commands::rec_clear_segments,
            commands::rec_rename,
            commands::rec_translate,
            commands::rec_set_redo,
            commands::rec_replace_segments,
            commands::rec_update_segment,
            commands::rec_set_details,
            commands::rec_minutes,
            commands::rec_save_minutes,
            commands::rec_delete_minutes,
            commands::rec_delete,
            commands::rec_delete_slide,
            commands::rec_omit_slides,
            commands::rec_read_audio,
            commands::rec_decode_audio,
            commands::rec_import,
            commands::rec_import_paths,
            commands::spk_feed,
            commands::asr_partial,
            commands::asr_live_segment,
            commands::mt_live,
            commands::asr_segment,
            commands::rec_export,
            commands::rec_export_audio,
            commands::rec_text,
            commands::rec_reveal,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Enaga Tauri application");

    app.run(move |_app_handle, event| {
        if matches!(event, RunEvent::Exit) {
            cleanup_state.audio.stop();
            cleanup_state.asr.unload();
            cleanup_state.speakers.unload();
            tauri::async_runtime::block_on(cleanup_state.mt.unload());
        }
    });
}
