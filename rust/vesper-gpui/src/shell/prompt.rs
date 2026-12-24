//! `Window::prompt` draws the app's confirmation dialog instead of a platform
//! alert, so every OS gets the same copy, button order and keyboard behavior.
//! Like the chat confirmations, the safe answer holds focus: Return or Space
//! confirms only after Tab moves to the action, and Escape always backs out.
use super::*;
use crate::shell::style as hig;
use gpui::{PromptButton, PromptResponse};

pub(crate) fn install(cx: &mut App) {
    cx.set_prompt_builder(|_, title, detail, buttons, handle, w, cx| {
        let view = cx.new(|cx| Confirm::new(title, detail, buttons, cx));
        // Native views paint above GPUI; the workspace hides them on the next frame.
        w.refresh();
        handle.with_view(view, w, cx)
    });
}

struct Confirm {
    title: SharedString,
    detail: SharedString,
    buttons: Vec<PromptButton>,
    focus: Vec<FocusHandle>,
}

impl Confirm {
    fn new(title: &str, detail: Option<&str>, buttons: &[PromptButton], cx: &mut App) -> Self {
        // An empty answer list would leave nothing to dismiss the prompt with.
        let buttons = if buttons.is_empty() {
            vec![PromptButton::ok("OK")]
        } else {
            buttons.to_vec()
        };
        Self {
            title: title.to_owned().into(),
            detail: detail.unwrap_or_default().to_owned().into(),
            focus: buttons.iter().map(|_| cx.focus_handle()).collect(),
            buttons,
        }
    }

    /// Cancel, or the only button when the prompt just acknowledges something.
    fn safe(&self) -> usize {
        self.buttons
            .iter()
            .position(PromptButton::is_cancel)
            .unwrap_or(0)
    }

    /// The prompt is modal, so Tab cycles its buttons instead of the window behind it.
    fn cycle(&self, back: bool, w: &mut Window, cx: &mut App) {
        let n = self.focus.len();
        let at = self
            .focus
            .iter()
            .position(|f| f.is_focused(w))
            .unwrap_or(self.safe());
        let next = if back { at + n - 1 } else { at + 1 };
        w.focus(&self.focus[next % n], cx);
    }
}

impl EventEmitter<PromptResponse> for Confirm {}

impl Focusable for Confirm {
    // GPUI focuses this on open and restores the previous focus on answer.
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus[self.safe()].clone()
    }
}

fn answer(i: usize, w: &mut Window, cx: &mut Context<Confirm>) {
    cx.emit(PromptResponse(i));
    w.refresh();
}

impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let safe = self.safe();
        let buttons = self.buttons.iter().enumerate().map(|(i, b)| {
            let label = b.label().clone();
            let selector = format!("prompt-{label}");
            let action = !b.is_cancel() && self.buttons.len() > 1;
            let danger = action && hig::destructive(&label);
            Button::new(("prompt-answer", i))
                .label(label)
                .debug_selector(move || selector.clone())
                .track_focus(&self.focus[i])
                .when(danger, |b| b.danger())
                .when(action && !danger, |b| b.primary())
                .on_click(cx.listener(move |_, _, w, cx| answer(i, w, cx)))
        });
        hub::decision_with(
            hub::decision_copy(self.title.clone(), self.detail.clone()),
            buttons,
        )
        .capture_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
            match e.keystroke.key.as_str() {
                "escape" => answer(safe, w, cx),
                "tab" => this.cycle(e.keystroke.modifiers.shift, w, cx),
                _ => return,
            }
            cx.stop_propagation()
        }))
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::{cell::Cell, rc::Rc};

    struct Asker;
    impl Render for Asker {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    /// The answer lands in the cell; `None` until answered, or if the prompt is dropped.
    fn ask(
        buttons: &'static [&'static str],
        cx: &mut TestAppContext,
    ) -> (VisualTestContext, Rc<Cell<Option<usize>>>) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(cx);
        });
        let handle = cx.open_window(size(px(760.), px(560.)), |w, cx| {
            let view = cx.new(|_| Asker);
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        let got = Rc::new(Cell::new(None));
        let slot = got.clone();
        ui.update(|w, cx| {
            let answer = w.prompt(
                PromptLevel::Warning,
                "Allow all in this chat?",
                Some("Approve ALL waiting host tools in this chat."),
                buttons,
                cx,
            );
            cx.spawn(async move |_| slot.set(answer.await.ok()))
                .detach();
        });
        ui.run_until_parked();
        (ui, got)
    }

    /// A real key press: Button activates on key up, after the key down it saw.
    fn press(ui: &mut VisualTestContext, keys: &'static str) {
        for key in keys.split(' ') {
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            ui.simulate_event(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            ui.simulate_event(gpui::KeyUpEvent { keystroke });
            ui.run_until_parked();
        }
    }

    #[gpui::test]
    fn prompts_draw_in_the_window_and_answer_with_the_button_index(cx: &mut TestAppContext) {
        let (mut ui, answer) = ask(&["Cancel", "Allow all"], cx);
        assert!(ui.update(|w, _| w.has_active_prompt()));
        assert!(
            !ui.has_pending_prompt(),
            "the platform alert must not be used"
        );
        let action = ui
            .debug_bounds("prompt-Allow all")
            .expect("action button missing");
        assert!(ui.debug_bounds("prompt-Cancel").is_some());
        ui.simulate_click(action.center(), Default::default());
        ui.run_until_parked();
        assert_eq!(answer.get(), Some(1));
        assert!(!ui.update(|w, _| w.has_active_prompt()));
    }

    #[gpui::test]
    fn escape_and_return_on_open_choose_cancel(cx: &mut TestAppContext) {
        let (mut ui, answer) = ask(&["Cancel", "Discard"], cx);
        // Focus starts on Cancel, so a reflexive Return can't grant or discard.
        press(&mut ui, "enter");
        assert_eq!(answer.get(), Some(0));

        let (mut ui, answer) = ask(&["Cancel", "Discard"], cx);
        press(&mut ui, "escape");
        assert_eq!(answer.get(), Some(0));
        assert!(!ui.update(|w, _| w.has_active_prompt()));
    }

    #[gpui::test]
    fn tab_reaches_the_action_and_a_lone_ok_dismisses(cx: &mut TestAppContext) {
        let (mut ui, answer) = ask(&["Cancel", "Allow once"], cx);
        press(&mut ui, "tab enter");
        assert_eq!(answer.get(), Some(1));

        let (mut ui, answer) = ask(&["OK"], cx);
        press(&mut ui, "escape");
        assert_eq!(answer.get(), Some(0));
    }

    #[gpui::test]
    fn native_views_step_aside_while_a_prompt_is_open(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(cx);
        });
        let mut view = None;
        let handle = cx.open_window(size(px(1000.), px(740.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        assert!(!ui.read(|cx| ws.read(cx).native_covered()));
        ui.update(|w, cx| {
            drop(w.prompt(
                PromptLevel::Warning,
                "Remove?",
                None,
                &["Cancel", "Remove"],
                cx,
            ))
        });
        ui.run_until_parked();
        assert!(ui.read(|cx| ws.read(cx).native_covered()));
        press(&mut ui, "escape");
        assert!(!ui.read(|cx| ws.read(cx).native_covered()));
    }

    #[test]
    fn destructive_answers_are_danger_and_the_rest_primary() {
        assert!(hig::destructive("Discard"));
        assert!(hig::destructive("Remove selected"));
        assert!(!hig::destructive("Allow all"));
        assert!(!hig::destructive("Recover draft"));
    }
}
