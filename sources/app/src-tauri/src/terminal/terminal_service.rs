use crate::prelude::*;
use crate::task::task_service;
use crate::task_set::task_set_service;
use crate::terminal::shell::shell_contracts::{ShellSizeContract, ShellSpawnContract};
use crate::terminal::shell::shell_enums::ShellKillReason;
use crate::terminal::terminal_actor::{OutputSubscriber, Terminal};
use crate::terminal::terminal_contracts::{TerminalCreateContract, TerminalInfoContract, TerminalOpenContract, TerminalRestartContract};
use crate::terminal::terminal_filters::TerminalFilter;
use crate::terminal::terminal_models::TerminalInfoModel;
use crate::terminal::terminal_repository;
use uuid::Uuid;

pub async fn create(create_contract: TerminalCreateContract, spawn_contract: Option<ShellSpawnContract>) -> Result<Uuid> {
	let terminal = Terminal::create(create_contract).await?;

	if let Some(spawn_contract) = spawn_contract {
		terminal.start(spawn_contract).await?;
	}

	Ok(terminal.id)
}

/// Waits until the shell exits, returns whether it did not fail
pub async fn create_blocking(create_contract: TerminalCreateContract, spawn_contract: ShellSpawnContract) -> Result<bool> {
	let terminal = Terminal::create(create_contract).await?;

	start_blocking(&terminal, spawn_contract).await
}

pub async fn attach(id: Uuid, subscriber_id: u32, subscriber: OutputSubscriber) -> Result<TerminalOpenContract> {
	let terminal = terminal_repository::get_one(&id).await?;

	let open_model = terminal.attach(subscriber_id, subscriber).await?;

	Ok(TerminalOpenContract::from(open_model))
}

pub async fn detach(id: Uuid, subscriber_id: u32) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.detach(subscriber_id).await
}

pub async fn close(id: Uuid) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.close().await
}

pub async fn shell_write(id: Uuid, data: String) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.write(data).await
}

pub async fn shell_resize(id: Uuid, resize_contract: ShellSizeContract) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.resize(resize_contract).await
}

pub async fn close_first(filter: &TerminalFilter) -> Result<()> {
	if let Some(terminal) = terminal_repository::get_first(filter).await {
		terminal.close().await?;
	}

	Ok(())
}

pub async fn close_many(filter: &TerminalFilter) -> Result<()> {
	for terminal in terminal_repository::get_many(filter).await {
		terminal.close().await?;
	}

	Ok(())
}

/// Kills the shells and marks the terminals as restarting, the ones that are not restarted can be closed afterwards
pub async fn restart_schedule(filter: &TerminalFilter) -> Result<()> {
	for terminal in terminal_repository::get_many(filter).await {
		terminal.kill(ShellKillReason::Restart).await?;
	}

	Ok(())
}

pub async fn restart_first_blocking(filter: &TerminalFilter, restart_contract: TerminalRestartContract, spawn_contract: ShellSpawnContract) -> Result<bool> {
	let Some(terminal) = terminal_repository::get_first(filter).await else {
		return Ok(true);
	};

	terminal.update(restart_contract).await?;
	start_blocking(&terminal, spawn_contract).await
}

pub async fn restart_first(filter: &TerminalFilter, restart_contract: TerminalRestartContract, spawn_contract: ShellSpawnContract) -> Result<()> {
	if let Some(terminal) = terminal_repository::get_first(filter).await {
		terminal.update(restart_contract).await?;
		terminal.start(spawn_contract).await?;
	}

	Ok(())
}

async fn start_blocking(terminal: &Terminal, spawn_contract: ShellSpawnContract) -> Result<bool> {
	// The terminal can be closed before its shell started
	let reason = terminal.run(spawn_contract).await.unwrap_or(ShellKillReason::Manually);

	Ok(!matches!(reason, ShellKillReason::Error { .. } | ShellKillReason::Manually))
}

pub async fn get_is_existing(filter: &TerminalFilter) -> bool {
	terminal_repository::get_first(filter).await.is_some()
}

pub async fn get_one_info(id: &Uuid) -> Result<TerminalInfoContract> {
	let terminal = terminal_repository::get_one_info(id).await?;

	to_info_contract(terminal).await
}

pub async fn get_many_info(filter: &TerminalFilter) -> Result<Vec<TerminalInfoContract>> {
	let mut terminal_infos = Vec::new();

	for terminal in terminal_repository::get_many_info(filter).await {
		terminal_infos.push(to_info_contract(terminal).await?);
	}

	Ok(terminal_infos)
}

async fn to_info_contract(terminal: TerminalInfoModel) -> Result<TerminalInfoContract> {
	let task = match terminal.task_id {
		Some(task_id) => Some(task_service::get_one_info(task_id).await?),
		None => None,
	};

	let task_set = match terminal.task_set_id {
		Some(task_set_id) => Some(task_set_service::get_one_info(task_set_id).await?),
		None => None,
	};

	Ok(TerminalInfoContract::from(terminal, task, task_set))
}
