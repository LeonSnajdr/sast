use crate::prelude::*;
use crate::terminal::terminal_actor::Terminal;
use crate::terminal::terminal_filters::TerminalFilter;
use crate::terminal::terminal_models::TerminalInfoModel;
use std::sync::LazyLock;
use tokio::sync::RwLock;
use uuid::Uuid;

// In creation order, the frontend shows the terminals in this order
static TERMINALS: LazyLock<RwLock<Vec<Terminal>>> = LazyLock::new(|| RwLock::new(Vec::new()));

pub async fn create_one(terminal: Terminal) {
	TERMINALS.write().await.push(terminal);
}

pub async fn get_one(id: &Uuid) -> Result<Terminal> {
	let terminals = TERMINALS.read().await;
	let terminal = terminals.iter().find(|terminal| terminal.id == *id).ok_or(Error::NotExists)?;

	Ok(terminal.clone())
}

pub async fn get_first(filter: &TerminalFilter) -> Option<Terminal> {
	let terminals = TERMINALS.read().await;

	terminals.iter().find(|terminal| matches_filter(&terminal.info(), filter)).cloned()
}

pub async fn get_many(filter: &TerminalFilter) -> Vec<Terminal> {
	let terminals = TERMINALS.read().await;

	terminals.iter().filter(|terminal| matches_filter(&terminal.info(), filter)).cloned().collect()
}

pub async fn get_one_info(id: &Uuid) -> Result<TerminalInfoModel> {
	let terminal = get_one(id).await?;

	Ok(terminal.info())
}

pub async fn get_many_info(filter: &TerminalFilter) -> Vec<TerminalInfoModel> {
	let terminals = TERMINALS.read().await;

	terminals.iter().map(Terminal::info).filter(|info| matches_filter(info, filter)).collect()
}

fn matches_filter(info: &TerminalInfoModel, filter: &TerminalFilter) -> bool {
	let matches_id = filter.id.is_none_or(|id| info.id == id);
	let matches_project_id = filter.project_id.is_none_or(|id| info.project_id == id);
	let matches_task_ids = filter
		.task_ids
		.as_ref()
		.is_none_or(|task_ids| info.task_id.is_some_and(|task_id| task_ids.contains(&task_id)));
	let matches_shell_status = filter
		.shell_status
		.as_ref()
		.is_none_or(|shell_status| shell_status.contains(&info.shell_status));

	matches_id && matches_project_id && matches_task_ids && matches_shell_status
}

pub async fn delete_one(id: &Uuid) {
	TERMINALS.write().await.retain(|terminal| terminal.id != *id);
}
