use std::{fmt, path::Path, sync::Arc};

use crate::platform::{NativeBindPhase, PlatformError, PlatformKind};
use crate::{Config, Filesystem, FsError, VolumeOptions};

use super::select::{Attempt, Candidates, Rejection, SelectError};
use super::state::State;

/// The same control object owns preparation, binding, serving and retirement.
pub struct Mount<F: Filesystem> {
    filesystem: Arc<F>,
    config: Arc<Config>,
    candidates: Candidates<F>,
    state: State<F>,
    locked: Option<PlatformKind>,
}

impl<F: Filesystem> Mount<F> {
    /// Negotiate portable settings once and prepare a candidate without binding.
    ///
    /// # Errors
    /// Returns a preparation error if initialization, validation, or candidate
    /// selection fails.
    pub fn new(filesystem: F, options: VolumeOptions) -> Result<Self, MountError> {
        Self::with_candidates(filesystem, options, Candidates::native())
    }

    pub(super) fn with_candidates(
        mut filesystem: F, options: VolumeOptions, candidates: Candidates<F>,
    ) -> Result<Self, MountError> {
        let mut config = Config::draft(options);
        filesystem
            .init(&mut config)
            .map_err(|error| MountError::Init { error })?;
        config
            .validate(options)
            .map_err(|reason| MountError::InvalidConfig { reason })?;
        let filesystem = Arc::new(filesystem);
        let config = Arc::new(config);
        let choice = candidates
            .choose(&filesystem, &config, None, None, None)
            .map_err(|error| MountError::selection(MountStage::Prepare, error))?;
        Ok(Self {
            filesystem,
            config,
            candidates,
            state: State::Unbound(Some(choice)),
            locked: None,
        })
    }

    /// The validated, immutable negotiation result; this is not a readiness check.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Select a compatible candidate for this local target. This never starts
    /// application I/O. Some native adapters reserve the target at this step.
    ///
    /// # Errors
    /// Returns the binding stage and cause. Retirement may require `wait`.
    pub fn bind(&mut self, mount_point: &Path) -> Result<(), MountError> {
        let State::Unbound(prior) = &mut self.state else {
            return Err(MountError::InvalidState {
                stage: MountStage::Bind,
            });
        };
        if !is_local_absolute(mount_point) {
            return Err(MountError::InvalidTarget);
        }
        let choice = self
            .candidates
            .choose(
                &self.filesystem,
                &self.config,
                self.locked,
                prior.take(),
                Some(mount_point),
            )
            .map_err(|error| MountError::selection(MountStage::Bind, error))?;
        let mut attempt = choice.attempt;
        if choice.phase == Some(NativeBindPhase::OnBind) {
            self.locked = Some(attempt.kind);
        }
        if let Err(error) = attempt.platform.bind(mount_point) {
            return Err(self.retire_failed(MountStage::Bind, attempt, error));
        }
        self.state = State::Bound(attempt);
        Ok(())
    }

    /// Start the bound native session and accept application requests on readiness.
    ///
    /// # Errors
    /// Returns an error for invalid state, failed native startup, or failed handshake.
    /// If cleanup is pending, the same object retains the native owner.
    pub fn mount(&mut self) -> Result<(), MountError> {
        if !matches!(self.state, State::Bound(_)) {
            return Err(MountError::InvalidState {
                stage: MountStage::Start,
            });
        }
        let State::Bound(mut attempt) = self.state.take() else {
            unreachable!()
        };
        self.locked = Some(attempt.kind);
        if let Err(error) = attempt.platform.start() {
            return Err(self.retire_failed(MountStage::Start, attempt, error));
        }
        if !attempt.session.is_serving() {
            return Err(self.retire_failed(
                MountStage::Start,
                attempt,
                PlatformError::Failed("native session did not publish readiness".into()),
            ));
        }
        self.state = State::Running(attempt);
        Ok(())
    }

    /// Revoke an unstarted binding or ask the running native owner to stop. A
    /// successful request is not confirmation of exit; use `wait` for that.
    ///
    /// # Errors
    /// If the native owner rejects the request, it is retained and may be retried.
    pub fn unmount(&mut self) -> Result<(), UnmountError> {
        let state = self.state.take();
        match state {
            State::Unbound(_) => self.state = state,
            State::Stopping(mut attempt) => {
                let result = attempt.platform.request_stop();
                let platform = attempt.kind.label();
                self.state = State::Stopping(attempt);
                result.map_err(|error| UnmountError::native(platform, error))?;
            }
            State::Bound(mut attempt) => {
                attempt.session.close_application_gate();
                let result = attempt.platform.request_stop();
                let platform = attempt.kind.label();
                if result.is_ok() && attempt.platform.exited() && attempt.session.try_finish() {
                    return Ok(());
                }
                // It may already be partially unbound; do not start it again.
                self.state = State::Stopping(attempt);
                result.map_err(|error| UnmountError::native(platform, error))?;
            }
            State::Running(mut attempt) => {
                attempt.session.close_application_gate();
                let result = attempt.platform.request_stop();
                let platform = attempt.kind.label();
                if result.as_ref().is_err_and(PlatformError::is_stop_rejected) {
                    attempt.session.resume_after_rejected_stop();
                    self.state = State::Running(attempt);
                } else {
                    self.state = State::Stopping(attempt);
                }
                result.map_err(|error| UnmountError::native(platform, error))?;
            }
        }
        Ok(())
    }

