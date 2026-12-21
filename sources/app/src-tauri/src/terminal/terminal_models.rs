use crate::terminal::shell::shell_contracts::ShellSizeContract;
use crate::terminal::terminal_enums::TerminalShellStatus;
use crate::terminal::terminal_output::TerminalOutputSegment;
use uuid::Uuid;

pub struct TerminalOpenModel {
	pub history: Vec<TerminalOutputSegment>,
	pub history_size: ShellSizeContract,
	pub shell_size: ShellSizeContract,
	pub columns_resizable: bool,
}

#[derive(Clone)]
pub struct TerminalInfoModel {
	pub id: Uuid,
	pub project_id: Uuid,
	pub task_id: Option<Uuid>,
	pub task_set_id: Option<Uuid>,
	pub name: String,
	pub shell_status: TerminalShellStatus,
}
