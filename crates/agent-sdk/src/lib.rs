//! A verified round shared by embedded agents and the service.
//! The caller owns the session, storage, lease, model and tool implementations.
//! This crate never opens a socket or resolves a credential on its own.
use std::future::Future;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure<E> {
    Canceled(E),
    State(E),
    Model(E),
    Denied(E),
    Tool(E),
}
impl<E> Failure<E> {
    pub fn into_inner(self) -> E {
        match self {
            Self::Canceled(e)
            | Self::State(e)
            | Self::Model(e)
            | Self::Denied(e)
            | Self::Tool(e) => e,
        }
    }
}

pub enum Admission<O> {
    /// A host-verified plan may run through its normal dispatcher.
    Dispatch,
    /// A reply, clarification, approval wait or repair consumed this round.
    Complete(O),
}

pub trait StateStore {
    type State: Send;
    type Error: Send;
    type Plan: Send;
    type Output: Send;
    /// Re-read authoritative cancellation and claim state at each boundary.
    fn check(&mut self, state: &Self::State) -> Result<(), Failure<Self::Error>>;
    /// Record the proposed action before any tool can run.
    fn record(&mut self, state: &mut Self::State, plan: &Self::Plan) -> Result<(), Self::Error>;
}
pub trait Model: StateStore {
    /// Return one proposal, including any host verifier evidence.
    fn plan(
        &mut self,
        state: &mut Self::State,
    ) -> impl Future<Output = Result<Self::Plan, Self::Error>> + Send;
}
pub trait Tools: Model {
    /// Implement the host's policy. An absent grant must fail closed.
    fn admit(
        &mut self,
        state: &mut Self::State,
        plan: &Self::Plan,
    ) -> Result<Admission<Self::Output>, Failure<Self::Error>>;
    /// Commit receipts in the host transaction before reporting success.
    fn dispatch(
        &mut self,
        state: &mut Self::State,
        plan: Self::Plan,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + Send;
}

pub async fn run_round<H: Tools + Send>(
    host: &mut H,
    state: &mut H::State,
) -> Result<H::Output, Failure<H::Error>> {
    host.check(state)?;
    let plan = host.plan(state).await.map_err(Failure::Model)?;
    host.check(state)?;
    host.record(state, &plan).map_err(Failure::State)?;
    match host.admit(state, &plan)? {
        Admission::Complete(out) => Ok(out),
        Admission::Dispatch => {
            host.check(state)?;
            host.dispatch(state, plan).await.map_err(Failure::Tool)
        }
    }
}
