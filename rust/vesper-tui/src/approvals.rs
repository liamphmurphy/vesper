//! Interactive approval and prompt modals (`request_push`, `choices`, `ask`, `workflow-run`).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vesper_client_markdown::{MdBlock, parse_markdown};
use vesper_client_rich_blocks::cards::{
    RbChoicesCard, RbWorkflowRunCard, parse_rb_choices, parse_rb_workflow_run,
};
use vesper_client_rich_blocks::interactive::ask::{
    RbAsk, RbAskAnswer, RbAskFieldKind, parse_rb_ask,
};

use crate::api::PushRequestSummary;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalAction {
    None,
    Close,
    ResolvePush {
        id: String,
        approve: bool,
    },
    SendReply(String),
    StartWorkflow {
        workflow_id: String,
        input: String,
    },
    ResolveLocalTool {
        request_id: String,
        decision: vesper_proto::runner_node::RunnerPolicyDecision,
    },
}

#[derive(Debug, Clone)]
pub enum ApprovalModal {
    Push(PushRequestSummary),
    Choices {
        card: RbChoicesCard,
        selected: usize,
    },
    Ask {
        spec: RbAsk,
        field_idx: usize,
        values: Vec<String>,
    },
    WorkflowRun(RbWorkflowRunCard),
    LocalTool {
        turn_id: String,
        request_id: String,
        tool_name: String,
        summary: String,
    },
}

impl ApprovalModal {
    pub fn from_ask(spec: RbAsk) -> Self {
        let values = spec
            .fields
            .iter()
            .map(|f| match &f.default_answer {
                Some(RbAskAnswer::Text { value }) | Some(RbAskAnswer::Date { value }) => {
                    value.clone()
                }
                Some(RbAskAnswer::Choices { values }) => values.join(", "),
                Some(RbAskAnswer::Number { value }) => value.to_string(),
                Some(RbAskAnswer::Toggle { value }) => {
                    if *value { "Yes" } else { "No" }.to_string()
                }
                None => f.options.first().cloned().unwrap_or_default(),
            })
            .collect();
        Self::Ask {
            spec,
            field_idx: 0,
            values,
        }
    }

