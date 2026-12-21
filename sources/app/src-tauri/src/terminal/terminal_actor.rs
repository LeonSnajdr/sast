use crate::prelude::*;
use crate::terminal::shell::shell_contracts::{ShellSizeContract, ShellSpawnContract};
use crate::terminal::shell::shell_enums::ShellKillReason;
use crate::terminal::shell::{ShellExit, ShellProcess};
use crate::terminal::terminal_contracts::{TerminalCreateContract, TerminalRestartContract};
use crate::terminal::terminal_enums::{TerminalHistoryPersistence, TerminalShellStatus};
use crate::terminal::terminal_events::{self, TerminalCreatedEventData, TerminalEvent, TerminalShellStatusChangedEventData, TerminalUpdatedEventData};
use crate::terminal::terminal_models::{TerminalInfoModel, TerminalOpenModel};
use crate::terminal::terminal_output::{OutputBuffer, OUTPUT_BUFFER_MAX_LEN};
use crate::terminal::terminal_repository;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

/// Time a running command gets to stop after ctrl+c before the shell is killed
const FORCE_KILL_DELAY: Duration = Duration::from_millis(500);

/// A killed shell that does not exit within this time is given up and treated as exited
const KILL_TIMEOUT: Duration = Duration::from_secs(5);

/// Receives the live output of a terminal, returns false once it is gone
pub type OutputSubscriber = Box<dyn Fn(&str) -> bool + Send>;

/// Counts the shells started in a terminal, a restarted terminal ignores the exit of its previous shell
type ShellGeneration = u64;

/*	NOTE: Every terminal is owned by its own task that handles one message after the other, so starting, killing
	and restarting cannot overlap. The task never waits for the shell, its exit arrives as a message as well.
*/
#[derive(Clone)]
pub struct Terminal {
	pub id: Uuid,
	sender: mpsc::Sender<Message>,
	info: watch::Receiver<TerminalInfoModel>,
}

enum Message {
	Start {
		spawn_contract: ShellSpawnContract,
		reply: StartReply,
	},
	Kill {
		reason: ShellKillReason,
		reply: oneshot::Sender<()>,
	},
	Close {
		reply: oneshot::Sender<()>,
	},
	Update(TerminalRestartContract),
	Write(String),
	Resize(ShellSizeContract),
	Attach {
		subscriber_id: u32,
		subscriber: OutputSubscriber,
		reply: oneshot::Sender<TerminalOpenModel>,
	},
	Detach {
		subscriber_id: u32,
	},
	Output(String),
	Exited {
		generation: ShellGeneration,
		exit: ShellExit,
	},
	ForceKill {
		generation: ShellGeneration,
	},
	KillTimeout {
		generation: ShellGeneration,
	},
}

enum StartReply {
	Started(oneshot::Sender<()>),
	Exited(oneshot::Sender<ShellKillReason>),
}

impl Terminal {
	pub async fn create(create_contract: TerminalCreateContract) -> Result<Terminal> {
		let id = Uuid::new_v4();
		let (sender, receiver) = mpsc::channel(256);

		let info = TerminalInfoModel {
			id,
			project_id: create_contract.project_id,
			task_id: create_contract.task_id,
			task_set_id: create_contract.task_set_id,
			name: create_contract.name.unwrap_or_else(default_name),
			shell_status: TerminalShellStatus::None,
		};
		let (info_sender, info_receiver) = watch::channel(info);

		let size = ShellSizeContract::default();
		let actor = Actor {
			id,
			sender: sender.clone(),
			receiver,
			info: info_sender,
			history_persistence: create_contract.history_persistence,
			output: OutputBuffer::new(size.clone(), OUTPUT_BUFFER_MAX_LEN),
			size,
			subscribers: Vec::new(),
			generation: 0,
			shell: None,
			pending_start: None,
			exit_waiters: Vec::new(),
			close_replies: Vec::new(),
		};

		let terminal = Terminal {
			id,
			sender,
			info: info_receiver,
		};

		terminal_repository::create_one(terminal.clone()).await;
		tokio::spawn(actor.run());

		terminal_events::publish(TerminalEvent::Created(TerminalCreatedEventData {
			project_id: create_contract.project_id,
			id,
			jump_into: create_contract.jump_into,
		}));

		Ok(terminal)
	}