    /// Wait on the control thread for native termination and release of in-flight
    /// requests. Does not start a stop and is not a persistence barrier.
    ///
    /// # Errors
    /// Reports an unconfirmed native exit while keeping the native owner available.
    pub fn wait(&mut self) -> Result<StopReport, WaitError> {
        if !matches!(self.state, State::Running(_) | State::Stopping(_)) {
            return Ok(StopReport::Idle);
        }
        let (mut attempt, stopping) = match self.state.take() {
            State::Running(attempt) => (attempt, false),
            State::Stopping(attempt) => (attempt, true),
            _ => unreachable!(),
        };
        match attempt.platform.wait_exit() {
            Ok(exit) => {
                attempt.session.finish();
                Ok(match exit {
                    None => StopReport::Stopped,
                    Some(reason) => StopReport::Disconnected { reason },
                })
            }
            Err(error) => {
                let platform = attempt.kind.label();
                self.state = if stopping {
                    State::Stopping(attempt)
                } else {
                    State::Running(attempt)
                };
                Err(WaitError {
                    platform,
                    reason: error.into_message(),
                })
            }
        }
    }

    fn retire_failed(
        &mut self, stage: MountStage, mut attempt: Attempt<F>, error: PlatformError,
    ) -> MountError {
        attempt.session.close_application_gate();
        let stop_error = attempt.platform.request_stop().err();
        let cleanup_pending = !attempt.platform.exited() || !attempt.session.try_finish();
        let platform = attempt.kind.label();
        if cleanup_pending {
            self.state = State::Stopping(attempt);
        }
        MountError::Native {
            stage,
            platform,
            reason: error.into_message(),
            cleanup_pending,
            cleanup_error: stop_error.map(PlatformError::into_message),
        }
    }
}

impl<F: Filesystem> Drop for Mount<F> {
    fn drop(&mut self) {
        match self.state.take() {
            State::Bound(attempt) | State::Running(attempt) | State::Stopping(attempt) => {
                attempt.session.close_application_gate();
                attempt.platform.abandon();
            }
            State::Unbound(Some(choice)) => choice.attempt.platform.abandon(),
            State::Unbound(None) => {}
        }
    }
}

#[cfg(windows)]
fn is_local_absolute(target: &Path) -> bool {
    use std::path::{Component, Prefix};
    target.is_absolute()
        && matches!(target.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && !target.as_os_str().as_encoded_bytes().contains(&0)
}

#[cfg(not(windows))]
fn is_local_absolute(target: &Path) -> bool {
    target.is_absolute() && !target.as_os_str().as_encoded_bytes().contains(&0)
}

/// Public mount phase, separate from framework-specific callback names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MountStage {
    Prepare,
    Bind,
    Start,
}

/// Why a platform candidate could not be used without native side effects.
#[derive(Debug)]
pub struct CandidateRejection {
    pub platform: &'static str,
    pub reason: String,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum MountError {
    Init {
        error: FsError,
    },
    InvalidConfig {
        reason: &'static str,
    },
    InvalidState {
        stage: MountStage,
    },
    InvalidTarget,
    NoCandidate {
        stage: MountStage,
        rejected: Vec<CandidateRejection>,
    },
    Native {
        stage: MountStage,
        platform: &'static str,
        reason: String,
        cleanup_pending: bool,
        cleanup_error: Option<String>,
    },
}

impl MountError {
    fn selection(stage: MountStage, error: SelectError) -> Self {
        let diagnostic = |Rejection { kind, error }: Rejection| CandidateRejection {
            platform: kind.label(),
            reason: error.into_message(),
        };
        match error {
            SelectError::NoCandidate(rejected) => Self::NoCandidate {
                stage,
                rejected: rejected.into_iter().map(diagnostic).collect(),
            },
            SelectError::Failed(rejected) => {
                let CandidateRejection { platform, reason } = diagnostic(rejected);
                Self::Native {
                    stage,
                    platform,
                    reason,
                    cleanup_pending: false,
                    cleanup_error: None,
                }
            }
        }
    }
}

impl fmt::Display for MountError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Init { error } => write!(out, "filesystem initialization failed: {error}"),
            Self::InvalidConfig { reason } => {
                write!(out, "invalid filesystem configuration: {reason}")
            }
            Self::InvalidState { stage } => {
                write!(out, "cannot {stage:?} in the current mount state")
            }
            Self::InvalidTarget => {
                out.write_str("the target must be a local absolute directory or drive root")
            }
            Self::NoCandidate { stage, rejected } => {
                write!(out, "{stage:?}: no suitable filesystem platform")?;
                for r in rejected {
                    write!(out, "; {}: {}", r.platform, r.reason)?;
                }
                Ok(())
            }
            Self::Native {
                stage,
                platform,
                reason,
                cleanup_pending,
                cleanup_error,
            } => {
                write!(out, "{platform} {stage:?} failed: {reason}")?;
                if *cleanup_pending {
                    out.write_str("; cleanup still pending")?;
                }
                if let Some(error) = cleanup_error {
                    write!(out, "; stop: {error}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for MountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Init { error } => Some(error),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct UnmountError {
    pub platform: &'static str,
    pub reason: String,
}

impl UnmountError {
    fn native(platform: &'static str, error: PlatformError) -> Self {
        Self {
            platform,
            reason: error.into_message(),
        }
    }
}

impl fmt::Display for UnmountError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} stop failed: {}", self.platform, self.reason)
    }
}

impl std::error::Error for UnmountError {}

#[derive(Debug)]
pub struct WaitError {
    pub platform: &'static str,
    pub reason: String,
}

impl fmt::Display for WaitError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} exit not confirmed: {}", self.platform, self.reason)
    }
}

impl std::error::Error for WaitError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StopReport {
    /// No native session or pending cleanup needed waiting.
    Idle,
    Stopped,
    /// Native exit was abnormal, but the binding and retained resources are gone.
    Disconnected {
        reason: String,
    },
}
