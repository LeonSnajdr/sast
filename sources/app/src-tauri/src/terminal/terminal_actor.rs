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
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

/// Time to react to ctrl+c before the shell is killed
const FORCE_KILL_DELAY: Duration = Duration::from_millis(500);

/// Time for a killed shell and its processes to exit, more is not waited for
const KILL_TIMEOUT: Duration = Duration::from_secs(5);

/// Interval to check whether the processes of a killed shell are gone
const EXIT_POLL_DELAY: Duration = Duration::from_millis(100);

/// Background processes can keep the output open after the shell exited
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// The shell is paused while a subscriber lags behind by more than this many UTF-16 units
const OUTPUT_PAUSE_LEN: usize = 2 * 1024 * 1024;

/// The shell continues below this, has to be larger than what the frontend acknowledges at once
const OUTPUT_RESUME_LEN: usize = 512 * 1024;

/// Alternate screen, soft reset, cursor keys, cursor, mouse, cursor blinking, focus events and bracketed paste
const RESET_MODES: &str = "\x1b[?1049l\x1b[!p\x1b[?1l\x1b[?25h\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1016l\x1b[?12l\x1b[?1004l\x1b[?2004l";

/// Returns false once the subscriber is gone
pub type OutputSubscriber = Box<dyn Fn(&str) -> bool + Send>;

/// Tells the messages of a shell from those of its predecessor
type ShellGeneration = u64;

/// Handle to the actor that owns the terminal and handles one message after the other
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
	CloseRestarting {
		reply: oneshot::Sender<()>,
	},
	Update(TerminalRestartContract),
	Write(String),
	Resize(ShellSizeContract),
	Attach {
		subscriber_id: u32,
		page_load: u64,
		subscriber: OutputSubscriber,
		reply: oneshot::Sender<TerminalOpenModel>,
	},
	Detach {
		subscriber_id: u32,
	},
	DetachOldPages {
		page_load: u64,
	},
	AcknowledgeOutput {
		subscriber_id: u32,
		len: usize,
	},
	Output {
		generation: ShellGeneration,
		text: String,
	},
	OutputEnded {
		generation: ShellGeneration,
	},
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
	DrainTimeout {
		generation: ShellGeneration,
	},
}

enum StartReply {
	Started(oneshot::Sender<Result<()>>),
	Exited(oneshot::Sender<Result<ShellKillReason>>),
}

