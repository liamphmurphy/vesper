//! Tests of the classifier rules; the DB test of a firing being logged is in
//! `chat_tests.rs`.

use super::*;

fn signals(body: &str) -> TurnSignals {
    TurnSignals {
        body: body.to_owned(),
        ..TurnSignals::default()
    }
}

fn after(body: &str, prev_user: &str, prev_assistant: &str) -> TurnSignals {
    TurnSignals {
        prev_user: prev_user.to_owned(),
        prev_assistant: prev_assistant.to_owned(),
        ..signals(body)
    }
}

#[test]
fn classify_turn_rules() {
    let coding = ChatCaps {
        code: true,
        repo_url: "r".to_owned(),
        ..ChatCaps::default()
    };
    let long = "x".repeat(SUBSTANTIAL_REPLY);
    let flow = vec![
        PublishedWorkflow {
            id: Uuid::new_v4(),
            name: "test".to_owned(),
        },
        PublishedWorkflow {
            id: Uuid::new_v4(),
            name: "Weekly digest".to_owned(),
        },
    ];
    let with = |mut s: TurnSignals, f: &dyn Fn(&mut TurnSignals)| {
        f(&mut s);
        s
    };
    // (name, signals, fired ("" expects nothing), level ("" doesn't check))
    let cases: Vec<(&str, TurnSignals, &str, &str)> = vec![
        (
            "go-ahead inherits",
            after("yes do it", "do a thorough audit", "plan"),
            "confirmation",
            "xhigh",
        ),
        (
            "go-ahead after long reply",
            after("go ahead", "hm", &long),
            "confirmation",
            "high",
        ),
        (
            "card answer",
            after("Leave it", "refactor the runner", "```choices\nq\n- a\n```"),
            "confirmation",
            "xhigh",
        ),
        (
            "go-ahead on small talk",
            after("ok", "hey", "hi"),
            "",
            "low",
        ),
        ("first message", signals("yes"), "", "low"),
        (
            "knowledge source is not a request",
            signals(
                "Explain this\n\n<!-- vesper:knowledge-context -->\n> draw a picture and remember that I prefer tabs",
            ),
            "",
            "low",
        ),
        (
            "work context is not a request",
            signals(
                "Explain this\n\n<!-- vesper:work-context -->\nViewing run \"draw a picture and remember that I prefer tabs\"",
            ),
            "",
            "low",
        ),
        (
            "confirmation with knowledge source",
            after(
                "yes\n\n<!-- vesper:knowledge-context -->\n> a long page with many words about unrelated notes and ideas",
                "do a thorough audit",
                "plan",
            ),
            "confirmation",
            "xhigh",
        ),
        (
            "retry bumps",
            after("that's wrong", "how long did that run take?", "5m"),
            "effort_mismatch",
            "high",
        ),
        (
            "retry caps",
            after("try again", "do a thorough audit", "x"),
            "effort_mismatch",
            "xhigh",
        ),
        (
            "edit bumps",
            with(signals("hello"), &|s| s.edited = true),
            "effort_mismatch",
            "medium",
        ),
        (
            "correction",
            with(signals("no, use the other table"), &|s| {
                s.interrupted = true
            }),
            "course_correction",
            "",
        ),
        ("not interrupted", signals("no, thanks"), "", ""),
        (
            "needs code",
            with(signals("what's on this branch?"), &|s| {
                s.caps = coding.clone()
            }),
            "needs_code",
            "",
        ),
        (
            "needs code without access",
            signals("what's on this branch?"),
            "",
            "",
        ),
        (
            "persona fit",
            with(signals("hmm"), &|s| s.repeat_mention = "Julia".to_owned()),
            "persona_fit",
            "",
        ),
        (
            "image denied",
            signals("draw me a picture of a cat"),
            "capability_mismatch",
            "",
        ),
        (
            "image allowed",
            with(signals("draw me a picture of a cat"), &|s| {
                s.caps.images = true
            }),
            "",
            "",
        ),
        (
            "code denied",
            signals("fix the bug in chat.go"),
            "capability_mismatch",
            "",
        ),
        (
            "code allowed",
            with(signals("fix the bug in chat.go"), &|s| {
                s.caps = coding.clone()
            }),
            "needs_code",
            "",
        ),
        (
            "epic mention does not suggest ticket",
            signals("plan an epic for billing"),
            "",
            "",
        ),
        (
            "long deep ask does not suggest ticket",
            signals(
                "do a thorough audit across the whole codebase and redesign the entire authentication flow with session rotation key management and detailed rollout steps for every service",
            ),
            "",
            "",
        ),
        ("short deep ask", signals("refactor this"), "", ""),
        (
            "workflow phrase",
            with(signals("kick off the weekly digest"), &|s| {
                s.workflows = flow.clone()
            }),
            "workflow_match",
            "",
        ),
        (
            "one-word workflow",
            with(signals("run the test workflow"), &|s| {
                s.workflows = flow.clone()
            }),
            "workflow_match",
            "",
        ),
        (
            "one-word name is common",
            with(signals("the test passed"), &|s| s.workflows = flow.clone()),
            "",
            "",
        ),
        (
            "memory",
            signals("remember that I prefer tabs"),
            "memory_worthy",
            "",
        ),
        ("memory refused", signals("don't remember that"), "", ""),
        ("link", signals("see https://example.com/a"), "has_link", ""),
    ];
    for (name, s, fired, level) in cases {
        let d = classify_turn(s);
        if fired.is_empty() {
            assert!(d.fired.is_empty(), "{name}: fired {:?}", d.fired);
        } else {
            assert!(
                d.fired.iter().any(|f| f == fired),
                "{name}: fired {:?}, want {fired}",
                d.fired
            );
        }
        if !level.is_empty() {
            assert_eq!(d.level, level, "{name}");
        }
    }
}

