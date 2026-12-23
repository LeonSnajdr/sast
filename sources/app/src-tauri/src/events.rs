use crate::task_set::session::task_set_session_events::{TaskSetSessionFinishedEvent, TaskSetSessionStartedEvent, TaskSetSessionUpdatedEvent};
use crate::terminal::terminal_events::{
	TerminalClosedEvent, TerminalCreatedEvent, TerminalCreatedEventData, TerminalShellStatusChangedEvent, TerminalShellStatusChangedEventData,
	TerminalUpdatedEvent, TerminalUpdatedEventData,
};
use std::sync::LazyLock;
use tauri::AppHandle;
use tauri_specta::Event;
use tokio::sync::broadcast::{self, error::RecvError};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum AppEvent {
	TerminalCreated(TerminalCreatedEventData),
	TerminalUpdated(TerminalUpdatedEventData),
	TerminalShellStatusChanged(TerminalShellStatusChangedEventData),
	TerminalClosed(Uuid),
	TaskSetSessionStarted(Uuid),
	TaskSetSessionUpdated(Uuid),
	TaskSetSessionFinished(Uuid),
}

static EVENTS: LazyLock<broadcast::Sender<AppEvent>> = LazyLock::new(|| broadcast::channel(1024).0);

pub fn publish(event: AppEvent) {
	let _ = EVENTS.send(event);
}

pub fn subscribe() -> broadcast::Receiver<AppEvent> {
	EVENTS.subscribe()
}

pub fn forward_to_frontend(app_handle: AppHandle) {
	let mut receiver = subscribe();

	tauri::async_runtime::spawn(async move {
		loop {
			let result = match receiver.recv().await {
				Ok(event) => emit(event, &app_handle),
				Err(RecvError::Lagged(count)) => {
					log::warn!("{count} events were not forwarded to the frontend");
					continue;
				}
				Err(RecvError::Closed) => break,
			};

			if let Err(error) = result {
				log::warn!("Emitting an event failed: {error}");
			}
		}
	});
}

fn emit(event: AppEvent, app_handle: &AppHandle) -> tauri::Result<()> {
	match event {
		AppEvent::TerminalCreated(data) => TerminalCreatedEvent(data).emit(app_handle),
		AppEvent::TerminalUpdated(data) => TerminalUpdatedEvent(data).emit(app_handle),
		AppEvent::TerminalShellStatusChanged(data) => TerminalShellStatusChangedEvent(data).emit(app_handle),
		AppEvent::TerminalClosed(id) => TerminalClosedEvent(id).emit(app_handle),
		AppEvent::TaskSetSessionStarted(id) => TaskSetSessionStartedEvent(id).emit(app_handle),
		AppEvent::TaskSetSessionUpdated(id) => TaskSetSessionUpdatedEvent(id).emit(app_handle),
		AppEvent::TaskSetSessionFinished(id) => TaskSetSessionFinishedEvent(id).emit(app_handle),
	}
}
