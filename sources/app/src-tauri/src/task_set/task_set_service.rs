use crate::prelude::*;
use crate::task_set::session::task_set_session_enums::{TaskSetSessionKind, TaskSetSessionTaskStatus};
use crate::task_set::session::task_set_session_service;
use crate::task_set::task::task_set_task_models::TaskSetTaskInfoModel;
use crate::task_set::task::{task_set_task_repository, task_set_task_service};
use crate::task_set::task_set_contracts::{TaskSetContract, TaskSetCreateContract, TaskSetInfoContract, TaskSetUpdateContract};
use crate::task_set::task_set_models::{TaskSetModel, TaskSetUpdateModel};
use crate::task_set::task_set_repository;
use crate::terminal::terminal_filters::TerminalFilter;
use crate::terminal::terminal_service;
use chrono::Utc;
use std::future::Future;
use tauri::AppHandle;
use uuid::Uuid;

pub async fn create(task_set_create_contract: TaskSetCreateContract) -> Result<Uuid> {
	let id = Uuid::new_v4();
	let date_created = Utc::now();
	let date_last_updated = Utc::now();

	let task_set_create_model = TaskSetModel::from_create_contract(id, date_created, date_last_updated, task_set_create_contract);

	task_set_repository::create(task_set_create_model).await?;

	Ok(id)
}

pub async fn get_one(id: Uuid) -> Result<TaskSetContract> {
	let task_set_model = task_set_repository::get_one(id).await?;

	let tasks = task_set_task_service::get_all_info(id).await?;

	let task_set_contract = TaskSetContract::from(tasks, task_set_model);

	Ok(task_set_contract)
}

pub async fn get_one_info(id: Uuid) -> Result<TaskSetInfoContract> {
	let task_set_info_model = task_set_repository::get_one_info(id).await?;
	let task_ids = task_set_task_repository::get_all_task_ids(id).await?;

	let task_set_info_contract = TaskSetInfoContract::from(task_set_info_model, task_ids);

	Ok(task_set_info_contract)
}

pub async fn get_many_info(project_id: Uuid) -> Result<Vec<TaskSetInfoContract>> {
	let task_set_info_models = task_set_repository::get_many_info(project_id).await?;

	let mut task_set_info_contracts = Vec::new();

	for task_set_info_model in task_set_info_models {
		let task_ids = task_set_task_repository::get_all_task_ids(task_set_info_model.id).await?;

		task_set_info_contracts.push(TaskSetInfoContract::from(task_set_info_model, task_ids));
	}

	Ok(task_set_info_contracts)
}

pub async fn update_one(task_set_update_contract: TaskSetUpdateContract) -> Result<()> {
	let date_last_updated = Utc::now();

	let (task_set_update_model, tasks) = TaskSetUpdateModel::from(date_last_updated, task_set_update_contract);

	task_set_task_service::create_or_replace(task_set_update_model.id, tasks).await?;

	task_set_repository::update_one(task_set_update_model).await?;

	Ok(())
}

pub async fn delete_one(id: Uuid) -> Result<()> {
	task_set_repository::delete_one(id).await?;

	Ok(())
}

pub async fn start_one(app_handle: AppHandle, project_id: Uuid, task_set_id: Uuid) -> Result<()> {
	let task_set_task_infos = task_set_task_repository::get_all_info(task_set_id).await?;

	let session_id = task_set_session_service::start(&app_handle, &project_id, &task_set_id, &task_set_task_infos, TaskSetSessionKind::Start).await?;

	let result = async {
		for task_set_task_info in task_set_task_infos {
			let start = start_task_set_task(&project_id, &session_id, &task_set_task_info);

			if !run_session_task(&app_handle, &session_id, &task_set_task_info.task_id, start).await? {
				break;
			}
		}

		Ok(())
	}
	.await;

	task_set_session_service::finish(&app_handle, &session_id).await?;

	result
}

pub async fn restart_one(app_handle: AppHandle, project_id: Uuid, task_set_id: Uuid) -> Result<()> {
	let task_set_task_infos = task_set_task_repository::get_all_info(task_set_id).await?;

	let session_id = task_set_session_service::start(&app_handle, &project_id, &task_set_id, &task_set_task_infos, TaskSetSessionKind::Restart).await?;

	restart_tasks(&app_handle, &project_id, &session_id, &task_set_task_infos).await?;

	Ok(())
}

