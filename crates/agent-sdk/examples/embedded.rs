use agent_sdk::{run_round, Admission, Failure, Model, StateStore, Tools};

#[derive(Default)]
struct Memory {
    receipt: Option<usize>,
    proposals: usize,
}
enum Action {
    Count(String),
    Answer(usize),
}
struct Local {
    allow_count: bool,
    canceled: bool,
}
impl StateStore for Local {
    type State = Memory;
    type Error = &'static str;
    type Plan = Action;
    type Output = Option<usize>;
    fn check(&mut self, _: &Memory) -> Result<(), Failure<Self::Error>> {
        if self.canceled {
            return Err(Failure::Canceled("canceled"));
        }
        Ok(())
    }
    fn record(&mut self, state: &mut Memory, _: &Action) -> Result<(), Self::Error> {
        state.proposals += 1;
        Ok(())
    }
}
impl Model for Local {
    async fn plan(&mut self, state: &mut Memory) -> Result<Action, Self::Error> {
        Ok(match state.receipt {
            Some(value) => Action::Answer(value),
            None => Action::Count("one tool call".into()),
        })
    }
}
impl Tools for Local {
    fn admit(
        &mut self,
        state: &mut Memory,
        plan: &Action,
    ) -> Result<Admission<Option<usize>>, Failure<Self::Error>> {
        match plan {
            Action::Count(_) if self.allow_count && state.receipt.is_none() => {
                Ok(Admission::Dispatch)
            }
            Action::Answer(value) if state.receipt == Some(*value) => {
                Ok(Admission::Complete(Some(*value)))
            }
            _ => Err(Failure::Denied("not_granted")),
        }
    }
    async fn dispatch(
        &mut self,
        state: &mut Memory,
        plan: Action,
    ) -> Result<Option<usize>, Self::Error> {
        let Action::Count(text) = plan else {
            return Err("invalid_call");
        };
        state.receipt = Some(text.split_whitespace().count());
        Ok(None)
    }
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut host = Local {
        allow_count: true,
        canceled: false,
    };
    let mut memory = Memory::default();
    for _ in 0..2 {
        if let Some(answer) = run_round(&mut host, &mut memory)
            .await
            .expect("authorized round")
        {
            println!("{answer}");
            return;
        }
    }
    panic!("budget exhausted");
}