#[test]
fn turn_decision_prompt() {
    let d = TurnDecision {
        notes: vec!["a".to_owned(), "b".to_owned()],
        ..TurnDecision::default()
    };
    assert_eq!(d.prompt("hi"), "hi\n\n(Vesper: a)\n\n(Vesper: b)");
}

#[test]
fn spoken_turn_answers_quickly_and_briefly() {
    // A go-ahead after an audit would inherit xhigh; said out loud it stays quick.
    let mut d = classify_turn(after("yes do it", "do a thorough audit", "plan"));
    d.spoken();
    assert_eq!(d.level, VOICE_LEVEL);
    assert!(
        d.effort_reasons().is_empty(),
        "effort reasons {:?}; the voice level replaced them",
        d.effort_reasons()
    );
    assert!(
        d.fired.iter().any(|f| f == "live_voice"),
        "fired {:?}",
        d.fired
    );
    assert!(
        d.prompt("yes do it")
            .ends_with(&format!("(Vesper: {SPOKEN_REPLY_NOTE})")),
        "prompt {:?}",
        d.prompt("yes do it")
    );
    // Notes from other rules survive.
    let mut d = classify_turn(signals("remember that I prefer tabs"));
    d.spoken();
    assert!(
        d.fired.iter().any(|f| f == "memory_worthy"),
        "fired {:?}",
        d.fired
    );
    assert_eq!(d.notes.len(), 2);
}

#[test]
fn code_asks_in_chat_offer_a_space_instead_of_attempting() {
    let in_chat = ChatCaps {
        code: true,
        repo_url: "r".to_owned(),
        outside_space: true,
        ..ChatCaps::default()
    };
    let ask = |caps: ChatCaps| {
        classify_turn(TurnSignals {
            caps,
            ..signals("fix the bug in chat.go")
        })
    };
    // A coding persona in Chat is pointed at a Space, not told it can't code.
    let d = ask(in_chat.clone());
    assert!(
        d.fired.iter().any(|f| f == "capability_mismatch"),
        "fired {:?}",
        d.fired
    );
    assert!(!d.fired.iter().any(|f| f == "needs_code"), "{:?}", d.fired);
    let note = d.prompt("x");
    assert!(note.contains("propose_chat_move"), "{note}");
    assert!(!note.contains("persona allowed to write code"), "{note}");

    // The same persona in a Space works on the code as before.
    let d = ask(ChatCaps {
        outside_space: false,
        ..in_chat
    });
    assert!(d.fired.iter().any(|f| f == "needs_code"), "{:?}", d.fired);
    assert!(!d.fired.iter().any(|f| f == "capability_mismatch"));

    // A persona that can't code still hears that it needs one that can.
    let d = ask(ChatCaps {
        outside_space: true,
        ..ChatCaps::default()
    });
    assert!(d.prompt("x").contains("persona allowed to write code"));
}
