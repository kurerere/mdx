#![deny(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod blocks;
mod code_lang;
mod default_editor;
mod doc_store;
mod document;
mod error;
mod export;
mod file_watcher;
mod find_replace;
mod folder_tree;
mod format;
mod history;
mod hit_test;
mod http_redirect;
mod i18n;
mod image_loader;
mod input;
mod link_rewrite;
mod math;
mod mermaid;
mod palette;
mod rich_md;
mod rich_paste;
#[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
mod scenes;
mod selection;
mod session;
mod settings;
mod shortcuts;
mod slash;
mod spellcheck;
mod table;
mod templates;
#[cfg(test)]
mod tests;
mod ui;
mod updater;
mod wikilink;
mod windows;
mod worker;
mod workspace_search;

use std::path::PathBuf;
use std::sync::Arc;

use rune::{App, AppIcon, AppSpec, Titlebar, set_app_icon_choice};

pub(crate) use app::{
    DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, MIN_WINDOW_SIZE, State, TITLEBAR_HEIGHT,
    handle_close_request, handle_quit_request, handle_window_placement, open_initial_paths,
    poll_app, startup_window_config,
};
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) use app::{handle_window_geometry, is_wayland_session};
pub(crate) use document::{COLLAPSE_LINE_COUNT, COLLAPSED_CODE_HEIGHT, DocumentMode, OpenDocument};
pub(crate) use hit_test::hit_test_rich_edit;
#[cfg(test)]
pub(crate) use tests::TEST_SAMPLE;
#[cfg(test)]
pub(crate) use ui::kit;
pub(crate) use ui::{APP_ICON_DARK_PNG, APP_ICON_LIGHT_PNG, horizontal_rule, vertical_rule, view};

fn is_headless_cli() -> bool {
    std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--snap" | "--tree" | "--tree-at" | "--scene" | "--script" | "--headless" | "--check"
        )
    })
}

fn main() {
    let headless = is_headless_cli();
    if !headless && !rune::single_instance(windows::SINGLE_INSTANCE_ID) {
        return;
    }

    settings::register_bundled_fonts();
    let _ = set_app_icon_choice(AppIcon::Pair {
        light: APP_ICON_LIGHT_PNG.to_vec(),
        dark: APP_ICON_DARK_PNG.to_vec(),
    });
    let startup_config = if !headless {
        settings::default_config_path().map(|path| {
            let loaded = settings::load_config_from(&path);
            (path, loaded)
        })
    } else {
        None
    };
    let (initial_window_size, initial_window_maximized) = startup_window_config(
        startup_config
            .as_ref()
            .and_then(|(_, loaded)| loaded.as_loaded()),
    );

    #[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
    let scenes = scenes::app_scenes();
    #[cfg(not(any(debug_assertions, test, feature = "dev-scenes")))]
    let scenes = &[];

    let mut app = App::new(AppSpec::<State> {
        scenes,
        families: (settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT),
        min_size: Some(MIN_WINDOW_SIZE),
        poll: Some(poll_app),
        ..AppSpec::new("mdx", initial_window_size, State::default, view)
    })
    .centered()
    .maximized(initial_window_maximized)
    .titlebar(Titlebar::new(TITLEBAR_HEIGHT))
    .turn_scope_with_key(windows::enter_window_turn, windows::leave_window_turn)
    .on_key_capture(input::handle_key)
    .on_focus(windows::handle_window_focus)
    .on_placement(handle_window_placement)
    .on_close_request(handle_close_request)
    .on_quit_request(handle_quit_request)
    .on_close(windows::handle_window_close)
    .on_quit(|s, _| {
        s.flush_document_saves_sync();
        s.flush_clean_shutdown_session_sync();
        s.flush_config_sync();
        rune::release_instance();
    });

    #[cfg(all(unix, not(target_os = "macos")))]
    if !headless && is_wayland_session() {
        app = app.on_window_geometry(handle_window_geometry);
    }

    if let Some((cfg_path, loaded_cfg)) = startup_config {
        app = app.init(move || {
            let mut state = State::default();
            state.apply_loaded_config(cfg_path, loaded_cfg, None);
            state
        });
    }

    if !headless {
        let handle = app.handle();
        let window_app_handle = handle.clone();
        app = app
            .keep_running()
            .on_open_files(windows::handle_open_files)
            .on_open_args(windows::handle_open_args)
            .on_reopen(windows::handle_reopen)
            .on_window(move |win_handle| {
                let key = win_handle.key().to_owned();
                let wh = win_handle.clone();
                window_app_handle.update(move |s, _| {
                    if key == windows::PRIMARY_WINDOW_KEY || s.window_meta.contains_key(&key) {
                        s.window_meta.entry(key).or_default().handle = Some(wh);
                    }
                });
            });
        let bind_handle = handle.clone();
        let primary_handle = handle.clone();
        let fetch_handle = handle.clone();
        let current_exe = std::env::current_exe().ok();
        let initial_paths: Vec<PathBuf> = rune::extra_args().iter().map(PathBuf::from).collect();
        handle.update(move |s, tx| {
            s.default_editor_backend = Arc::new(default_editor::SystemDefaultEditorBackend);
            s.primary_handle = Some(primary_handle);
            s.updater.bind_runtime(bind_handle, current_exe);
            settings::apply_fonts(&s.appearance, tx);
            let current_ver = updater::current_app_version();
            match s.consume_startup_changelog(&current_ver) {
                updater::StartupChangelogAction::ShowImmediate(changelog) => {
                    s.updater.show_changelog(changelog, tx);
                }
                updater::StartupChangelogAction::FetchRemoteTag {
                    from_version,
                    version,
                    tag,
                } => {
                    updater::spawn_changelog_fetch(fetch_handle, from_version, version, tag);
                }
                updater::StartupChangelogAction::None => {}
            }
            s.restore_startup_session(tx);
            if !initial_paths.is_empty() {
                open_initial_paths(s, &initial_paths);
            }
            s.reconcile_file_watcher();
        });
        updater::spawn_startup_cleanup();
        updater::spawn_startup_check(handle);
    }

    app.run();
}