    pub fn title(&self) -> String {
        match self {
            ApprovalModal::Push(p) => format!("Approve Push / PR: {}", p.branch),
            ApprovalModal::Choices { card, .. } => card.question.clone(),
            ApprovalModal::Ask { spec, .. } => spec
                .title
                .clone()
                .unwrap_or_else(|| "Answer Questions".to_string()),
            ApprovalModal::WorkflowRun(w) => format!("Confirm Workflow: {}", w.workflow_id),
            ApprovalModal::LocalTool { tool_name, .. } => format!("Allow Local Tool: {tool_name}"),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> ApprovalAction {
        if key.code == KeyCode::Esc {
            return ApprovalAction::Close;
        }
        match self {
            ApprovalModal::Push(p) => match key.code {
                KeyCode::Enter | KeyCode::Char('a') | KeyCode::Char('y') => {
                    ApprovalAction::ResolvePush {
                        id: p.id.clone(),
                        approve: true,
                    }
                }
                KeyCode::Char('r') | KeyCode::Char('n') => ApprovalAction::ResolvePush {
                    id: p.id.clone(),
                    approve: false,
                },
                _ => ApprovalAction::None,
            },
            ApprovalModal::Choices { card, selected } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    if !card.options.is_empty() {
                        *selected = (*selected + 1) % card.options.len();
                    }
                    ApprovalAction::None
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if !card.options.is_empty() {
                        *selected = if *selected == 0 {
                            card.options.len() - 1
                        } else {
                            *selected - 1
                        };
                    }
                    ApprovalAction::None
                }
                KeyCode::Char(c) if ('1'..='6').contains(&c) => {
                    let idx = (c as usize) - ('1' as usize);
                    if let Some(opt) = card.options.get(idx) {
                        return ApprovalAction::SendReply(opt.label.clone());
                    }
                    ApprovalAction::None
                }
                KeyCode::Enter => card
                    .options
                    .get(*selected)
                    .map(|o| ApprovalAction::SendReply(o.label.clone()))
                    .unwrap_or(ApprovalAction::Close),
                _ => ApprovalAction::None,
            },
            ApprovalModal::Ask {
                spec,
                field_idx,
                values,
            } => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    return ApprovalAction::SendReply(format_ask_reply(spec, values));
                }
                match key.code {
                    KeyCode::Down | KeyCode::Tab => {
                        if !spec.fields.is_empty() {
                            *field_idx = (*field_idx + 1) % spec.fields.len();
                        }
                        ApprovalAction::None
                    }
                    KeyCode::Up | KeyCode::BackTab => {
                        if !spec.fields.is_empty() {
                            *field_idx = if *field_idx == 0 {
                                spec.fields.len() - 1
                            } else {
                                *field_idx - 1
                            };
                        }
                        ApprovalAction::None
                    }
                    KeyCode::Left | KeyCode::Right => {
                        if let Some(field) = spec.fields.get(*field_idx) {
                            if field.kind == RbAskFieldKind::Toggle {
                                let cur = values.get(*field_idx).map(String::as_str).unwrap_or("");
                                values[*field_idx] =
                                    if cur == "Yes" { "No" } else { "Yes" }.to_string();
                            } else if !field.options.is_empty() {
                                let cur = values.get(*field_idx).map(String::as_str).unwrap_or("");
                                let pos = field.options.iter().position(|o| o == cur).unwrap_or(0);
                                let next = if key.code == KeyCode::Right {
                                    (pos + 1) % field.options.len()
                                } else if pos == 0 {
                                    field.options.len() - 1
                                } else {
                                    pos - 1
                                };
                                values[*field_idx] = field.options[next].clone();
                            }
                        }
                        ApprovalAction::None
                    }
                    KeyCode::Backspace => {
                        if let Some(v) = values.get_mut(*field_idx) {
                            v.pop();
                        }
                        ApprovalAction::None
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if let Some(field) = spec.fields.get(*field_idx)
                            && matches!(
                                field.kind,
                                RbAskFieldKind::Text
                                    | RbAskFieldKind::Longtext
                                    | RbAskFieldKind::Number
                                    | RbAskFieldKind::Date
                            )
                        {
                            values[*field_idx].push(c);
                        }
                        ApprovalAction::None
                    }
                    KeyCode::Enter => {
                        if *field_idx + 1 < spec.fields.len() {
                            *field_idx += 1;
                            ApprovalAction::None
                        } else {
                            ApprovalAction::SendReply(format_ask_reply(spec, values))
                        }
                    }
                    _ => ApprovalAction::None,
                }
            }
            ApprovalModal::WorkflowRun(wf) => match key.code {
                KeyCode::Enter | KeyCode::Char('y') => ApprovalAction::StartWorkflow {
                    workflow_id: wf.workflow_id.clone(),
                    input: wf.input.clone(),
                },
                KeyCode::Char('n') => ApprovalAction::Close,
                _ => ApprovalAction::None,
            },
            ApprovalModal::LocalTool { request_id, .. } => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('a') => {
                    ApprovalAction::ResolveLocalTool {
                        request_id: request_id.clone(),
                        decision: vesper_proto::runner_node::RunnerPolicyDecision::AllowOnce,
                    }
                }
                KeyCode::Char('s') => ApprovalAction::ResolveLocalTool {
                    request_id: request_id.clone(),
                    decision: vesper_proto::runner_node::RunnerPolicyDecision::AllowSession,
                },
                KeyCode::Char('n') | KeyCode::Char('r') => ApprovalAction::ResolveLocalTool {
                    request_id: request_id.clone(),
                    decision: vesper_proto::runner_node::RunnerPolicyDecision::Deny {
                        reason: Some("denied in TUI".to_owned()),
                    },
                },
                _ => ApprovalAction::None,
            },
        }
    }

    pub fn submit_ask(&self) -> ApprovalAction {
        match self {
            ApprovalModal::Ask { spec, values, .. } => {
                ApprovalAction::SendReply(format_ask_reply(spec, values))
            }
            _ => ApprovalAction::None,
        }
    }

    pub fn select_ask_field(&mut self, idx: usize) {
        if let ApprovalModal::Ask {
            spec, field_idx, ..
        } = self
            && idx < spec.fields.len()
        {
            *field_idx = idx;
        }
    }

    pub fn pick_choice(&mut self, idx: usize) -> ApprovalAction {
        if let ApprovalModal::Choices { card, selected } = self
            && let Some(opt) = card.options.get(idx)
        {
            *selected = idx;
            return ApprovalAction::SendReply(opt.label.clone());
        }
        ApprovalAction::None
    }

    pub fn confirm_workflow(&self) -> ApprovalAction {
        match self {
            ApprovalModal::WorkflowRun(wf) => ApprovalAction::StartWorkflow {
                workflow_id: wf.workflow_id.clone(),
                input: wf.input.clone(),
            },
            _ => ApprovalAction::None,
        }
    }
}

fn format_ask_reply(spec: &RbAsk, values: &[String]) -> String {
    spec.fields
        .iter()
        .enumerate()
        .map(|(idx, f)| {
            let v = values.get(idx).map(String::as_str).unwrap_or("");
            format!("**{}:** {}", f.label, v)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scans a markdown message for the last actionable fenced block (`choices`, `ask`, `workflow-run`).
pub fn extract_actionable_modal(markdown: &str) -> Option<ApprovalModal> {
    let doc = parse_markdown(markdown.to_string(), true, Vec::new());
    let mut found = None;
    for block in &doc.blocks {
        if let MdBlock::Code { info, code } = block {
            let kind = info
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            match kind.as_str() {
                "choices" => {
                    if let Some(card) = parse_rb_choices(code.clone()) {
                        found = Some(ApprovalModal::Choices { card, selected: 0 });
                    }
                }
                "ask" => {
                    if let Ok(spec) = parse_rb_ask(code.clone()) {
                        found = Some(ApprovalModal::from_ask(spec));
                    }
                }
                "workflow-run" => {
                    if let Some(wf) = parse_rb_workflow_run(code.clone()) {
                        found = Some(ApprovalModal::WorkflowRun(wf));
                    }
                }
                _ => {}
            }
        }
    }
    found
}
