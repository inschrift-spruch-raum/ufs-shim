use std::{path::Path, sync::Arc};

use crate::platform::{self, NativeBindPhase, Platform, PlatformError, PlatformKind};
use crate::session::Session;
use crate::{Config, Filesystem};

pub(super) struct Attempt<F: Filesystem> {
    pub kind: PlatformKind,
    pub platform: Platform,
    pub session: Arc<Session<F>>,
}

pub(super) struct Choice<F: Filesystem> {
    pub attempt: Attempt<F>,
    pub phase: Option<NativeBindPhase>,
    rejected: Vec<Rejection>,
}

pub(super) struct Rejection {
    pub kind: PlatformKind,
    pub error: PlatformError,
}

pub(super) enum SelectError {
    NoCandidate(Vec<Rejection>),
    Failed(Rejection),
}

#[cfg(test)]
type TestPrepare<F> =
    dyn Fn(PlatformKind, &Arc<Session<F>>) -> Result<Platform, PlatformError> + Send + Sync;

/// Order is policy here; preparation itself is an adapter operation.
pub(super) struct Candidates<F: Filesystem> {
    order: &'static [PlatformKind],
    #[cfg(test)]
    test_prepare: Option<Box<TestPrepare<F>>>,
    #[cfg(not(test))]
    filesystem: std::marker::PhantomData<fn() -> F>,
}

impl<F: Filesystem> Candidates<F> {
    pub(super) const fn native() -> Self {
        let order: &'static [PlatformKind] = if cfg!(windows) {
            &[PlatformKind::WinFsp, PlatformKind::Dokan]
        } else if cfg!(target_os = "linux") {
            &[PlatformKind::Fuser]
        } else {
            &[]
        };
        Self {
            order,
            #[cfg(test)]
            test_prepare: None,
            #[cfg(not(test))]
            filesystem: std::marker::PhantomData,
        }
    }

    pub(super) fn choose(
        &self, filesystem: &Arc<F>, config: &Arc<Config>, locked: Option<PlatformKind>,
        prior: Option<Choice<F>>, target: Option<&Path>,
    ) -> Result<Choice<F>, SelectError> {
        let (mut prepared, mut rejected) = prior.map_or_else(
            || (None, Vec::new()),
            |prior| (Some(prior.attempt), prior.rejected),
        );
        #[cfg(test)]
        let prepare = self.test_prepare.as_deref().unwrap_or(&platform::prepare);
        #[cfg(not(test))]
        let prepare = platform::prepare;
        for kind in self
            .order
            .iter()
            .copied()
            .filter(|kind| locked.is_none_or(|locked| locked == *kind))
        {
            let attempt = if let Some(cached) = &prepared {
                if cached.kind != kind {
                    continue;
                }
                prepared
                    .take()
                    .expect("a matching prepared candidate exists")
            } else {
                match Self::prepare(kind, filesystem, config, prepare) {
                    Ok(attempt) => attempt,
                    Err(error) if error.can_skip_candidate() => {
                        rejected.push(Rejection { kind, error });
                        continue;
                    }
                    Err(error) => return Err(SelectError::Failed(Rejection { kind, error })),
                }
            };
            match target
                .map(|path| attempt.platform.check_target(path))
                .transpose()
            {
                Ok(phase) => {
                    return Ok(Choice {
                        attempt,
                        phase,
                        rejected,
                    });
                }
                Err(error) => {
                    attempt.platform.abandon();
                    if !error.can_skip_candidate() {
                        return Err(SelectError::Failed(Rejection { kind, error }));
                    }
                    rejected.push(Rejection { kind, error });
                }
            }
        }
        Err(SelectError::NoCandidate(rejected))
    }

    fn prepare(
        kind: PlatformKind, filesystem: &Arc<F>, config: &Arc<Config>,
        prepare: impl FnOnce(PlatformKind, &Arc<Session<F>>) -> Result<Platform, PlatformError>,
    ) -> Result<Attempt<F>, PlatformError> {
        kind.check_requirements(config)?;
        let session = Arc::new(Session::new(Arc::clone(filesystem), Arc::clone(config)));
        let platform = prepare(kind, &session)?;
        Ok(Attempt {
            kind,
            platform,
            session,
        })
    }

    #[cfg(test)]
    pub(super) fn test(
        order: &'static [PlatformKind],
        prepare: impl Fn(PlatformKind, &Arc<Session<F>>) -> Result<Platform, PlatformError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            order,
            test_prepare: Some(Box::new(prepare)),
        }
    }
}
