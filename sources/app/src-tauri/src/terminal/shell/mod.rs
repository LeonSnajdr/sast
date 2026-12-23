#[cfg(target_os = "windows")]
pub mod shell_conpty;
pub mod shell_contracts;
pub mod shell_enums;

use crate::terminal::shell::shell_contracts::{ShellSizeContract, ShellSpawnContract};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, NativePtySystem, PtySize, PtySystem};
use std::io::{ErrorKind, Read, Write};
use std::sync::{mpsc, Arc, Condvar, Mutex};

const READ_BUFFER_LEN: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ShellExit {
	pub success: bool,
	pub code: u32,
	pub message: String,
}

/// The pseudo terminal of a running shell
struct Pty {
	master: Box<dyn MasterPty + Send>,
	writer: mpsc::Sender<Vec<u8>>,
}

pub struct ShellProcess {
	/// None once the shell exited
	pty: Option<Pty>,
	killer: Box<dyn ChildKiller + Send + Sync>,
	output_gate: Arc<OutputGate>,
	columns_resizable: bool,
	#[cfg(unix)]
	process_id: Option<libc::pid_t>,
}

/// Pauses the reading, the pseudo terminal then blocks the shell
#[derive(Default)]
struct OutputGate {
	paused: Mutex<bool>,
	changed: Condvar,
}

impl OutputGate {
	fn set_paused(&self, paused: bool) {
		*self.paused.lock().unwrap() = paused;
		self.changed.notify_all();
	}

	fn wait(&self) {
		let paused = self.paused.lock().unwrap();
		drop(self.changed.wait_while(paused, |paused| *paused).unwrap());
	}
}

