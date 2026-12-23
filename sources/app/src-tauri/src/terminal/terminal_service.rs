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
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::task::JoinSet;
use uuid::Uuid;

static PAGE_LOAD: AtomicU64 = AtomicU64::new(0);

pub async fn create(create_contract: TerminalCreateContract, spawn_contract: Option<ShellSpawnContract>) -> Result<Uuid> {
	let terminal = Terminal::create(create_contract).await?;

	if let Some(spawn_contract) = spawn_contract {
		terminal.start(spawn_contract).await?;
	}

	Ok(terminal.id)
}

pub async fn start(id: Uuid, spawn_contract: ShellSpawnContract) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.start(spawn_contract).await
}

/// Returns whether the shell succeeded
pub async fn start_blocking(id: Uuid, spawn_contract: ShellSpawnContract) -> Result<bool> {
	let terminal = terminal_repository::get_one(&id).await?;

	run(&terminal, spawn_contract).await
}

pub async fn attach(id: Uuid, subscriber_id: u32, subscriber: OutputSubscriber) -> Result<TerminalOpenContract> {
	let page_load = PAGE_LOAD.load(Ordering::SeqCst);
	let terminal = terminal_repository::get_one(&id).await?;

	let open_model = terminal.attach(subscriber_id, page_load, subscriber).await?;

	// The page was possibly reloaded in the meantime
	let _ = terminal.detach_old_pages(PAGE_LOAD.load(Ordering::SeqCst)).await;

	Ok(TerminalOpenContract::from(open_model))
}

pub async fn detach(id: Uuid, subscriber_id: u32) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.detach(subscriber_id).await
}

/// A reloaded page cannot detach itself
pub fn page_loaded() {
	let page_load = PAGE_LOAD.fetch_add(1, Ordering::SeqCst) + 1;

	tauri::async_runtime::spawn(async move {
		for terminal in terminal_repository::get_many(&TerminalFilter::default()).await {
			// The terminal can be closed in the meantime
			let _ = terminal.detach_old_pages(page_load).await;
		}
	});
}

pub async fn acknowledge_output(id: Uuid, subscriber_id: u32, len: usize) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.acknowledge_output(subscriber_id, len).await
}

pub async fn close(id: Uuid) {
	if let Ok(terminal) = terminal_repository::get_one(&id).await {
		terminal.close().await;
	}
}

pub async fn shell_write(id: Uuid, data: String) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.write(data).await
}

pub async fn shell_resize(id: Uuid, resize_contract: ShellSizeContract) -> Result<()> {
	let terminal = terminal_repository::get_one(&id).await?;

	terminal.resize(resize_contract).await
}

pub async fn close_first(filter: &TerminalFilter) {
	if let Some(terminal) = terminal_repository::get_first(filter).await {
		terminal.close().await;
	}
}

pub async fn close_many(filter: &TerminalFilter) {
	for_each(filter, |terminal| async move { terminal.close().await }).await;
}

/// Closes the terminals that were scheduled for a restart but not restarted
pub async fn close_restarting(filter: &TerminalFilter) {
	for_each(filter, |terminal| async move { terminal.close_restarting().await }).await;
}

/// Kills the shells and marks the terminals as restarting
pub async fn restart_schedule(filter: &TerminalFilter) {
	for_each(filter, |terminal| async move { terminal.kill(ShellKillReason::Restart).await }).await;
}

/// Runs the action for all terminals at the same time, as it can take seconds until a shell is gone
async fn for_each<F: Future<Output = ()> + Send + 'static>(filter: &TerminalFilter, action: impl Fn(Terminal) -> F) {
	let actions: JoinSet<_> = terminal_repository::get_many(filter).await.into_iter().map(action).collect();

	actions.join_all().await;
}

pub async fn restart_first_blocking(filter: &TerminalFilter, restart_contract: TerminalRestartContract, spawn_contract: ShellSpawnContract) -> Result<bool> {
	let terminal = terminal_repository::get_first(filter).await.ok_or(Error::NotExists)?;

	terminal.update(restart_contract).await?;
	run(&terminal, spawn_contract).await
}

pub async fn restart_first(filter: &TerminalFilter, restart_contract: TerminalRestartContract, spawn_contract: ShellSpawnContract) -> Result<()> {
	let terminal = terminal_repository::get_first(filter).await.ok_or(Error::NotExists)?;

	terminal.update(restart_contract).await?;
	terminal.start(spawn_contract).await
}

async fn run(terminal: &Terminal, spawn_contract: ShellSpawnContract) -> Result<bool> {
	let reason = terminal.run(spawn_contract).await?;

	Ok(matches!(reason, ShellKillReason::Success))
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