	pub fn info(&self) -> TerminalInfoModel {
		self.info.borrow().clone()
	}

	/// Starts the shell, a running shell is killed first
	pub async fn start(&self, spawn_contract: ShellSpawnContract) -> Result<()> {
		self.request(|reply| Message::Start {
			spawn_contract,
			reply: StartReply::Started(reply),
		})
		.await
	}

	/// Starts the shell like `start` and waits until it is gone
	pub async fn run(&self, spawn_contract: ShellSpawnContract) -> Result<ShellKillReason> {
		self.request(|reply| Message::Start {
			spawn_contract,
			reply: StartReply::Exited(reply),
		})
		.await
	}

	/// Waits until the shell is gone, it is killed with the given reason if it is still running
	pub async fn kill(&self, reason: ShellKillReason) -> Result<()> {
		// A terminal that is gone has no shell anymore
		self.request(|reply| Message::Kill { reason, reply }).await.or(Ok(()))
	}

	/// Kills the shell and removes the terminal
	pub async fn close(&self) -> Result<()> {
		self.request(|reply| Message::Close { reply }).await.or(Ok(()))
	}

	pub async fn update(&self, restart_contract: TerminalRestartContract) -> Result<()> {
		self.send(Message::Update(restart_contract)).await
	}

	pub async fn write(&self, data: String) -> Result<()> {
		self.send(Message::Write(data)).await
	}

	pub async fn resize(&self, size: ShellSizeContract) -> Result<()> {
		self.send(Message::Resize(size)).await
	}

	/// Returns the output so far, everything after it goes to the subscriber until it is detached
	pub async fn attach(&self, subscriber_id: u32, subscriber: OutputSubscriber) -> Result<TerminalOpenModel> {
		self.request(|reply| Message::Attach {
			subscriber_id,
			subscriber,
			reply,
		})
		.await
	}

	pub async fn detach(&self, subscriber_id: u32) -> Result<()> {
		self.send(Message::Detach { subscriber_id }).await
	}

	async fn send(&self, message: Message) -> Result<()> {
		self.sender.send(message).await.map_err(|_| Error::NotExists)
	}

	async fn request<T>(&self, message: impl FnOnce(oneshot::Sender<T>) -> Message) -> Result<T> {
		let (reply, response) = oneshot::channel();
		self.send(message(reply)).await?;
		response.await.map_err(|_| Error::NotExists)
	}
}

fn default_name() -> String {
	"Terminal".to_string()
}

struct RunningShell {
	generation: ShellGeneration,
	process: ShellProcess,
	force_kill: bool,
	kill_reason: Option<ShellKillReason>,
	kill_replies: Vec<oneshot::Sender<()>>,
}

struct Actor {
	id: Uuid,
	sender: mpsc::Sender<Message>,
	receiver: mpsc::Receiver<Message>,
	info: watch::Sender<TerminalInfoModel>,
	history_persistence: TerminalHistoryPersistence,
	output: OutputBuffer,
	size: ShellSizeContract,
	subscribers: Vec<(u32, OutputSubscriber)>,
	generation: ShellGeneration,
	shell: Option<RunningShell>,
	/// Started once the running shell is gone, a newer start replaces it and answers its callers as well
	pending_start: Option<(ShellSpawnContract, Vec<StartReply>)>,
	/// Waiting for the running shell
	exit_waiters: Vec<oneshot::Sender<ShellKillReason>>,
	close_replies: Vec<oneshot::Sender<()>>,
}

enum Flow {
	Continue,
	Stop,
}

impl Actor {
	async fn run(mut self) {
		while let Some(message) = self.receiver.recv().await {
			if let Flow::Stop = self.handle(message).await {
				break;
			}
		}

		self.stop().await;
	}