impl StartReply {
	/// Answers a start that never happens
	fn cancel(self, reason: ShellKillReason) {
		match self {
			StartReply::Started(reply) => drop(reply.send(Err(Error::ShellStart("The start was cancelled".to_string())))),
			StartReply::Exited(reply) => drop(reply.send(Ok(reason))),
		}
	}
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
		.await?
	}

	/// Starts the shell and waits until it is gone
	pub async fn run(&self, spawn_contract: ShellSpawnContract) -> Result<ShellKillReason> {
		self.request(|reply| Message::Start {
			spawn_contract,
			reply: StartReply::Exited(reply),
		})
		.await?
	}

	/// Kills the shell and waits until it is gone
	pub async fn kill(&self, reason: ShellKillReason) {
		// A terminal that is gone has no shell anymore
		let _ = self.request(|reply| Message::Kill { reason, reply }).await;
	}

	pub async fn close(&self) {
		let _ = self.request(|reply| Message::Close { reply }).await;
	}

	/// Closes the terminal if it still waits for its restart
	pub async fn close_restarting(&self) {
		let _ = self.request(|reply| Message::CloseRestarting { reply }).await;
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

	/// Returns the output so far, the subscriber receives everything after it
	pub async fn attach(&self, subscriber_id: u32, page_load: u64, subscriber: OutputSubscriber) -> Result<TerminalOpenModel> {
		self.request(|reply| Message::Attach {
			subscriber_id,
			page_load,
			subscriber,
			reply,
		})
		.await
	}

	pub async fn detach(&self, subscriber_id: u32) -> Result<()> {
		self.send(Message::Detach { subscriber_id }).await
	}

	pub async fn detach_old_pages(&self, page_load: u64) -> Result<()> {
		self.send(Message::DetachOldPages { page_load }).await
	}

	pub async fn acknowledge_output(&self, subscriber_id: u32, len: usize) -> Result<()> {
		self.send(Message::AcknowledgeOutput { subscriber_id, len }).await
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

struct Subscriber {
	id: u32,
	page_load: u64,
	send: OutputSubscriber,
	/// UTF-16 units that were sent but not processed yet
	pending_len: usize,
}

struct RunningShell {
	generation: ShellGeneration,
	process: ShellProcess,
	output_paused: bool,
	force_kill: bool,
	exit_reason: Option<ShellKillReason>,
	output_ended: bool,
	kill_reason: Option<ShellKillReason>,
	kill_deadline: Option<Instant>,
	killed_forcefully: bool,
	kill_replies: Vec<oneshot::Sender<()>>,
	exit_reply: Option<oneshot::Sender<Result<ShellKillReason>>>,
}

struct Actor {
	id: Uuid,
	sender: mpsc::Sender<Message>,
	receiver: mpsc::Receiver<Message>,
	info: watch::Sender<TerminalInfoModel>,
	history_persistence: TerminalHistoryPersistence,
	output: OutputBuffer,
	size: ShellSizeContract,
	subscribers: Vec<Subscriber>,
	generation: ShellGeneration,
	shell: Option<RunningShell>,
	/// Started once the running shell is gone
	pending_start: Option<(ShellSpawnContract, StartReply)>,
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
	}

	async fn handle(&mut self, message: Message) -> Flow {
		match message {
			Message::Start { spawn_contract, reply } => {
				if self.shell.is_some() {
					// A newer start replaces a pending one
					self.cancel_pending_start(ShellKillReason::Restart);
					self.pending_start = Some((spawn_contract, reply));

					self.kill(ShellKillReason::Restart);
					return Flow::Continue;
				}

				return self.start(spawn_contract, reply).await;
			}
			Message::Kill { reason, reply } => match self.shell.as_mut() {
				Some(shell) => {
					shell.kill_replies.push(reply);
					self.cancel_pending_start(reason.clone());
					self.kill(reason);
				}
				None => {
					// Lets a task set clean it up later
					if let ShellKillReason::Restart = reason {
						self.set_status(TerminalShellStatus::Restarting);
					}

					let _ = reply.send(());
				}
			},
			Message::Close { reply } => {
				self.close_replies.push(reply);

				if self.shell.is_none() {
					self.remove().await;
					return Flow::Stop;
				}

				self.cancel_pending_start(ShellKillReason::Manually);
				self.kill(ShellKillReason::Manually);
			}
			Message::CloseRestarting { reply } => {
				let is_waiting = self.shell.is_none() && self.info.borrow().shell_status == TerminalShellStatus::Restarting;

				if is_waiting {
					self.close_replies.push(reply);
					self.remove().await;
					return Flow::Stop;
				}

				let _ = reply.send(());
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
				page_load,
				subscriber,
				reply,
			} => {
				let open_model = TerminalOpenModel {
					history: self.output.segments(),
					history_size: self.output.start_size().clone(),
					columns_resizable: ShellProcess::columns_resizable(),
				};

				if reply.send(open_model).is_ok() {
					self.subscribers.push(Subscriber {
						id: subscriber_id,
						page_load,
						send: subscriber,
						pending_len: 0,
					});
				}
			}
			Message::Detach { subscriber_id } => {
				self.subscribers.retain(|subscriber| subscriber.id != subscriber_id);
				self.update_output_paused();
			}
			Message::DetachOldPages { page_load } => {
				self.subscribers.retain(|subscriber| subscriber.page_load >= page_load);
				self.update_output_paused();
			}
			Message::AcknowledgeOutput { subscriber_id, len } => {
				if let Some(subscriber) = self.subscribers.iter_mut().find(|subscriber| subscriber.id == subscriber_id) {
					subscriber.pending_len = subscriber.pending_len.saturating_sub(len);
				}

				self.update_output_paused();
			}
			Message::Output { generation, text } => {
				if self.shell_of(generation).is_some() {
					self.push_output(&text);
				}
			}
			Message::OutputEnded { generation } => {
				if let Some(shell) = self.shell_of(generation) {
					shell.output_ended = true;

					if shell.exit_reason.is_some() {
						return self.output_ended(generation).await;
					}
				}
			}
			Message::Exited { generation, exit } => return self.exited(generation, exit).await,
			Message::ForceKill { generation } => {
				if let Some(shell) = self.shell_of(generation).filter(|shell| shell.exit_reason.is_none()) {
					shell.process.kill();
				}
			}
			Message::KillTimeout { generation } => {
				if let Some(shell) = self.shell_of(generation).filter(|shell| shell.exit_reason.is_none()) {
					shell.process.kill_forcefully();
					log::warn!("Terminal {} shell did not exit after it was killed", self.id);

					let exit = ShellExit {
						success: false,
						code: 1,
						message: "The shell did not exit after it was killed".to_string(),
					};

					return self.exited(generation, exit).await;
				}
			}
			Message::DrainTimeout { generation } => {
				if let Some(shell) = self.shell_of(generation) {
					if shell.kill_reason.is_none() || shell.killed_forcefully {
						return self.shell_gone().await;
					}

					shell.killed_forcefully = true;
					shell.process.kill_forcefully();
					self.send_later(DRAIN_TIMEOUT, Message::DrainTimeout { generation });

					return self.output_ended(generation).await;
				}
			}
		}

		Flow::Continue
	}

	async fn start(&mut self, spawn_contract: ShellSpawnContract, reply: StartReply) -> Flow {
		self.generation += 1;
		let generation = self.generation;

		if generation > 1 {
			self.reset_screen();
		}

		let force_kill = spawn_contract.force_kill;
		let size = self.size.clone();

		let output_sender = self.sender.clone();
		let output_end_sender = self.sender.clone();
		let exit_sender = self.sender.clone();
		let spawn_result = tokio::task::spawn_blocking(move || {
			ShellProcess::spawn(
				&spawn_contract,
				&size,
				move |text| {
					let _ = output_sender.blocking_send(Message::Output { generation, text });
				},
				move || {
					let _ = output_end_sender.blocking_send(Message::OutputEnded { generation });
				},
				move |exit| {
					let _ = exit_sender.blocking_send(Message::Exited { generation, exit });
				},
			)
		})
		.await
		.unwrap_or_else(|error| Err(format!("Starting the shell failed: {error}")));

		match spawn_result {
			Ok(process) => {
				log::info!("Terminal {} shell {} started", self.id, generation);

				let (started_reply, exit_reply) = match reply {
					StartReply::Started(reply) => (Some(reply), None),
					StartReply::Exited(reply) => (None, Some(reply)),
				};

				self.shell = Some(RunningShell {
					generation,
					process,
					output_paused: false,
					force_kill,
					exit_reason: None,
					output_ended: false,
					kill_reason: None,
					kill_deadline: None,
					killed_forcefully: false,
					kill_replies: Vec::new(),
					exit_reply,
				});
				self.update_output_paused();
				self.set_status(TerminalShellStatus::Running);

				if let Some(reply) = started_reply {
					let _ = reply.send(Ok(()));
				}

				Flow::Continue
			}
			Err(message) => {
				log::error!("Terminal {} {}", self.id, message);

				self.push_output(&format!("\x1b[31m{message}\x1b[0m\r\n"));

				let reason = ShellKillReason::Error {
					code: 1,
					message: message.clone(),
				};

				let flow = self.finish(reason).await;

				match reply {
					StartReply::Started(reply) => drop(reply.send(Err(Error::ShellStart(message)))),
					StartReply::Exited(reply) => drop(reply.send(Err(Error::ShellStart(message)))),
				}

				flow
			}
		}
	}

	fn cancel_pending_start(&mut self, reason: ShellKillReason) {
		if let Some((_, reply)) = self.pending_start.take() {
			reply.cancel(reason);
		}
	}

	fn kill(&mut self, reason: ShellKillReason) {
		let Some(shell) = self.shell.as_mut() else {
			return;
		};

		// The first reason wins
		if shell.kill_reason.is_some() {
			return;
		}

		shell.kill_reason = Some(reason);
		let generation = shell.generation;

		if shell.exit_reason.is_some() {
			return;
		}

		let kill_delay = if shell.force_kill { FORCE_KILL_DELAY } else { Duration::ZERO };
		shell.kill_deadline = Some(Instant::now() + kill_delay + KILL_TIMEOUT);

		if shell.force_kill {
			// ctrl+c lets the running command clean up
			shell.process.write(vec![3]);
			self.send_later(kill_delay, Message::ForceKill { generation });
		} else {
			shell.process.kill();
		}

		self.send_later(kill_delay + KILL_TIMEOUT, Message::KillTimeout { generation });
	}

	fn send_later(&self, delay: Duration, message: Message) {
		let sender = self.sender.clone();

		tokio::spawn(async move {
			tokio::time::sleep(delay).await;
			let _ = sender.send(message).await;
		});
	}

	fn shell_of(&mut self, generation: ShellGeneration) -> Option<&mut RunningShell> {
		self.shell.as_mut().filter(|shell| shell.generation == generation)
	}

	fn push_output(&mut self, text: &str) {
		let len = text.encode_utf16().count();

		self.subscribers.retain_mut(|subscriber| {
			subscriber.pending_len += len;
			(subscriber.send)(text)
		});
		self.output.push_data(text);
		self.update_output_paused();
	}

	/// Slows the shell down to what the subscribers can process
	fn update_output_paused(&mut self) {
		let Some(shell) = self.shell.as_mut() else {
			return;
		};

		// The rest of the output of an exited shell is read without waiting
		if shell.exit_reason.is_some() && shell.kill_reason.is_none() {
			return;
		}

		let limit = if shell.output_paused { OUTPUT_RESUME_LEN } else { OUTPUT_PAUSE_LEN };
		let paused = self.subscribers.iter().any(|subscriber| subscriber.pending_len > limit);

		if paused != shell.output_paused {
			shell.output_paused = paused;
			shell.process.set_output_paused(paused);
		}
	}

	/// Resets the modes of a killed program and scrolls the old output away, ConPTY would overwrite it
	fn reset_screen(&mut self) {
		let rows = self.size.rows;
		let line_breaks = "\r\n".repeat(rows.into());

		self.push_output(&format!("{RESET_MODES}\x1b[{rows};1H{line_breaks}\x1b[H"));
	}

	async fn exited(&mut self, generation: ShellGeneration, exit: ShellExit) -> Flow {
		let id = self.id;

		let Some(shell) = self.shell_of(generation).filter(|shell| shell.exit_reason.is_none()) else {
			return Flow::Continue;
		};

		let reason = shell.kill_reason.clone().unwrap_or(match exit.success {
			true => ShellKillReason::Success,
			false => ShellKillReason::Error {
				code: exit.code,
				message: exit.message,
			},
		});

		log::info!("Terminal {} shell {} exited with reason {:?}", id, generation, reason);

		shell.exit_reason = Some(reason);
		let output_ended = shell.output_ended;

		// A restart must not overlap with the killed processes, they hold ports and files
		let kill_time_left = shell.kill_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
		let drain_timeout = kill_time_left.unwrap_or_default().max(DRAIN_TIMEOUT);

		if shell.kill_reason.is_none() {
			shell.output_paused = false;
			shell.process.set_output_paused(false);
		}
		shell.process.close_pty();

		self.send_later(drain_timeout, Message::DrainTimeout { generation });

		if output_ended {
			return self.output_ended(generation).await;
		}

		Flow::Continue
	}

	/// Waits for killed processes that redirected their output, the drain timeout ends the waiting
	async fn output_ended(&mut self, generation: ShellGeneration) -> Flow {
		let is_waiting = self
			.shell_of(generation)
			.is_some_and(|shell| shell.kill_reason.is_some() && shell.process.has_processes());

		if is_waiting {
			self.send_later(EXIT_POLL_DELAY, Message::OutputEnded { generation });
			return Flow::Continue;
		}

		self.shell_gone().await
	}

	/// The shell exited and its output is complete
	async fn shell_gone(&mut self) -> Flow {
		let Some(RunningShell {
			exit_reason: Some(exit_reason),
			kill_reason,
			kill_replies,
			exit_reply,
			..
		}) = self.shell.take()
		else {
			return Flow::Continue;
		};

		// The shell can be killed after its exit, while the output is still read
		let reason = kill_reason.unwrap_or(exit_reason);
		let flow = self.finish(reason.clone()).await;

		// Answered once the new status is visible to the callers
		if let Some(reply) = exit_reply {
			let _ = reply.send(Ok(reason));
		}

		for reply in kill_replies {
			let _ = reply.send(());
		}

		if let Flow::Stop = flow {
			return Flow::Stop;
		}

		match self.pending_start.take() {
			Some((spawn_contract, reply)) => self.start(spawn_contract, reply).await,
			None => Flow::Continue,
		}
	}

	/// Keeps or removes the terminal
	async fn finish(&mut self, reason: ShellKillReason) -> Flow {
		let keep_terminal = self.close_replies.is_empty()
			&& matches!(
				(&self.history_persistence, &reason),
				(_, ShellKillReason::Restart)
					| (TerminalHistoryPersistence::Always, _)
					| (TerminalHistoryPersistence::OnSuccess, ShellKillReason::Success)
					| (TerminalHistoryPersistence::OnError, ShellKillReason::Error { .. })
			);

		if keep_terminal {
			self.set_status(match reason {
				ShellKillReason::Manually => TerminalShellStatus::NoneManually,
				ShellKillReason::Success => TerminalShellStatus::NoneSuccessfully,
				ShellKillReason::Restart => TerminalShellStatus::Restarting,
				ShellKillReason::Error { code, message } => TerminalShellStatus::Crashed { code, message },
			});

			Flow::Continue
		} else {
			self.remove().await;

			Flow::Stop
		}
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

	async fn remove(&mut self) {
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
		terminal.attach(1, 0, collect_output(&live_output)).await.unwrap();

		let reason = terminal.run(spawn_contract("echo sast-output", false)).await.unwrap();

		assert!(matches!(reason, ShellKillReason::Success));
		assert_eq!(terminal.info().shell_status, TerminalShellStatus::NoneSuccessfully);

		assert!(live_output.lock().unwrap().contains("sast-output"));

		let open_model = terminal.attach(2, 0, Box::new(|_| true)).await.unwrap();
		let history: String = open_model
			.history
			.iter()
			.filter_map(|segment| match segment {
				TerminalOutputSegment::Data(text) => Some(text.as_str()),
				_ => None,
			})
			.collect();
		assert_eq!(&history, &*live_output.lock().unwrap());

		terminal.close().await;
		assert!(terminal_repository::get_one(&terminal.id).await.is_err());
	}

	#[tokio::test]
	async fn removes_a_failed_shell_without_persistence() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::OnSuccess)).await.unwrap();

		let reason = terminal.run(spawn_contract("exit 3", false)).await.unwrap();

		assert!(matches!(reason, ShellKillReason::Error { code: 3, .. }));
		wait_until_removed(terminal.id).await;

		// A terminal that is gone counts as killed and closed
		terminal.kill(ShellKillReason::Restart).await;
		terminal.close().await;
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

		terminal.close().await;

		let mut closed_events = 0;
		while let Ok(event) = events.try_recv() {
			if matches!(event, TerminalEvent::Closed(id) if id == terminal.id) {
				closed_events += 1;
			}
		}
		assert_eq!(closed_events, 1);
	}

	#[tokio::test]
	async fn keeps_the_previous_output_above_a_restarted_shell() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		let live_output = Arc::new(Mutex::new(String::new()));
		terminal.attach(1, 0, collect_output(&live_output)).await.unwrap();

		terminal.run(spawn_contract("echo first", false)).await.unwrap();
		terminal.run(spawn_contract("echo second", false)).await.unwrap();

		let live_output = live_output.lock().unwrap().clone();
		let first = live_output.find("first").unwrap();
		let scrolled = live_output.find("\r\n\x1b[H").unwrap();
		let second = live_output.find("second").unwrap();
		assert!(first < scrolled && scrolled < second);

		terminal.close().await;
	}

	#[tokio::test]
	async fn answers_a_pending_start_that_is_replaced() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		terminal.start(spawn_contract("echo first", true)).await.unwrap();

		let (replaced, latest) = tokio::join!(
			terminal.run(spawn_contract("echo replaced", true)),
			terminal.run(spawn_contract("exit 3", false))
		);

		assert!(matches!(replaced.unwrap(), ShellKillReason::Restart));
		assert!(matches!(latest.unwrap(), ShellKillReason::Error { code: 3, .. }));

		terminal.close().await;
	}

	#[cfg(windows)]
	const STUBBORN_COMMAND: &str = "$p = Start-Process ping '-t','127.0.0.1' -NoNewWindow -PassThru; \"pid=$($p.Id);\"; Wait-Process $p.Id";
	#[cfg(unix)]
	const STUBBORN_COMMAND: &str = "sh -c 'trap \"\" HUP INT TERM; echo \"pid=$$;\"; while :; do sleep 1; done' & wait";

	#[cfg(windows)]
	const FLOOD_COMMAND: &str = "$line = 'x' * 1000; foreach ($i in 1..6000) { [Console]::WriteLine($line) }";
	#[cfg(unix)]
	const FLOOD_COMMAND: &str = "yes xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx | head -c 6000000";

	fn is_process_alive(pid: &str) -> bool {
		#[cfg(windows)]
		let output = std::process::Command::new("tasklist")
			.args(["/NH", "/FI", &format!("PID eq {pid}")])
			.output()
			.unwrap();
		#[cfg(unix)]
		let output = std::process::Command::new("ps").args(["-o", "pid=", "-p", pid]).output().unwrap();

		String::from_utf8_lossy(&output.stdout).contains(pid)
	}

	#[tokio::test]
	async fn kills_the_processes_of_the_shell() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		let live_output = Arc::new(Mutex::new(String::new()));
		terminal.attach(1, 0, collect_output(&live_output)).await.unwrap();
		terminal.start(spawn_contract(STUBBORN_COMMAND, false)).await.unwrap();

		let pid = loop {
			let output = live_output.lock().unwrap().clone();

			if let Some((pid, _)) = output.split_once("pid=").and_then(|(_, rest)| rest.split_once(';')) {
				break pid.to_string();
			}

			tokio::time::sleep(Duration::from_millis(50)).await;
		};
		assert!(is_process_alive(&pid));

		terminal.kill(ShellKillReason::Restart).await;

		assert!(!is_process_alive(&pid));

		terminal.close().await;
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn kills_processes_that_redirected_their_output() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		let pid_path = std::env::temp_dir().join(terminal.id.to_string());
		let command = format!(
			"sh -c 'trap \"\" HUP; echo $$ > {}; while :; do sleep 1; done' > /dev/null 2>&1 < /dev/null",
			pid_path.display()
		);
		terminal.start(spawn_contract(&command, false)).await.unwrap();

		let pid = loop {
			match std::fs::read_to_string(&pid_path) {
				Ok(pid) if pid.ends_with('\n') => break pid.trim().to_string(),
				_ => tokio::time::sleep(Duration::from_millis(50)).await,
			}
		};
		std::fs::remove_file(&pid_path).unwrap();
		assert!(is_process_alive(&pid));

		let start = Instant::now();
		terminal.kill(ShellKillReason::Restart).await;

		assert!(!is_process_alive(&pid));
		assert!(start.elapsed() < KILL_TIMEOUT + DRAIN_TIMEOUT);

		terminal.close().await;
	}

	#[tokio::test]
	async fn pauses_the_shell_until_the_output_is_acknowledged() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		let live_output = Arc::new(Mutex::new(String::new()));
		terminal.attach(1, 0, collect_output(&live_output)).await.unwrap();

		let mut run = tokio::spawn({
			let terminal = terminal.clone();
			async move { terminal.run(spawn_contract(FLOOD_COMMAND, false)).await.unwrap() }
		});

		// The output stops growing once the shell is paused
		let mut paused_len = 0;
		loop {
			assert!(tokio::time::timeout(Duration::from_secs(1), &mut run).await.is_err());
			let len = live_output.lock().unwrap().len();

			if len > OUTPUT_PAUSE_LEN && len == paused_len {
				break;
			}

			paused_len = len;
		}
		assert!(paused_len < 2 * OUTPUT_PAUSE_LEN);

		// Without a subscriber nothing has to be acknowledged
		terminal.detach(1).await.unwrap();
		assert!(matches!(run.await.unwrap(), ShellKillReason::Success));

		terminal.close().await;
	}

	#[tokio::test]
	async fn closes_only_terminals_that_wait_for_their_restart() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();

		terminal.start(spawn_contract("echo running", true)).await.unwrap();
		terminal.close_restarting().await;
		assert_eq!(terminal.info().shell_status, TerminalShellStatus::Running);

		terminal.kill(ShellKillReason::Restart).await;
		terminal.close_restarting().await;
		assert!(terminal_repository::get_one(&terminal.id).await.is_err());
	}

	#[tokio::test]
	async fn answers_a_pending_start_when_the_terminal_is_closed() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		terminal.start(spawn_contract("echo first", true)).await.unwrap();

		let (started, _) = tokio::join!(terminal.start(spawn_contract("echo pending", true)), terminal.close());

		assert!(matches!(started, Err(Error::ShellStart(_))));
	}

	#[tokio::test]
	async fn cancels_a_pending_start_when_the_shell_is_killed() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		terminal.start(spawn_contract("echo first", true)).await.unwrap();

		let (started, _) = tokio::join!(terminal.start(spawn_contract("echo pending", true)), terminal.kill(ShellKillReason::Restart));

		assert!(matches!(started, Err(Error::ShellStart(_))));
		assert_eq!(terminal.info().shell_status, TerminalShellStatus::Restarting);

		terminal.close().await;
	}

	#[tokio::test]
	async fn reports_a_shell_that_cannot_be_started() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::Always)).await.unwrap();
		let live_output = Arc::new(Mutex::new(String::new()));
		terminal.attach(1, 0, collect_output(&live_output)).await.unwrap();

		// A NUL byte is rejected on every platform
		let started = terminal.start(spawn_contract("echo \0", false)).await;
		let exited = terminal.run(spawn_contract("echo \0", false)).await;

		assert!(matches!(started, Err(Error::ShellStart(_))));
		assert!(matches!(exited, Err(Error::ShellStart(_))));
		assert!(matches!(terminal.info().shell_status, TerminalShellStatus::Crashed { .. }));
		assert!(!live_output.lock().unwrap().is_empty());

		terminal.close().await;
	}

	#[tokio::test]
	async fn marks_an_exited_shell_as_restarting() {
		let terminal = Terminal::create(create_contract(TerminalHistoryPersistence::OnError)).await.unwrap();

		terminal.run(spawn_contract("exit 1", false)).await.unwrap();
		terminal.kill(ShellKillReason::Restart).await;

		assert_eq!(terminal.info().shell_status, TerminalShellStatus::Restarting);

		terminal.close().await;
	}
}
