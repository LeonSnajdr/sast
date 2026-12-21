#[cfg(target_os = "windows")]
pub mod shell_conpty;
pub mod shell_contracts;
pub mod shell_enums;
pub mod shell_events;

use crate::terminal::shell::shell_contracts::{ShellSizeContract, ShellSpawnContract};
use crate::terminal::shell::shell_enums::ShellKillReason;
use crate::terminal::shell::shell_events::{ShellInputEvent, ShellOutputEvent, ShellOutputEventData};
use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use std::sync::Arc;
use tokio::sync::mpsc::{channel, Sender};
use tokio::sync::{oneshot, Mutex};
use tokio::time::{sleep, Duration};
use uuid::Uuid;

pub struct Shell {
	id: Uuid,
	terminal_sender: Arc<Sender<ShellOutputEvent>>,
	guard: Arc<Mutex<()>>,
	shell_sender: Arc<Mutex<Option<Sender<ShellInputEvent>>>>,
	kill_reason: Arc<Mutex<Option<ShellKillReason>>>,
}

impl Shell {
	pub async fn new(terminal_sender: Arc<Sender<ShellOutputEvent>>) -> Self {
		Self {
			id: Uuid::new_v4(),
			terminal_sender,
			guard: Arc::new(Mutex::new(())),
			shell_sender: Arc::new(Mutex::new(None)),
			kill_reason: Arc::new(Mutex::new(None)),
		}
	}

	pub async fn run(&self, spawn_contract: ShellSpawnContract, size: ShellSizeContract) {
		let pty_system = NativePtySystem::default();

		let pty_size = PtySize {
			rows: size.rows,
			cols: size.cols,
			..PtySize::default()
		};

		let pair = pty_system.openpty(pty_size).unwrap();

		let cmd = Self::build_command(&spawn_contract);

		let mut child = pair.slave.spawn_command(cmd).unwrap();
		let mut killer = child.clone_killer();

		drop(pair.slave);

		let reader = Arc::new(std::sync::Mutex::new(pair.master.try_clone_reader().unwrap()));
		let mut incomplete_output = Vec::new();
		let mut writer = pair.master.take_writer().unwrap();

		let (shell_sender, mut shell_receiver) = channel::<ShellInputEvent>(32);

		// Weak, the reader must not keep the channel open, it only ends once the writing thread dropped the pty
		#[cfg(target_os = "windows")]
		let reply_sender = shell_sender.downgrade();
		#[cfg(target_os = "windows")]
		let mut startup_queries = shell_conpty::ConptyStartupQueries::new();

		*self.shell_sender.lock().await = Some(shell_sender);

		let id_clone = self.id.clone();
		let terminal_sender = Arc::clone(&self.terminal_sender);
		tokio::spawn(async move {
			Self::send_output_event(&terminal_sender, ShellOutputEventData::Spawned).await;

			loop {
				let reader_clone = Arc::clone(&reader);
				let result = tokio::task::spawn_blocking(move || {
					let mut buffer = [0u8; 1024];
					match reader_clone.lock().unwrap().read(&mut buffer) {
						Ok(0) => None,
						Ok(n) => Some(buffer[..n].to_vec()),
						Err(_error) => None,
					}
				})
				.await
				.unwrap();

				match result {
					Some(bytes) => {
						incomplete_output.extend(bytes);
						let output = Self::take_complete_text(&mut incomplete_output);

						#[cfg(target_os = "windows")]
						let output = {
							let mut output = output;

							if let Some(reply) = startup_queries.answer(&mut output) {
								if let Some(reply_sender) = reply_sender.upgrade() {
									let _ = reply_sender.send(ShellInputEvent::Write(reply)).await;
								}
							}

							output
						};

						if !output.is_empty() {
							Self::send_output_event(&terminal_sender, ShellOutputEventData::Data(output)).await;
						}
					}
					None => break,
				}
			}

			log::info!("Shell {} read thread closed", id_clone);
		});

		let id_clone = self.id.clone();
		let force_kill = spawn_contract.force_kill;
		let columns_resizable = Self::columns_resizable();
		tokio::spawn(async move {
			while let Some(event) = shell_receiver.recv().await {
				match event {
					ShellInputEvent::Write(text) => {
						if let Err(e) = writer.write_all(text.as_bytes()) {
							log::error!("Shell {} failed writing to pty {:?}", id_clone, e);
							break;
						}
					}
					ShellInputEvent::Resize(resize_contract) => {
						let cols = if columns_resizable {
							resize_contract.cols
						} else {
							pair.master.get_size().unwrap().cols
						};

						pair.master
							.resize(PtySize {
								rows: resize_contract.rows,
								cols,
								..PtySize::default()
							})
							.unwrap();
					}
					ShellInputEvent::Kill => {
						if force_kill {
							// Send ctrl+c to child to terminate the currently running process
							let ctrl_c: u8 = 3;
							if let Err(e) = writer.write_all(&[ctrl_c]) {
								log::error!("Shell {} force kill failed with error {:?}", id_clone, e);
							}

							sleep(Duration::from_millis(500)).await;
						}

						killer.kill().ok();
						break;
					}
				}
			}

			log::info!("Shell {} writing thread closed", id_clone);
		});

		let id_clone = self.id.clone();
		let terminal_sender = Arc::clone(&self.terminal_sender);
		let shell_sender = Arc::clone(&self.shell_sender);
		let guard = Arc::clone(&self.guard);
		let kill_reason = Arc::clone(&self.kill_reason);
		tokio::task::spawn(async move {
			let _guard = guard.lock().await;

			let exit_status = tokio::task::spawn_blocking(move || child.wait()).await.unwrap().unwrap();

			let mut shell_sender_lock = shell_sender.lock().await;
			if shell_sender_lock.is_some() {
				*shell_sender_lock = None;
			}

			let mut kill_reason_lock = kill_reason.lock().await;

			if kill_reason_lock.is_none() {
				if exit_status.success() {
					*kill_reason_lock = Some(ShellKillReason::Success);
				} else {
					*kill_reason_lock = Some(ShellKillReason::Error {
						code: exit_status.exit_code(),
						message: exit_status.to_string(),
					});
				}
			}

			let reason = kill_reason_lock.take().unwrap();

			Self::send_output_event(&terminal_sender, ShellOutputEventData::Killed(reason)).await;

			log::info!("Shell {} waiting thread closed", id_clone);
		});

		// workaround, that the lock of the guard is acquired in the thread before continue
		sleep(Duration::from_millis(100)).await;
	}

	async fn send_output_event(sender: &Sender<ShellOutputEvent>, data: ShellOutputEventData) {
		let (callback_sender, callback_receiver) = oneshot::channel();
		let _ = sender.send((data, callback_sender)).await;
		let _ = callback_receiver.await;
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

	pub async fn write(&self, data: String) {
		let _ = self.shell_sender.lock().await.as_mut().unwrap().send(ShellInputEvent::Write(data)).await;
	}

	pub async fn resize(&self, resize_contract: ShellSizeContract) {
		let _ = self
			.shell_sender
			.lock()
			.await
			.as_mut()
			.unwrap()
			.send(ShellInputEvent::Resize(resize_contract))
			.await;
	}

	pub async fn kill(&self, reason: ShellKillReason) {
		*self.kill_reason.lock().await = Some(reason);

		if let Some(shell_sender) = self.shell_sender.lock().await.as_mut() {
			let _ = shell_sender.send(ShellInputEvent::Kill).await;
		}

		self.wait().await;
	}

	pub async fn wait(&self) {
		let _ = self.guard.lock().await;
	}
}
