//! Windows and macOS: eframe's own focus command is enough there.

use super::Activation;

pub struct Window;

impl Window {
    pub fn new(_: &eframe::CreationContext<'_>) -> Option<Self> {
        None
    }

    pub fn raise(&mut self, _: &Activation) -> Result<(), String> {
        Ok(())
    }

    pub fn is_wayland(&self) -> bool {
        false
    }
}
