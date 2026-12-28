//! Work on another thread than the window's.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use anyhow::{Context, Result};
use eframe::egui;

/// Work on another thread. The window is repainted when it is done.
pub struct Job<T>(Receiver<Result<T>>);

impl<T: Send + 'static> Job<T> {
    pub fn start(ctx: &egui::Context, work: impl FnOnce() -> Result<T> + Send + 'static) -> Self {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // the receiver is gone when the window was closed: then nobody wants the result
            let _ = sender.send(work());
            ctx.request_repaint();
        });
        Self(receiver)
    }

    /// The result, once.
    pub fn finished(&self) -> Option<Result<T>> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("the work stopped unexpectedly (a bug)"))),
        }
    }

    /// Blocks until it is done.
    pub fn wait(self) -> Result<T> {
        self.0.recv().context("the work stopped unexpectedly (a bug)")?
    }
}