pub async fn restart_one_failed(app_handle: AppHandle, project_id: Uuid, task_set_id: Uuid) -> Result<()> {
	let task_set_task_infos = task_set_task_repository::get_all_info(task_set_id).await?;

	let resume_task_id = task_set_session_service::get_resume_task_id(&task_set_id).await?.ok_or(Error::NotExists)?;

	let resume_index = task_set_task_infos
		.iter()
		.position(|task_set_task| task_set_task.task_id == resume_task_id)
		.ok_or(Error::NotExists)?;

	let session_id = task_set_session_service::start(&app_handle, &project_id, &task_set_id, &task_set_task_infos, TaskSetSessionKind::RestartFailed).await?;

	for task_set_task_info in task_set_task_infos[..resume_index].iter() {
		task_set_session_service::finish_task(&app_handle, &session_id, &task_set_task_info.task_id, TaskSetSessionTaskStatus::Reused).await?;
	}

	restart_tasks(&app_handle, &project_id, &session_id, &task_set_task_infos[resume_index..]).await?;

	Ok(())
}

async fn restart_tasks(app_handle: &AppHandle, project_id: &Uuid, session_id: &Uuid, task_set_task_infos: &[TaskSetTaskInfoModel]) -> Result<()> {
	let task_ids = task_set_task_infos.iter().map(|task_set_task| task_set_task.task_id).collect::<Vec<Uuid>>();

	let filter = TerminalFilter {
		task_ids: Some(task_ids),
		..TerminalFilter::default()
	};

	terminal_service::restart_schedule(&filter).await;

	let result = async {
		for task_set_task_info in task_set_task_infos {
			let task_filter = TerminalFilter {
				task_ids: Some(vec![task_set_task_info.task_id]),
				..TerminalFilter::default()
			};

			let restart = async {
				match restart_task_set_task(&task_filter, task_set_task_info).await {
					Err(Error::NotExists) => start_task_set_task(project_id, session_id, task_set_task_info).await,
					result => result,
				}
			};

			if !run_session_task(app_handle, session_id, &task_set_task_info.task_id, restart).await? {
				break;
			}
		}

		Ok(())
	}
	.await;

	terminal_service::close_restarting(&filter).await;
	task_set_session_service::finish(app_handle, session_id).await?;

	result
}

/// Returns whether the next task can start, the caller has to finish the session even after an error
async fn run_session_task(app_handle: &AppHandle, session_id: &Uuid, task_id: &Uuid, run: impl Future<Output = Result<bool>>) -> Result<bool> {
	if task_set_session_service::is_cancelled(session_id).await? {
		return Ok(false);
	}

	task_set_session_service::start_task(app_handle, session_id, task_id).await?;

	let mut result = run.await;

	// Errors are expected once the terminal was closed by stopping the task set
	if task_set_session_service::is_cancelled(session_id).await? {
		result = Ok(false);
	}

	let status = match result {
		Ok(true) => TaskSetSessionTaskStatus::Completed,
		_ => TaskSetSessionTaskStatus::Failed,
	};
	task_set_session_service::finish_task(app_handle, session_id, task_id, status).await?;

	result
}

async fn start_task_set_task(project_id: &Uuid, session_id: &Uuid, task_set_task_info: &TaskSetTaskInfoModel) -> Result<bool> {
	let create_contract = task_set_task_service::build_terminal_create_contract(project_id.clone(), &task_set_task_info).await?;
	let spawn_contract = task_set_task_service::build_shell_spawn_contract(&task_set_task_info).await?;

	let terminal_id = terminal_service::create(create_contract, None).await?;

	// Stopping closes the terminals that exist, this one was possibly created afterwards
	if task_set_session_service::is_cancelled(session_id).await? {
		terminal_service::close(terminal_id).await;
		return Ok(false);
	}

	if task_set_task_info.blocking {
		terminal_service::start_blocking(terminal_id, spawn_contract).await
	} else {
		terminal_service::start(terminal_id, spawn_contract).await.map(|_| true)
	}
}

async fn restart_task_set_task(filter: &TerminalFilter, task_set_task_info: &TaskSetTaskInfoModel) -> Result<bool> {
	let restart_contract = task_set_task_service::build_terminal_restart_contract(&task_set_task_info).await?;
	let spawn_contract = task_set_task_service::build_shell_spawn_contract(&task_set_task_info).await?;

	if task_set_task_info.blocking {
		terminal_service::restart_first_blocking(filter, restart_contract, spawn_contract).await
	} else {
		terminal_service::restart_first(filter, restart_contract, spawn_contract).await.map(|_| true)
	}
}

pub async fn stop_one(task_set_id: Uuid) -> Result<()> {
	let task_set_tasks = task_set_task_repository::get_all(task_set_id).await?;

	task_set_session_service::cancel(&task_set_id).await;

	let filter = TerminalFilter {
		task_ids: Some(task_set_tasks.iter().map(|task_set_task| task_set_task.task_id).collect()),
		..TerminalFilter::default()
	};

	terminal_service::close_many(&filter).await;

	Ok(())
}