	async fn handle(&mut self, message: Message) -> Flow {
		match message {
			Message::Start { spawn_contract, reply } => {
				let replies = match self.pending_start.take() {
					Some((_, mut replies)) => {
						replies.push(reply);
						replies
					}
					None => vec![reply],
				};

				if self.shell.is_some() {
					self.pending_start = Some((spawn_contract, replies));
					self.kill(ShellKillReason::Restart);
					return Flow::Continue;
				}

				return self.start(spawn_contract, replies).await;
			}
			Message::Kill { reason, reply } => match self.shell.as_mut() {
				Some(shell) => {
					shell.kill_replies.push(reply);
					self.kill(reason);
				}
				None => {
					// A shell that already exited is marked as restarting, so a task set can clean it up later
					if let ShellKillReason::Restart = reason {
						self.set_status(TerminalShellStatus::Restarting);
					}

					let _ = reply.send(());
				}
			},
			Message::Close { reply } => {
				self.close_replies.push(reply);

				if self.shell.is_none() {
					return Flow::Stop;
				}

				self.pending_start = None;
				self.kill(ShellKillReason::Manually);
			}
			Message::Update(restart_contract) => {
				self.history_persistence = restart_contract.history_persistence;
				self.info.send_modify(|info| {
					info.name = restart_contract.name.unwrap_or_else(default_name);
					info.task_set_id = restart_contract.task_set_id;
				});

				let info = self.info.borrow().clone();
				terminal_events::publish(TerminalEvent::Updated(TerminalUpdatedEventData {
					project_id: info.project_id,
					id: self.id,
					jump_into: restart_contract.jump_into,
				}));
			}
			Message::Write(data) => {
				if let Some(shell) = &self.shell {
					shell.process.write(data.into_bytes());
				}
			}
			Message::Resize(size) => {
				if size == self.size {
					return Flow::Continue;
				}

				if let Some(shell) = &self.shell {
					shell.process.resize(&size);
				}

				self.output.push_resize(size.clone());
				self.size = size;
			}
			Message::Attach {
				subscriber_id,
				subscriber,
				reply,
			} => {
				let open_model = TerminalOpenModel {
					history: self.output.segments(),
					history_size: self.output.start_size().clone(),
					shell_size: self.size.clone(),
					columns_resizable: ShellProcess::columns_resizable(),
				};

				if reply.send(open_model).is_ok() {
					self.subscribers.push((subscriber_id, subscriber));
				}
			}
			Message::Detach { subscriber_id } => self.subscribers.retain(|(id, _)| *id != subscriber_id),
			Message::Output(text) => {
				self.subscribers.retain(|(_, subscriber)| subscriber(&text));
				self.output.push_data(&text);
			}
			Message::Exited { generation, exit } => return self.exited(generation, exit).await,
			Message::ForceKill { generation } => {
				if let Some(shell) = self.shell.as_mut().filter(|shell| shell.generation == generation) {
					shell.process.kill();
				}
			}
			Message::KillTimeout { generation } => {
				if self.shell.as_ref().is_some_and(|shell| shell.generation == generation) {
					log::warn!("Terminal {} shell did not exit after it was killed", self.id);

					let exit = ShellExit {
						success: false,
						code: 1,
						message: "The shell did not exit after it was killed".to_string(),
					};

					return self.exited(generation, exit).await;
				}
			}
		}

		Flow::Continue
	}

	async fn start(&mut self, spawn_contract: ShellSpawnContract, replies: Vec<StartReply>) -> Flow {
		self.generation += 1;
		let generation = self.generation;

		let mut started_replies = Vec::new();
		for reply in replies {
			match reply {
				StartReply::Started(reply) => started_replies.push(reply),
				StartReply::Exited(reply) => self.exit_waiters.push(reply),
			}
		}

		let force_kill = spawn_contract.force_kill;
		let size = self.size.clone();

		let output_sender = self.sender.clone();
		let exit_sender = self.sender.clone();
		let spawn_result = tokio::task::spawn_blocking(move || {
			ShellProcess::spawn(
				&spawn_contract,
				&size,
				move |text| {
					let _ = output_sender.blocking_send(Message::Output(text));
				},
				move |exit| {
					let _ = exit_sender.blocking_send(Message::Exited { generation, exit });
				},
			)
		})
		.await
		.unwrap_or_else(|error| Err(format!("Starting the shell failed: {error}")));

		let flow = match spawn_result {
			Ok(process) => {
				log::info!("Terminal {} shell {} started", self.id, generation);

				self.shell = Some(RunningShell {
					generation,
					process,
					force_kill,
					kill_reason: None,
					kill_replies: Vec::new(),
				});
				self.set_status(TerminalShellStatus::Running);

				Flow::Continue
			}
			Err(message) => {
				log::error!("Terminal {} {}", self.id, message);

				self.output.push_data(&format!("\x1b[31m{message}\x1b[0m\r\n"));
				self.finish(ShellKillReason::Error { code: 1, message })
			}
		};

		// Answered once the status is up to date, so the callers see it
		for reply in started_replies {
			let _ = reply.send(());
		}

		flow
	}

