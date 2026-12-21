use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use std::io::{Read, Write};
use std::sync::OnceLock;
use std::time::Instant;

const CURSOR_POSITION_QUERY: &str = "\x1b[6n";
const CURSOR_POSITION_REPLY: &str = "\x1b[1;1R";
const DEVICE_ATTRIBUTES_QUERY: &str = "\x1b[c";
const DEVICE_ATTRIBUTES_REPLY: &str = "\x1b[?1;2c";

/// An escape sequence that never ends is passed on once it is this long
const MAX_PENDING_LEN: usize = 4096;

/// Whether the ConPTY shipped next to the executable is used, the one built into Windows cannot change the columns
pub fn is_shipped_conpty_available() -> bool {
	static AVAILABLE: OnceLock<bool> = OnceLock::new();

	*AVAILABLE.get_or_init(|| {
		let Some(exe_dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.to_path_buf())) else {
			log::warn!("ConPTY: the directory of the executable is unknown, the column count stays fixed");
			return false;
		};

		// conpty.dll falls back to the built-in console host without a warning if OpenConsole.exe is missing
		let missing: Vec<&str> = ["conpty.dll", "OpenConsole.exe"]
			.into_iter()
			.filter(|name| !exe_dir.join(name).is_file())
			.collect();

		if missing.is_empty() {
			log::info!("ConPTY: using the shipped conpty.dll and OpenConsole.exe");
			true
		} else {
			log::warn!(
				"ConPTY: {} missing next to the executable, using the built-in ConPTY with a fixed column count",
				missing.join(" and ")
			);
			false
		}
	})
}

/*	NOTE: The first start of a freshly installed OpenConsole.exe can take up to 30 seconds on Windows, presumably
	because it is scanned first. The console host is started once in the background when the app starts, so the
	wait is over before the first terminal is opened.
*/
pub fn warm_up() {
	if !is_shipped_conpty_available() {
		return;
	}

	let start = Instant::now();

	match start_console_host() {
		Ok(()) => log::info!("ConPTY: warmed up in {} ms", start.elapsed().as_millis()),
		Err(error) => log::warn!("ConPTY: warming up failed: {}", error),
	}
}

fn start_console_host() -> Result<(), String> {
	let pair = NativePtySystem::default().openpty(PtySize::default()).map_err(|error| error.to_string())?;

	let mut cmd = CommandBuilder::new("cmd.exe");
	cmd.args(["/c", "exit"]);

	let mut child = pair.slave.spawn_command(cmd).map_err(|error| error.to_string())?;
	drop(pair.slave);

	let mut reader = pair.master.try_clone_reader().map_err(|error| error.to_string())?;
	let mut writer = pair.master.take_writer().map_err(|error| error.to_string())?;

	// The command does not start before the startup queries are answered, the reader ends once the pty is dropped
	std::thread::spawn(move || {
		let mut queries = ConptyStartupQueries::new();
		let mut buffer = [0u8; 1024];

		while let Ok(len @ 1..) = reader.read(&mut buffer) {
			let mut output = String::from_utf8_lossy(&buffer[..len]).to_string();

			if let Some(reply) = queries.answer(&mut output) {
				if writer.write_all(reply.as_bytes()).is_err() {
					break;
				}
			}
		}
	});

	child.wait().map_err(|error| error.to_string())?;

	Ok(())
}

/*	NOTE: ConPTY asks the terminal for the cursor position and the device attributes while it starts.
	portable-pty creates the pseudo console with PSEUDOCONSOLE_INHERIT_CURSOR, so the shell does not start before
	the cursor position is answered; without the device attributes the shipped ConPTY starts the shell one second late.
	Shells are spawned without a frontend terminal attached, so nobody would answer. The queries are answered here
	and removed from the output, otherwise the frontend terminal would answer them again when the history is restored.

	The queries come before any text. Only escape sequences at the start of the output are looked at, the first
	text ends the startup, later queries belong to the frontend terminal.
*/
pub struct ConptyStartupQueries {
	/// The start of an escape sequence that was cut off at the end of the last output
	pending: String,
	cursor_position_answered: bool,
	device_attributes_answered: bool,
	finished: bool,
}

enum Sequence {
	Complete(usize),
	Incomplete,
	NotAnEscapeSequence,
}

impl ConptyStartupQueries {
	pub fn new() -> Self {
		Self {
			pending: String::new(),
			cursor_position_answered: false,
			device_attributes_answered: false,
			finished: false,
		}
	}

