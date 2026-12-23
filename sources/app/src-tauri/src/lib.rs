mod db;
mod error;
mod placeholder;
mod prelude;
mod project;
mod setting;
mod task;
mod task_set;
mod terminal;

use tauri::webview::PageLoadEvent;
use tauri::Manager;
#[cfg(target_os = "macos")]
use tauri::TitleBarStyle;
use tauri_specta::{collect_commands, collect_events, Builder};

use crate::placeholder::placeholder_commands::*;
use crate::project::project_commands::*;
use crate::setting::setting_commands::*;
use crate::task::task_commands::*;
use crate::task_set::session::task_set_session_commands::*;
use crate::task_set::session::task_set_session_events::*;
use crate::task_set::task_set_commands::*;
use crate::terminal::terminal_commands::*;
use crate::terminal::terminal_events::*;

fn specta_builder() -> Builder<tauri::Wry> {
	Builder::<tauri::Wry>::new()
		// The frontend checks the { status: "ok" | "error" } results of the commands
		.error_handling(tauri_specta::ErrorHandlingMode::Result)
		.commands(collect_commands![
			setting_initialize,
			setting_get_default,
			setting_update_one,
			project_create,
			project_get_all,
			project_get_one,
			project_get_last_opened,
			project_open,
			project_update_one,
			project_delete_one,
			terminal_create,
			terminal_shell_write,
			terminal_attach,
			terminal_detach,
			terminal_acknowledge_output,
			terminal_get_one_info,
			terminal_get_many_info,
			terminal_shell_resize,
			terminal_close,
			placeholder_create,
			placeholder_get_many,
			placeholder_get_one,
			placeholder_update_one,
			placeholder_delete_one,
			task_create,
			task_build_empty_task_clone,
			task_clone,
			task_get_one,
			task_get_many_info,
			task_update_one,
			task_delete_one,
			task_start_one,
			task_restart_one,
			task_stop_one,
			task_set_create,
			task_set_get_one,
			task_set_get_many_info,
			task_set_update_one,
			task_set_delete_one,
			task_set_start_one,
			task_set_restart_one,
			task_set_restart_one_failed,
			task_set_stop_one,
			task_set_session_get_many,
			task_set_session_get_one
		])
		.events(collect_events![
			TerminalClosedEvent,
			TerminalCreatedEvent,
			TerminalUpdatedEvent,
			TerminalShellStatusChangedEvent,
			TaskSetSessionStartedEvent,
			TaskSetSessionFinishedEvent,
			TaskSetSessionUpdatedEvent
		])
}

#[cfg(any(debug_assertions, test))]
const BINDINGS_PATH: &str = "../app/utils/tauriBindings.ts";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
	let builder = specta_builder();

	#[cfg(debug_assertions)]
	builder
		.export(specta_typescript::Typescript::default(), BINDINGS_PATH)
		.expect("Failed to export typescript bindings");

	let app_builder = tauri::Builder::default();

	#[cfg(not(debug_assertions))]
	let app_builder = app_builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
		let _ = app.get_webview_window("main").expect("no main window").set_focus();
	}));

	app_builder
		.plugin(
			tauri_plugin_log::Builder::new()
				.clear_targets()
				.level(log::LevelFilter::Debug)
				.level_for("sqlx", log::LevelFilter::Warn)
				.target(tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout))
				.target(tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
					file_name: Some("sast".to_string()),
				}))
				.build(),
		)
		.plugin(tauri_plugin_updater::Builder::new().build())
		.plugin(tauri_plugin_process::init())
		.plugin(tauri_plugin_opener::init())
		.plugin(tauri_plugin_os::init())
		.invoke_handler(builder.invoke_handler())
		.on_page_load(|_, payload| {
			if payload.event() == PageLoadEvent::Started {
				terminal::terminal_service::page_loaded();
			}
		})
		.setup(move |app| {
			builder.mount_events(app)?;
			terminal::terminal_events::forward_to_frontend(app.handle().clone());

			if let Some(window) = app.get_webview_window("main") {
				#[cfg(any(target_os = "windows", target_os = "linux"))]
				{
					window.set_decorations(false).ok();
				}

				#[cfg(target_os = "macos")]
				{
					window.set_decorations(true).ok();
					window.set_title_bar_style(TitleBarStyle::Overlay).ok();
					window.set_title("").ok();
				}
			}

			app.handle().plugin(db::init_sqlx())?;

			#[cfg(target_os = "windows")]
			std::thread::spawn(terminal::shell::shell_conpty::warm_up);

			Ok(())
		})
		.run(tauri::generate_context!())
		.expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
	/// Regenerates the TypeScript bindings without starting the app: cargo test export_bindings
	#[test]
	fn export_bindings() {
		super::specta_builder()
			.export(specta_typescript::Typescript::default(), super::BINDINGS_PATH)
			.expect("Failed to export typescript bindings");
	}
}
