//! Quit confirmation & async-cleanup coordination state machine (`Model/QuitCoordinator.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrQuitPhase {
    Idle,
    CleaningUp,
    ReadyToQuit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrTerminateReply {
    TerminateNow,
    TerminateLater,
    TerminateCancel,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrQuitMachineState {
    pub phase: ShBrQuitPhase,
    pub awaiting_reply: bool,
    pub attempt: i64,
    pub cleanup_started: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrQuitShouldTerminateResult {
    pub state: ShBrQuitMachineState,
    pub reply: ShBrTerminateReply,
    pub start_attempt: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrQuitCleanupFinishedResult {
    pub state: ShBrQuitMachineState,
    pub send_reply: Option<bool>,
    pub call_terminate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrQuitUnwindResult {
    pub state: ShBrQuitMachineState,
    pub send_reply_false: bool,
}

#[uniffi::export]
pub fn sh_br_quit_initial_state() -> ShBrQuitMachineState {
    ShBrQuitMachineState {
        phase: ShBrQuitPhase::Idle,
        awaiting_reply: false,
        attempt: 0,
        cleanup_started: false,
    }
}

#[uniffi::export]
pub fn sh_br_quit_should_terminate(state: ShBrQuitMachineState) -> ShBrQuitShouldTerminateResult {
    match state.phase {
        ShBrQuitPhase::ReadyToQuit => ShBrQuitShouldTerminateResult {
            state,
            reply: ShBrTerminateReply::TerminateNow,
            start_attempt: None,
        },
        ShBrQuitPhase::CleaningUp => ShBrQuitShouldTerminateResult {
            state,
            reply: ShBrTerminateReply::TerminateCancel,
            start_attempt: None,
        },
        ShBrQuitPhase::Idle => {
            let next_attempt = state.attempt + 1;
            ShBrQuitShouldTerminateResult {
                state: ShBrQuitMachineState {
                    phase: ShBrQuitPhase::CleaningUp,
                    awaiting_reply: true,
                    attempt: next_attempt,
                    cleanup_started: false,
                },
                reply: ShBrTerminateReply::TerminateLater,
                start_attempt: Some(next_attempt),
            }
        }
    }
}

#[uniffi::export]
pub fn sh_br_quit_mark_cleanup_started(
    mut state: ShBrQuitMachineState,
    attempt: i64,
) -> Option<ShBrQuitMachineState> {
    if attempt != state.attempt {
        return None;
    }
    state.cleanup_started = true;
    Some(state)
}

#[uniffi::export]
pub fn sh_br_quit_cleanup_finished(
    state: ShBrQuitMachineState,
    attempt: i64,
    proceed: bool,
) -> ShBrQuitCleanupFinishedResult {
    if attempt != state.attempt || state.phase != ShBrQuitPhase::CleaningUp {
        return ShBrQuitCleanupFinishedResult {
            state,
            send_reply: None,
            call_terminate: false,
        };
    }
    let awaiting_reply = state.awaiting_reply;
    let next_state = ShBrQuitMachineState {
        phase: if proceed {
            ShBrQuitPhase::ReadyToQuit
        } else {
            ShBrQuitPhase::Idle
        },
        awaiting_reply: false,
        attempt: state.attempt,
        cleanup_started: state.cleanup_started,
    };
    if awaiting_reply {
        ShBrQuitCleanupFinishedResult {
            state: next_state,
            send_reply: Some(proceed),
            call_terminate: false,
        }
    } else {
        ShBrQuitCleanupFinishedResult {
            state: next_state,
            send_reply: None,
            call_terminate: proceed,
        }
    }
}

#[uniffi::export]
pub fn sh_br_quit_unwind_if_not_started(
    state: ShBrQuitMachineState,
    attempt: i64,
) -> ShBrQuitUnwindResult {
    if attempt != state.attempt
        || state.cleanup_started
        || state.phase != ShBrQuitPhase::CleaningUp
        || !state.awaiting_reply
    {
        return ShBrQuitUnwindResult {
            state,
            send_reply_false: false,
        };
    }
    ShBrQuitUnwindResult {
        state: ShBrQuitMachineState {
            phase: ShBrQuitPhase::CleaningUp,
            awaiting_reply: false,
            attempt: state.attempt,
            cleanup_started: false,
        },
        send_reply_false: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_loop_source_replies_within_same_request() {
        let s0 = sh_br_quit_initial_state();
        let r1 = sh_br_quit_should_terminate(s0);
        assert_eq!(r1.reply, ShBrTerminateReply::TerminateLater);
        assert_eq!(r1.start_attempt, Some(1));

        let s1 = sh_br_quit_mark_cleanup_started(r1.state, 1).unwrap();
        let unwind = sh_br_quit_unwind_if_not_started(s1, 1);
        assert!(!unwind.send_reply_false);

        let done = sh_br_quit_cleanup_finished(unwind.state, 1, true);
        assert_eq!(done.send_reply, Some(true));
        assert!(!done.call_terminate);
        assert_eq!(done.state.phase, ShBrQuitPhase::ReadyToQuit);
    }

    #[test]
    fn main_queue_unwinds_then_terminates_after_cleanup() {
        let r1 = sh_br_quit_should_terminate(sh_br_quit_initial_state());
        let unwind = sh_br_quit_unwind_if_not_started(r1.state, 1);
        assert!(unwind.send_reply_false);

        // Repeat quit during cleanup cancels.
        let repeat = sh_br_quit_should_terminate(unwind.state.clone());
        assert_eq!(repeat.reply, ShBrTerminateReply::TerminateCancel);

        let s2 = sh_br_quit_mark_cleanup_started(unwind.state, 1).unwrap();
        let done = sh_br_quit_cleanup_finished(s2, 1, true);
        assert_eq!(done.send_reply, None);
        assert!(done.call_terminate);

        let r2 = sh_br_quit_should_terminate(done.state);
        assert_eq!(r2.reply, ShBrTerminateReply::TerminateNow);
    }

    #[test]
    fn declined_cleanup_returns_to_idle() {
        let r1 = sh_br_quit_should_terminate(sh_br_quit_initial_state());
        let s1 = sh_br_quit_mark_cleanup_started(r1.state, 1).unwrap();
        let done = sh_br_quit_cleanup_finished(s1, 1, false);
        assert_eq!(done.send_reply, Some(false));
        assert_eq!(done.state.phase, ShBrQuitPhase::Idle);

        let r2 = sh_br_quit_should_terminate(done.state);
        assert_eq!(r2.reply, ShBrTerminateReply::TerminateLater);
        assert_eq!(r2.start_attempt, Some(2));
    }
}
