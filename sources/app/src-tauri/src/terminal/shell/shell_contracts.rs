use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, PartialEq, Eq, Type, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellSizeContract {
	pub rows: u16,
	pub cols: u16,
}

impl Default for ShellSizeContract {
	fn default() -> Self {
		ShellSizeContract { rows: 25, cols: 150 }
	}
}

#[derive(Debug, Type, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellSpawnContract {
	pub working_dir: Option<String>,
	pub command: Option<String>,
	pub no_exit: bool,
	pub force_kill: bool,
}
