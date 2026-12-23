use tauri::ipc::Channel;
use uuid::Uuid;

use crate::prelude::*;
use crate::terminal::shell::shell_contracts::{ShellSizeContract, ShellSpawnContract};
use crate::terminal::terminal_contracts::{TerminalCreateContract, TerminalInfoContract, TerminalOpenContract};
use crate::terminal::terminal_filters::TerminalFilter;
use crate::terminal::terminal_service;

#[tauri::command]
pub async fn terminal_create(create_contract: TerminalCreateContract, spawn_contract: Option<ShellSpawnContract>) -> Result<Uuid> {
	terminal_service::create(create_contract, spawn_contract).await
}

#[tauri::command]
pub async fn terminal_get_one_info(id: Uuid) -> Result<TerminalInfoContract> {
	terminal_service::get_one_info(&id).await
}

#[tauri::command]
pub async fn terminal_get_many_info(filter: TerminalFilter) -> Result<Vec<TerminalInfoContract>> {
	terminal_service::get_many_info(&filter).await
}

#[tauri::command]
pub async fn terminal_attach(id: Uuid, output: Channel<String>) -> Result<TerminalOpenContract> {
	let subscriber_id = output.id();

	terminal_service::attach(id, subscriber_id, Box::new(move |text| output.send(text.to_string()).is_ok())).await
}

#[tauri::command]
pub async fn terminal_detach(id: Uuid, output_id: u32) -> Result<()> {
	terminal_service::detach(id, output_id).await
}

/// Every subscriber has to acknowledge the output it processed, otherwise the shell is paused
#[tauri::command]
pub async fn terminal_acknowledge_output(id: Uuid, output_id: u32, len: u32) -> Result<()> {
	terminal_service::acknowledge_output(id, output_id, len as usize).await
}

#[tauri::command]
pub async fn terminal_close(id: Uuid) -> Result<()> {
	terminal_service::close(id).await;

	Ok(())
}

#[tauri::command]
pub async fn terminal_shell_write(id: Uuid, data: String) -> Result<()> {
	terminal_service::shell_write(id, data).await
}

#[tauri::command]
pub async fn terminal_shell_resize(id: Uuid, resize_contract: ShellSizeContract) -> Result<()> {
	terminal_service::shell_resize(id, resize_contract).await
}