impl ShellProcess {
	/// Blocks. The callbacks run on background threads in no fixed order.
	pub fn spawn(
		spawn_contract: &ShellSpawnContract,
		size: &ShellSizeContract,
		mut on_output: impl FnMut(String) + Send + 'static,
		on_output_end: impl FnOnce() + Send + 'static,
		on_exit: impl FnOnce(ShellExit) + Send + 'static,
	) -> Result<Self, String> {
		let pair = NativePtySystem::default()
			.openpty(Self::pty_size(size))
			.map_err(|error| format!("Failed to open a pseudo terminal: {error:#}"))?;

		let mut reader = pair.master.try_clone_reader().map_err(|error| format!("Failed to read the shell: {error:#}"))?;
		let mut writer = pair.master.take_writer().map_err(|error| format!("Failed to write to the shell: {error:#}"))?;

		let mut child = pair
			.slave
			.spawn_command(Self::build_command(spawn_contract))
			.map_err(|error| format!("Failed to start the shell: {error:#}"))?;
		let killer = child.clone_killer();

		#[cfg(unix)]
		let process_id = child.process_id().map(|id| id as libc::pid_t);

		drop(pair.slave);

		let (writer_sender, writer_receiver) = mpsc::channel::<Vec<u8>>();

		// Blocks while the shell does not read
		std::thread::spawn(move || {
			for bytes in writer_receiver {
				if let Err(error) = writer.write_all(&bytes).and_then(|_| writer.flush()) {
					log::warn!("Shell writing failed: {error}");
					break;
				}
			}
		});

		let output_gate = Arc::new(OutputGate::default());
		let reader_gate = Arc::clone(&output_gate);

		#[cfg(target_os = "windows")]
		let reply_sender = writer_sender.clone();

		std::thread::spawn(move || {
			let mut buffer = vec![0u8; READ_BUFFER_LEN];
			let mut incomplete_output = Vec::new();
			#[cfg(target_os = "windows")]
			let mut startup_queries = shell_conpty::ConptyStartupQueries::new();

			loop {
				reader_gate.wait();

				let len = match reader.read(&mut buffer) {
					Ok(0) => break,
					Ok(len) => len,
					Err(error) if error.kind() == ErrorKind::Interrupted => continue,
					Err(error) => {
						log::warn!("Shell reading failed: {error}");
						break;
					}
				};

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

			if !incomplete_output.is_empty() {
				on_output(String::from_utf8_lossy(&incomplete_output).to_string());
			}

			on_output_end();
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
			pty: Some(Pty {
				master: pair.master,
				writer: writer_sender,
			}),
			killer,
			output_gate,
			columns_resizable: Self::columns_resizable(),
			#[cfg(unix)]
			process_id,
		})
	}

	pub fn write(&self, bytes: Vec<u8>) {
		if let Some(pty) = &self.pty {
			let _ = pty.writer.send(bytes);
		}
	}

	pub fn resize(&self, size: &ShellSizeContract) {
		let Some(pty) = &self.pty else { return };
		let mut pty_size = Self::pty_size(size);

		if !self.columns_resizable {
			if let Ok(current_size) = pty.master.get_size() {
				pty_size.cols = current_size.cols;
			}
		}

		if let Err(error) = pty.master.resize(pty_size) {
			log::warn!("Shell resizing failed: {error:#}");
		}
	}

	pub fn set_output_paused(&self, paused: bool) {
		self.output_gate.set_paused(paused);
	}

	/// Terminates the shell on Windows and asks it to exit with SIGHUP on Unix
	pub fn kill(&mut self) {
		#[cfg(unix)]
		if let Some(group) = self.pty.as_ref().and_then(|pty| pty.master.process_group_leader()).filter(|group| *group > 1) {
			unsafe { libc::killpg(group, libc::SIGHUP) };
		}

		let _ = self.killer.kill();
	}

	/// Kills what ignored `kill`. Windows needs nothing, closing the pseudo terminal already terminates its processes.
	pub fn kill_forcefully(&self) {
		#[cfg(unix)]
		for process_id in self.session_process_ids() {
			unsafe { libc::kill(process_id, libc::SIGKILL) };
		}
	}

	/// Whether processes outlive the pseudo terminal, on Windows they cannot
	pub fn has_processes(&self) -> bool {
		#[cfg(unix)]
		return !self.session_process_ids().is_empty();

		#[cfg(not(unix))]
		return false;
	}

	/// The shell leads its own session, background jobs belong to it as well
	#[cfg(unix)]
	fn session_process_ids(&self) -> Vec<libc::pid_t> {
		let Some(session) = self.process_id else { return Vec::new() };
		let Ok(output) = std::process::Command::new("ps").args(["-A", "-o", "pid="]).output() else {
			return Vec::new();
		};

		String::from_utf8_lossy(&output.stdout)
			.split_whitespace()
			.filter_map(|id| id.parse().ok())
			.filter(|id| unsafe { libc::getsid(*id) } == session)
			.collect()
	}

	/// Windows ends the processes that are still attached. The output ends once they are gone.
	pub fn close_pty(&mut self) {
		// Can block on Windows
		let pty = self.pty.take();
		std::thread::spawn(move || drop(pty));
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

	/// Not with the built-in ConPTY, see conpty/README.md
	pub fn columns_resizable() -> bool {
		#[cfg(target_os = "windows")]
		return shell_conpty::is_shipped_conpty_available();

		#[cfg(not(target_os = "windows"))]
		return true;
	}

	/// Leaves the bytes of a character that is cut off at the end for the next chunk
	fn take_complete_text(bytes: &mut Vec<u8>) -> String {
		let incomplete_len = match bytes.utf8_chunks().last() {
			Some(chunk) if std::str::from_utf8(chunk.invalid()).is_err_and(|error| error.error_len().is_none()) => chunk.invalid().len(),
			_ => 0,
		};

		let rest = bytes.split_off(bytes.len() - incomplete_len);
		let text = String::from_utf8_lossy(bytes).to_string();
		*bytes = rest;

		text
	}
}

impl Drop for ShellProcess {
	fn drop(&mut self) {
		// Lets the reader thread end
		self.output_gate.set_paused(false);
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

	#[test]
	fn keeps_incomplete_characters_after_invalid_bytes() {
		let mut bytes = vec![0xff, 0xe2, 0x82];

		assert_eq!(ShellProcess::take_complete_text(&mut bytes), "\u{fffd}");

		bytes.push(0xac);

		assert_eq!(ShellProcess::take_complete_text(&mut bytes), "€");
	}
}
