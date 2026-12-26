use agent_sdk::{run_round, Admission, Failure, Model, StateStore, Tools};

#[derive(Default)]
struct Host {
    canceled: bool,
    cancel_after_plan: bool,
    deny: bool,
    fail_model: bool,
    fail_store: bool,
    tool_error: bool,
    events: Vec<&'static str>,
}
impl StateStore for Host {
    type State = usize;
    type Error = &'static str;
    type Plan = usize;
    type Output = usize;
    fn check(&mut self, _: &usize) -> Result<(), Failure<Self::Error>> {
        if self.canceled {
            return Err(Failure::Canceled("canceled"));
        }
        Ok(())
    }
    fn record(&mut self, _: &mut usize, _: &usize) -> Result<(), Self::Error> {
        self.events.push("record");
        if self.fail_store {
            return Err("offline");
        }
        Ok(())
    }
}
impl Model for Host {
    async fn plan(&mut self, value: &mut usize) -> Result<usize, Self::Error> {
        self.events.push("model");
        self.canceled = self.cancel_after_plan;
        if self.fail_model {
            return Err("offline");
        }
        Ok(*value)
    }
}
impl Tools for Host {
    fn admit(
        &mut self,
        _: &mut usize,
        plan: &usize,
    ) -> Result<Admission<usize>, Failure<Self::Error>> {
        self.events.push("policy");
        if self.deny {
            return Err(Failure::Denied("denied"));
        }
        Ok(if *plan == 0 {
            Admission::Dispatch
        } else {
            Admission::Complete(*plan)
        })
    }
    async fn dispatch(&mut self, value: &mut usize, _: usize) -> Result<usize, Self::Error> {
        self.events.push("tool");
        if self.tool_error {
            return Err("offline");
        }
        *value += 1;
        Ok(*value)
    }
}
#[tokio::test]
async fn one_call_then_answer_without_replay() {
    let mut h = Host::default();
    let mut state = 0;
    for _ in 0..2 {
        assert_eq!(run_round(&mut h, &mut state).await, Ok(1));
    }
    assert_eq!(
        h.events,
        ["model", "record", "policy", "tool", "model", "record", "policy"]
    );
}
#[tokio::test]
async fn cancellation_and_policy_errors_are_not_tool_errors() {
    for (mut host, error) in [
        (
            Host {
                canceled: true,
                ..Host::default()
            },
            Failure::Canceled("canceled"),
        ),
        (
            Host {
                cancel_after_plan: true,
                ..Host::default()
            },
            Failure::Canceled("canceled"),
        ),
        (
            Host {
                deny: true,
                ..Host::default()
            },
            Failure::Denied("denied"),
        ),
        (
            Host {
                fail_model: true,
                ..Host::default()
            },
            Failure::Model("offline"),
        ),
        (
            Host {
                fail_store: true,
                ..Host::default()
            },
            Failure::State("offline"),
        ),
        (
            Host {
                tool_error: true,
                ..Host::default()
            },
            Failure::Tool("offline"),
        ),
    ] {
        let mut state = 0;
        assert_eq!(run_round(&mut host, &mut state).await, Err(error));
        assert_eq!(state, 0);
        assert_eq!(
            host.events.contains(&"tool"),
            matches!(error, Failure::Tool(_))
        );
    }
}
