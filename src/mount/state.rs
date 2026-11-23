use crate::Filesystem;

use super::select::{Attempt, Choice};

pub(super) enum State<F: Filesystem> {
    Unbound(Option<Choice<F>>),
    Bound(Attempt<F>),
    Running(Attempt<F>),
    Stopping(Attempt<F>),
}

impl<F: Filesystem> State<F> {
    pub(super) fn take(&mut self) -> Self {
        std::mem::replace(self, Self::Unbound(None))
    }
}
