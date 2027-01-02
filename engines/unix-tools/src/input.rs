//! The prompt: brush's line editor, and a Ctrl+C that comes right after Enter.

use brush_core::{ShellExtensions, interrupt};
use brush_interactive::{
    InputBackend, InteractivePrompt, ReadResult, ReedlineInputBackend, ShellError, ShellRef,
};

use crate::console;

pub struct Prompt(ReedlineInputBackend);

impl Prompt {
    pub fn new(editor: ReedlineInputBackend) -> Self {
        Self(editor)
    }
}

impl InputBackend for Prompt {
    async fn read_line(
        &mut self,
        shell: &ShellRef<impl ShellExtensions>,
        prompt: InteractivePrompt,
    ) -> Result<ReadResult, ShellError> {
        let before = interrupt::stops();
        let read = self.0.read_line(shell, prompt).await?;
        if matches!(read, ReadResult::Input(_)) {
            interrupt::line_entered(before);
            if console::take_typed_ctrl_c() {
                // No program runs, so this ends the line that is about to begin.
                interrupt::pressed(None);
            }
        }
        Ok(read)
    }

    fn get_read_buffer(&self) -> Option<(String, usize)> {
        self.0.get_read_buffer()
    }

    fn set_read_buffer(&mut self, buffer: String, cursor: usize) {
        self.0.set_read_buffer(buffer, cursor);
    }
}
