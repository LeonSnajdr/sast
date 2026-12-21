#[cfg(target_os = "windows")]
pub mod shell_conpty;
pub mod shell_contracts;
pub mod shell_enums;

use crate::terminal::shell::shell_contracts::{ShellSizeContract, ShellSpawnContract};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, NativePtySystem, PtySize, PtySystem};
use std::io::{Read, Write};
use std::sync::mpsc;

const READ_BUFFER_LEN: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ShellExit {
	pub success: bool,
	pub code: u32,
	pub message: String,
}

/// A shell running in a pseudo terminal. Dropping it closes the pseudo terminal, which can block on Windows.
pub struct ShellProcess {
	master: Box<dyn MasterPty + Send>,
	writer: mpsc::Sender<Vec<u8>>,
	killer: Box<dyn ChildKiller + Send + Sync>,
	columns_resizable: bool,
}

impl ShellProcess {
	/// Blocks until the shell is started, which can take a moment on Windows.
	/// `on_output` and `on_exit` are called from background threads, the output can still arrive after the exit.
	pub fn spawn(
		spawn_contract: &ShellSpawnContract,
		size: &ShellSizeContract,
		mut on_output: impl FnMut(String) + Send + 'static,
		on_exit: impl FnOnce(ShellExit) + Send + 'static,
	) -> Result<Self, String> {
		let pair = NativePtySystem::default()
			.openpty(Self::pty_size(size))
			.map_err(|error| format!("Failed to open a pseudo terminal: {error:#}"))?;

		let mut child = pair
			.slave
			.spawn_command(Self::build_command(spawn_contract))
			.map_err(|error| format!("Failed to start the shell: {error:#}"))?;
		let killer = child.clone_killer();

		drop(pair.slave);

		let mut reader = pair.master.try_clone_reader().map_err(|error| format!("Failed to read the shell: {error:#}"))?;
		let mut writer = pair.master.take_writer().map_err(|error| format!("Failed to write to the shell: {error:#}"))?;

		let (writer_sender, writer_receiver) = mpsc::channel::<Vec<u8>>();

		// Writing blocks while the shell does not read, so it gets its own thread
		std::thread::spawn(move || {
			for bytes in writer_receiver {
				if let Err(error) = writer.write_all(&bytes).and_then(|_| writer.flush()) {
					log::warn!("Shell writing failed: {error}");
					break;
				}
			}
		});

		#[cfg(target_os = "windows")]
		let reply_sender = writer_sender.clone();

		// Ends once the pseudo terminal is closed
		std::thread::spawn(move || {
			let mut buffer = vec![0u8; READ_BUFFER_LEN];
			let mut incomplete_output = Vec::new();
			#[cfg(target_os = "windows")]
			let mut startup_queries = shell_conpty::ConptyStartupQueries::new();

			while let Ok(len @ 1..) = reader.read(&mut buffer) {
				incomplete_output.extend_from_slice(&buffer[..len]);

				#[allow(unused_mut)]
				let mut output = Self::take_complete_text(&mut incomplete_output);

				#[cfg(target_os = "windows")]
				if let Some(reply) = startup_queries.answer(&mut output) {
					let _ = reply_sender.send(reply.into_bytes());
				}

				if !output.is_empty() {
					on_output(output);
				}
			}
		});

		std::thread::spawn(move || {
			let exit = match child.wait() {
				Ok(status) => ShellExit {
					success: status.success(),
					code: status.exit_code(),
					message: status.to_string(),
				},
				Err(error) => ShellExit {
					success: false,
					code: 1,
					message: format!("Failed to wait for the shell: {error}"),
				},
			};

			on_exit(exit);
		});

		Ok(Self {
			master: pair.master,
			writer: writer_sender,
			killer,
			columns_resizable: Self::columns_resizable(),
		})
	}

	pub fn write(&self, bytes: Vec<u8>) {
		let _ = self.writer.send(bytes);
	}

	pub fn resize(&self, size: &ShellSizeContract) {
		let mut pty_size = Self::pty_size(size);

		if !self.columns_resizable {
			if let Ok(current_size) = self.master.get_size() {
				pty_size.cols = current_size.cols;
			}
		}

		if let Err(error) = self.master.resize(pty_size) {
			log::warn!("Shell resizing failed: {error:#}");
		}
	}

	/// Terminates the shell on Windows and sends SIGHUP on Unix, the exit is reported through `on_exit`
	pub fn kill(&mut self) {
		let _ = self.killer.kill();
	}

	fn pty_size(size: &ShellSizeContract) -> PtySize {
		PtySize {
			rows: size.rows,
			cols: size.cols,
			..PtySize::default()
		}
	}

	fn build_command(spawn_contract: &ShellSpawnContract) -> CommandBuilder {
		let mut cmd;

		#[cfg(target_os = "windows")]
		{
			cmd = CommandBuilder::new("pwsh.exe");

			if let Some(working_dir) = &spawn_contract.working_dir {
				cmd.args(["-WorkingDirectory", working_dir.as_str()]);
			}

			if spawn_contract.no_exit {
				cmd.args(["-NoExit"]);
			}

			if let Some(command) = &spawn_contract.command {
				cmd.args(["-Command", command.as_str()]);
			}
		}

		#[cfg(not(target_os = "windows"))]
		{
			#[cfg(target_os = "linux")]
			let shell = "bash";
			#[cfg(not(target_os = "linux"))]
			let shell = "zsh";

			cmd = CommandBuilder::new(shell);
			cmd.env("TERM", "xterm-256color");

			if let Some(working_dir) = &spawn_contract.working_dir {
				cmd.cwd(working_dir);
			}

			match (&spawn_contract.command, spawn_contract.no_exit) {
				(Some(command), true) => {
					cmd.args(["-lic", &format!("{}\nexec {} -il", command, shell)]);
				}
				(Some(command), false) => {
					cmd.args(["-lic", command.as_str()]);
				}
				(None, _) => {
					cmd.args(["-il"]);
				}
			}
		}

		cmd
	}

	/*	NOTE: The ConPTY built into Windows cannot change the column count, it rewraps its own copy of the screen
		and gets out of sync with xterm.js, which duplicates or drops lines. Without the shipped ConPTY the columns
		stay fixed and only the rows follow the window size.
	*/
	pub fn columns_resizable() -> bool {
		#[cfg(target_os = "windows")]
		return shell_conpty::is_shipped_conpty_available();

		#[cfg(not(target_os = "windows"))]
		return true;
	}

	/// The output is read in chunks that can end in the middle of a character, its bytes stay behind for the next chunk
	fn take_complete_text(bytes: &mut Vec<u8>) -> String {
		let complete_len = match std::str::from_utf8(bytes) {
			Err(error) if error.error_len().is_none() => error.valid_up_to(),
			_ => bytes.len(),
		};

		let rest = bytes.split_off(complete_len);
		let text = String::from_utf8_lossy(bytes).to_string();
		*bytes = rest;

		text
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn keeps_incomplete_characters_for_the_next_chunk() {
		let mut bytes = "aä".as_bytes().to_vec();
		let last = bytes.pop().unwrap();

		assert_eq!(ShellProcess::take_complete_text(&mut bytes), "a");
		assert_eq!(bytes.len(), 1);

		bytes.push(last);

		assert_eq!(ShellProcess::take_complete_text(&mut bytes), "ä");
		assert!(bytes.is_empty());
	}
}
