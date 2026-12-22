use crate::terminal::shell::shell_contracts::ShellSizeContract;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::VecDeque;

/// Roughly the 30000 lines of scrollback in xterm.js
pub const OUTPUT_BUFFER_MAX_LEN: usize = 4 * 1024 * 1024;

/// Small chunks are merged up to this size
const SEGMENT_MAX_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Type, Serialize, Deserialize)]
pub enum TerminalOutputSegment {
	Data(String),
	Resize(ShellSizeContract),
}

/// Raw shell output, replayed when the terminal is opened
pub struct OutputBuffer {
	segments: VecDeque<TerminalOutputSegment>,
	start_size: ShellSizeContract,
	len: usize,
	max_len: usize,
}

impl OutputBuffer {
	pub fn new(size: ShellSizeContract, max_len: usize) -> Self {
		Self {
			segments: VecDeque::new(),
			start_size: size,
			len: 0,
			max_len,
		}
	}

	/// The size the terminal had when the first segment was written
	pub fn start_size(&self) -> &ShellSizeContract {
		&self.start_size
	}

	pub fn segments(&self) -> Vec<TerminalOutputSegment> {
		self.segments.iter().cloned().collect()
	}

	pub fn push_data(&mut self, text: &str) {
		if text.is_empty() {
			return;
		}

		self.len += text.len();

		match self.segments.back_mut() {
			Some(TerminalOutputSegment::Data(last)) if last.len() + text.len() <= SEGMENT_MAX_LEN => last.push_str(text),
			_ => self.segments.push_back(TerminalOutputSegment::Data(text.to_string())),
		}

		self.truncate();
	}

	pub fn push_resize(&mut self, size: ShellSizeContract) {
		match self.segments.back_mut() {
			Some(TerminalOutputSegment::Resize(last)) => *last = size,
			None => self.start_size = size,
			_ => self.segments.push_back(TerminalOutputSegment::Resize(size)),
		}
	}

	fn truncate(&mut self) {
		if self.len <= self.max_len {
			return;
		}

		while self.len > self.max_len {
			match self.segments.pop_front() {
				Some(TerminalOutputSegment::Data(text)) => self.len -= text.len(),
				Some(TerminalOutputSegment::Resize(size)) => self.start_size = size,
				None => break,
			}
		}

		self.apply_leading_resizes();

		// The cut can be inside an escape sequence, so start at the next line
		if let Some(TerminalOutputSegment::Data(text)) = self.segments.front_mut() {
			if let Some(line_end) = text.find('\n') {
				self.len -= line_end + 1;
				text.drain(..=line_end);
			}

			if text.is_empty() {
				self.segments.pop_front();
			}
		}

		self.apply_leading_resizes();
	}

	fn apply_leading_resizes(&mut self) {
		while let Some(TerminalOutputSegment::Resize(size)) = self.segments.front() {
			self.start_size = size.clone();
			self.segments.pop_front();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn size(cols: u16) -> ShellSizeContract {
		ShellSizeContract { rows: 10, cols }
	}

	fn data(text: &str) -> TerminalOutputSegment {
		TerminalOutputSegment::Data(text.to_string())
	}

	#[test]
	fn merges_small_chunks() {
		let mut buffer = OutputBuffer::new(size(80), 1024);

		buffer.push_data("a");
		buffer.push_data("b");

		assert_eq!(buffer.segments(), vec![data("ab")]);
	}

	#[test]
	fn keeps_resizes_between_output() {
		let mut buffer = OutputBuffer::new(size(80), 1024);

		buffer.push_resize(size(90));
		buffer.push_data("a");
		buffer.push_resize(size(100));
		buffer.push_resize(size(110));
		buffer.push_data("b");

		assert_eq!(buffer.start_size(), &size(90));
		assert_eq!(buffer.segments(), vec![data("a"), TerminalOutputSegment::Resize(size(110)), data("b")]);
	}

	#[test]
	fn drops_oldest_output_and_starts_at_a_line() {
		let mut buffer = OutputBuffer::new(size(80), SEGMENT_MAX_LEN + 10);
		let first = "x".repeat(SEGMENT_MAX_LEN);

		buffer.push_data(&first);
		buffer.push_resize(size(100));
		buffer.push_data("[31mrest\nline");

		assert_eq!(buffer.start_size(), &size(100));
		assert_eq!(buffer.segments(), vec![data("line")]);
		assert_eq!(buffer.len, 4);
	}

	#[test]
	fn drops_a_segment_that_is_empty_after_the_cut() {
		let mut buffer = OutputBuffer::new(size(80), SEGMENT_MAX_LEN + 10);

		buffer.push_data(&"x".repeat(SEGMENT_MAX_LEN));
		buffer.push_resize(size(90));
		buffer.push_data("rest of line\n");
		buffer.push_resize(size(100));

		assert_eq!(buffer.start_size(), &size(100));
		assert!(buffer.segments().is_empty());
	}
}