	fn kill(&mut self, reason: ShellKillReason) {
		let Some(shell) = self.shell.as_mut() else {
			return;
		};

		// The first reason wins, a shell that is already being killed is not killed again
		if shell.kill_reason.is_some() {
			return;
		}

		shell.kill_reason = Some(reason);
		let generation = shell.generation;

		if shell.force_kill {
			// ctrl+c stops the running command, so it can clean up before the shell is killed
			shell.process.write(vec![3]);
			self.send_later(FORCE_KILL_DELAY, Message::ForceKill { generation });
			self.send_later(FORCE_KILL_DELAY + KILL_TIMEOUT, Message::KillTimeout { generation });
		} else {
			shell.process.kill();
			self.send_later(KILL_TIMEOUT, Message::KillTimeout { generation });
		}
	}

	fn send_later(&self, delay: Duration, message: Message) {
		let sender = self.sender.clone();

		tokio::spawn(async move {
			tokio::time::sleep(delay).await;
			let _ = sender.send(message).await;
		});
	}

	async fn exited(&mut self, generation: ShellGeneration, exit: ShellExit) -> Flow {
		if !self.shell.as_ref().is_some_and(|shell| shell.generation == generation) {
			return Flow::Continue;
		}

		let shell = self.shell.take().unwrap();

		let reason = shell.kill_reason.unwrap_or(match exit.success {
			true => ShellKillReason::Success,
			false => ShellKillReason::Error {
				code: exit.code,
				message: exit.message,
			},
		});

		log::info!("Terminal {} shell {} exited with reason {:?}", self.id, generation, reason);

		// Closes the pseudo terminal, the reader drains the remaining output meanwhile
		tokio::task::spawn_blocking(move || drop(shell.process));

		for reply in shell.kill_replies {
			let _ = reply.send(());
		}

		if let Flow::Stop = self.finish(reason) {
			return Flow::Stop;
		}

		match self.pending_start.take() {
			Some((spawn_contract, replies)) => self.start(spawn_contract, replies).await,
			None => Flow::Continue,
		}
	}

	/// Decides what happens with the terminal once its shell is gone
	fn finish(&mut self, reason: ShellKillReason) -> Flow {
		for reply in self.exit_waiters.drain(..) {
			let _ = reply.send(reason.clone());
		}

		if !self.close_replies.is_empty() {
			return Flow::Stop;
		}

		let keep_terminal = matches!(
			(&self.history_persistence, &reason),
			(_, ShellKillReason::Restart)
				| (TerminalHistoryPersistence::Always, _)
				| (TerminalHistoryPersistence::OnSuccess, ShellKillReason::Success)
				| (TerminalHistoryPersistence::OnError, ShellKillReason::Error { .. })
		);

		if !keep_terminal {
			return Flow::Stop;
		}

		self.set_status(match reason {
			ShellKillReason::Manually => TerminalShellStatus::NoneManually,
			ShellKillReason::Success => TerminalShellStatus::NoneSuccessfully,
			ShellKillReason::Restart => TerminalShellStatus::Restarting,
			ShellKillReason::Error { code, message } => TerminalShellStatus::Crashed { code, message },
		});

		Flow::Continue
	}

	fn set_status(&mut self, status: TerminalShellStatus) {
		self.info.send_modify(|info| info.shell_status = status.clone());

		let info = self.info.borrow().clone();
		terminal_events::publish(TerminalEvent::ShellStatusChanged(TerminalShellStatusChangedEventData {
			project_id: info.project_id,
			id: self.id,
			status,
		}));
	}