	/// Removes the startup queries from the output and returns the reply that has to be written to the pty
	pub fn answer(&mut self, output: &mut String) -> Option<String> {
		if self.finished {
			return None;
		}

		let input = std::mem::take(&mut self.pending) + output.as_str();
		let mut passed = String::new();
		let mut reply = String::new();
		let mut position = 0;

		while position < input.len() && !self.finished {
			let rest = &input[position..];

			match Self::sequence_len(rest) {
				Sequence::Complete(len) => {
					let sequence = &rest[..len];

					if sequence == CURSOR_POSITION_QUERY && !self.cursor_position_answered {
						self.cursor_position_answered = true;
						reply.push_str(CURSOR_POSITION_REPLY);
					} else if sequence == DEVICE_ATTRIBUTES_QUERY && !self.device_attributes_answered {
						self.device_attributes_answered = true;
						reply.push_str(DEVICE_ATTRIBUTES_REPLY);
					} else {
						passed.push_str(sequence);
					}

					position += len;
					self.finished = self.cursor_position_answered && self.device_attributes_answered;
				}
				Sequence::Incomplete if rest.len() < MAX_PENDING_LEN => {
					self.pending = rest.to_string();
					position = input.len();
				}
				Sequence::Incomplete | Sequence::NotAnEscapeSequence => self.finished = true,
			}
		}

		passed.push_str(&input[position..]);
		*output = passed;

		if reply.is_empty() {
			None
		} else {
			Some(reply)
		}
	}

	/// Length of the escape sequence the text starts with
	fn sequence_len(text: &str) -> Sequence {
		let bytes = text.as_bytes();

		if bytes[0] != 0x1b {
			return Sequence::NotAnEscapeSequence;
		}

		match bytes.get(1) {
			None => Sequence::Incomplete,
			// CSI: parameters and intermediates, then a final byte from @ to ~
			Some(b'[') => match bytes[2..].iter().position(|byte| (0x40..=0x7e).contains(byte)) {
				Some(index) => Sequence::Complete(index + 3),
				None if bytes[2..].iter().all(|byte| (0x20..=0x3f).contains(byte)) => Sequence::Incomplete,
				None => Sequence::NotAnEscapeSequence,
			},
			// OSC: ends with BEL or ESC \
			Some(b']') => {
				let end = bytes[2..].iter().enumerate().find_map(|(index, byte)| match byte {
					0x07 => Some(index + 3),
					0x1b if bytes.get(index + 3) == Some(&b'\\') => Some(index + 4),
					_ => None,
				});

				end.map_or(Sequence::Incomplete, Sequence::Complete)
			}
			// Character set designations like ESC ( B
			Some(0x20..=0x2f) => match bytes.get(2) {
				None => Sequence::Incomplete,
				Some(0x30..=0x7e) => Sequence::Complete(3),
				Some(_) => Sequence::NotAnEscapeSequence,
			},
			// Two byte sequences like ESC =
			Some(0x30..=0x7e) => Sequence::Complete(2),
			Some(_) => Sequence::NotAnEscapeSequence,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn answer_all(chunks: &[&str]) -> (String, String) {
		let mut queries = ConptyStartupQueries::new();
		let mut output = String::new();
		let mut reply = String::new();

		for chunk in chunks {
			let mut chunk = chunk.to_string();

			if let Some(chunk_reply) = queries.answer(&mut chunk) {
				reply.push_str(&chunk_reply);
			}

			output.push_str(&chunk);
		}

		(output, reply)
	}

	#[test]
	fn answers_both_queries_and_removes_them() {
		let (output, reply) = answer_all(&["\x1b[?9001h\x1b(B\x1b=\x1b[?1004h\x1b[c\x1b[6nMicrosoft Windows"]);

		assert_eq!(output, "\x1b[?9001h\x1b(B\x1b=\x1b[?1004hMicrosoft Windows");
		assert_eq!(reply, "\x1b[?1;2c\x1b[1;1R");
	}

	#[test]
	fn answers_queries_that_are_cut_off_between_outputs() {
		let (output, reply) = answer_all(&["\x1b[?9001h\x1b", "[", "6", "n\x1b]0;title\x1b", "\\\x1b[c", "prompt> "]);

		assert_eq!(output, "\x1b[?9001h\x1b]0;title\x1b\\prompt> ");
		assert_eq!(reply, "\x1b[1;1R\x1b[?1;2c");
	}

	#[test]
	fn leaves_queries_after_the_first_text_to_the_frontend() {
		let (output, reply) = answer_all(&["\x1b[6nprompt> ", "\x1b[c\x1b[6n"]);

		assert_eq!(output, "prompt> \x1b[c\x1b[6n");
		assert_eq!(reply, "\x1b[1;1R");
	}

	#[test]
	fn answers_each_query_once() {
		let (output, reply) = answer_all(&["\x1b[6n\x1b[6n\x1b[c\x1b[c"]);

		assert_eq!(output, "\x1b[6n\x1b[c");
		assert_eq!(reply, "\x1b[1;1R\x1b[?1;2c");
	}

	#[test]
	fn passes_output_without_queries_unchanged() {
		let (output, reply) = answer_all(&["hello ", "\x1b[6n"]);

		assert_eq!(output, "hello \x1b[6n");
		assert_eq!(reply, "");
	}
}
