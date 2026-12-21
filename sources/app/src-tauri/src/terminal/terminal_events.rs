use crate::terminal::terminal_enums::TerminalShellStatus;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::LazyLock;
use tauri::AppHandle;
use tauri_specta::Event;
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Debug, Clone, Type, Event, Serialize, Deserialize)]
pub struct TerminalClosedEvent(pub Uuid);

#[derive(Debug, Clone, Type, Event, Serialize, Deserialize)]
pub struct TerminalCreatedEvent(pub TerminalCreatedEventData);

#[derive(Debug, Clone, Type, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalCreatedEventData {
	pub project_id: Uuid,
	pub id: Uuid,
	pub jump_into: bool,
}

#[derive(Debug, Clone, Type, Event, Serialize, Deserialize)]
pub struct TerminalUpdatedEvent(pub TerminalUpdatedEventData);

#[derive(Debug, Clone, Type, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalUpdatedEventData {
	pub project_id: Uuid,
	pub id: Uuid,
	pub jump_into: bool,
}

#[derive(Debug, Clone, Type, Event, Serialize, Deserialize)]
pub struct TerminalShellStatusChangedEvent(pub TerminalShellStatusChangedEventData);

#[derive(Debug, Clone, Type, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalShellStatusChangedEventData {
	pub project_id: Uuid,
	pub id: Uuid,
	pub status: TerminalShellStatus,
}

/// Changes of the terminals, independent of Tauri so other consumers than the frontend can follow them
#[derive(Debug, Clone)]
pub enum TerminalEvent {
	Created(TerminalCreatedEventData),
	Updated(TerminalUpdatedEventData),
	ShellStatusChanged(TerminalShellStatusChangedEventData),
	Closed(Uuid),
}

static EVENTS: LazyLock<broadcast::Sender<TerminalEvent>> = LazyLock::new(|| broadcast::channel(1024).0);

pub fn publish(event: TerminalEvent) {
	// Fails only without subscribers
	let _ = EVENTS.send(event);
}

pub fn subscribe() -> broadcast::Receiver<TerminalEvent> {
	EVENTS.subscribe()
}

/// Emits the terminal events to the frontend
pub fn forward_to_frontend(app_handle: AppHandle) {
	let mut receiver = subscribe();

	tauri::async_runtime::spawn(async move {
		loop {
			let result = match receiver.recv().await {
				Ok(TerminalEvent::Created(data)) => TerminalCreatedEvent(data).emit(&app_handle),
				Ok(TerminalEvent::Updated(data)) => TerminalUpdatedEvent(data).emit(&app_handle),
				Ok(TerminalEvent::ShellStatusChanged(data)) => TerminalShellStatusChangedEvent(data).emit(&app_handle),
				Ok(TerminalEvent::Closed(id)) => TerminalClosedEvent(id).emit(&app_handle),
				Err(broadcast::error::RecvError::Lagged(count)) => {
					log::warn!("{count} terminal events were not forwarded to the frontend");
					Ok(())
				}
				Err(broadcast::error::RecvError::Closed) => break,
			};

			if let Err(error) = result {
				log::warn!("Emitting a terminal event failed: {error}");
			}
		}
	});
}