	async fn stop(&mut self) {
		if let Some(shell) = self.shell.take() {
			tokio::task::spawn_blocking(move || drop(shell.process));
		}

		terminal_repository::delete_one(&self.id).await;
		terminal_events::publish(TerminalEvent::Closed(self.id));

		for reply in self.close_replies.drain(..) {
			let _ = reply.send(());
		}

		log::info!("Terminal {} closed", self.id);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::terminal::terminal_output::TerminalOutputSegment;
	use std::sync::{Arc, Mutex};

	fn create_contract(history_persistence: TerminalHistoryPersistence) -> TerminalCreateContract {
		TerminalCreateContract {
			project_id: Uuid::new_v4(),
			task_id: None,
			task_set_id: None,
			name: None,
			jump_into: false,
			history_persistence,
		}
	}

	fn spawn_contract(command: &str, no_exit: bool) -> ShellSpawnContract {
		ShellSpawnContract {
			working_dir: None,
			command: Some(command.to_string()),
			no_exit,
			force_kill: false,
		}
	}

	fn collect_output(terminal_output: &Arc<Mutex<String>>) -> OutputSubscriber {
		let terminal_output = Arc::clone(terminal_output);

		Box::new(move |text| {
			terminal_output.lock().unwrap().push_str(text);
			true
		})
	}

	async fn wait_until_removed(id: Uuid) {
		for _ in 0..100 {
			if terminal_repository::get_one(&id).await.is_err() {
				return;
			}

			tokio::time::sleep(Duration::from_millis(50)).await;
		}

		panic!("terminal {id} was not removed");
	}

	#[tokio::test]
	async fn keeps_a_successful_shell_with_its_output() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		let live_output = Arc::new(Mutex::new(String::new()));
		terminal.attach(1, collect_output(&live_output)).await.unwrap();

		let reason = terminal.run(spawn_contract("echo sast-output", false)).await.unwrap();

		assert!(matches!(reason, ShellKillReason::Success));
		assert_eq!(terminal.info().shell_status, TerminalShellStatus::NoneSuccessfully);

		// The output can arrive after the exit
		tokio::time::sleep(Duration::from_millis(500)).await;
		assert!(live_output.lock().unwrap().contains("sast-output"));

		let open_model = terminal.attach(2, Box::new(|_| true)).await.unwrap();
		let history: String = open_model
			.history
			.iter()
			.filter_map(|segment| match segment {
				TerminalOutputSegment::Data(text) => Some(text.as_str()),
				_ => None,
			})
			.collect();
		assert_eq!(&history, &*live_output.lock().unwrap());

		terminal.close().await.unwrap();
		assert!(terminal_repository::get_one(&terminal.id).await.is_err());
	}

	#[tokio::test]
	async fn removes_a_failed_shell_without_persistence() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::OnSuccess)).await.unwrap();

		let reason = terminal.run(spawn_contract("exit 3", false)).await.unwrap();

		assert!(matches!(reason, ShellKillReason::Error { code: 3, .. }));
		wait_until_removed(terminal.id).await;

		// A terminal that is gone counts as killed and closed
		terminal.kill(ShellKillReason::Restart).await.unwrap();
		terminal.close().await.unwrap();
	}

	#[tokio::test]
	async fn restarts_a_running_shell() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Never)).await.unwrap();
		let mut events = terminal_events::subscribe();

		let first = tokio::spawn({
			let terminal = terminal.clone();
			async move { terminal.run(spawn_contract("echo first", true)).await.unwrap() }
		});
		while terminal.info().shell_status != TerminalShellStatus::Running {
			tokio::time::sleep(Duration::from_millis(10)).await;
		}

		terminal.start(spawn_contract("echo second", true)).await.unwrap();

		assert!(matches!(first.await.unwrap(), ShellKillReason::Restart));
		assert_eq!(terminal.info().shell_status, TerminalShellStatus::Running);

		terminal.close().await.unwrap();

		let mut closed_events = 0;
		while let Ok(event) = events.try_recv() {
			if matches!(event, TerminalEvent::Closed(id) if id == terminal.id) {
				closed_events += 1;
			}
		}
		assert_eq!(closed_events, 1);
	}

	#[tokio::test]
	async fn marks_an_exited_shell_as_restarting() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::OnError)).await.unwrap();

		terminal.run(spawn_contract("exit 1", false)).await.unwrap();
		terminal.kill(ShellKillReason::Restart).await.unwrap();

		assert_eq!(terminal.info().shell_status, TerminalShellStatus::Restarting);

		terminal.close().await.unwrap();
	}
}
