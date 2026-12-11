//! Platform-independent transaction sequencing around the shared updater Engine.
//!
//! Platform adapters own process launch/observation and filesystem/channel
//! operations. This coordinator owns only the behavior-preserving sequence
//! between the Engine's preparation and handoff transitions.

/// The narrow Engine surface needed by the application-side handoff sequence.
/// Implementations delegate directly to the shared transaction Engine.
pub trait HandoffEngine {
    type Outcome: PartialEq;
    type Error;

    fn prepare(&mut self) -> Result<Self::Outcome, Self::Error>;
    fn prepared_outcome(&self) -> Self::Outcome;
    fn hand_over(&mut self) -> Result<(), Self::Error>;
}

/// Failure while preparing and handing a transaction to its platform helper.
#[derive(Debug, PartialEq, Eq)]
pub enum HandoffError<O, E> {
    Prepare(E),
    UnexpectedOutcome(O),
    Handoff(E),
}

/// Execute the common application-side transaction sequence.
///
/// Existing adapters map this error to their established user-facing error
/// contract. In particular, a non-success prepare outcome never advances the
/// journal to `WaitingForExit` and never launches a helper.
pub fn prepare_and_hand_over<E: HandoffEngine>(
    engine: &mut E,
) -> Result<(), HandoffError<E::Outcome, E::Error>> {
    let outcome = engine.prepare().map_err(HandoffError::Prepare)?;
    if outcome != engine.prepared_outcome() {
        return Err(HandoffError::UnexpectedOutcome(outcome));
    }
    engine.hand_over().map_err(HandoffError::Handoff)
}

#[cfg(test)]
mod tests {
    use super::{HandoffEngine, HandoffError, prepare_and_hand_over};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Outcome {
        Ready,
        Failed,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Error {
        Prepare,
        Handoff,
    }

    struct FakeEngine {
        calls: Vec<&'static str>,
        prepare: Result<Outcome, Error>,
        hand_over: Result<(), Error>,
    }

    impl Default for FakeEngine {
        fn default() -> Self {
            Self {
                calls: Vec::new(),
                prepare: Err(Error::Prepare),
                hand_over: Err(Error::Handoff),
            }
        }
    }

    impl HandoffEngine for FakeEngine {
        type Outcome = Outcome;
        type Error = Error;

        fn prepare(&mut self) -> Result<Self::Outcome, Self::Error> {
            self.calls.push("prepare");
            self.prepare
        }

        fn prepared_outcome(&self) -> Self::Outcome {
            Outcome::Ready
        }

        fn hand_over(&mut self) -> Result<(), Self::Error> {
            self.calls.push("hand_over");
            self.hand_over
        }
    }

    #[test]
    fn successful_sequence_prepares_then_hands_over_once() {
        let mut engine = FakeEngine {
            prepare: Ok(Outcome::Ready),
            hand_over: Ok(()),
            ..FakeEngine::default()
        };

        assert_eq!(prepare_and_hand_over(&mut engine), Ok(()));
        assert_eq!(engine.calls, ["prepare", "hand_over"]);
    }

    #[test]
    fn prepare_error_stops_before_handoff_and_preserves_error() {
        let mut engine = FakeEngine {
            prepare: Err(Error::Prepare),
            ..FakeEngine::default()
        };

        assert_eq!(
            prepare_and_hand_over(&mut engine),
            Err(HandoffError::Prepare(Error::Prepare))
        );
        assert_eq!(engine.calls, ["prepare"]);
    }

    #[test]
    fn non_ready_outcome_stops_before_handoff() {
        let mut engine = FakeEngine {
            prepare: Ok(Outcome::Failed),
            ..FakeEngine::default()
        };

        assert_eq!(
            prepare_and_hand_over(&mut engine),
            Err(HandoffError::UnexpectedOutcome(Outcome::Failed))
        );
        assert_eq!(engine.calls, ["prepare"]);
    }

    #[test]
    fn handoff_error_is_preserved_after_successful_prepare() {
        let mut engine = FakeEngine {
            prepare: Ok(Outcome::Ready),
            hand_over: Err(Error::Handoff),
            ..FakeEngine::default()
        };

        assert_eq!(
            prepare_and_hand_over(&mut engine),
            Err(HandoffError::Handoff(Error::Handoff))
        );
        assert_eq!(engine.calls, ["prepare", "hand_over"]);
    }
}
