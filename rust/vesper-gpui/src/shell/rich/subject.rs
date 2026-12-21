//! The question warms the cache during thinking. Only the matching introduction
//! consumes it, including when a harness sends separate progress messages.
use super::*;
use briefing::PreviewImageLoad;
use vesper_app_core::Subject;
use vesper_client_chat::chat::photos::{Plan, Seen};

#[derive(Clone, Hash)]
pub(super) struct Context {
    pub plan: Plan,
    pub question: String,
    pub before: usize,
}

impl Context {
    pub fn shown(&self, doc: &Document, photo: &Seen) -> bool {
        let history = doc.card_states.photos.borrow();
        doc.items
            .iter()
            .take(self.before)
            .filter(|m| m.role == "user")
            .filter_map(|m| history.get(&m.id))
            .flatten()
            .any(|p| p.matches(photo))
    }

    pub fn remember(&self, doc: &Document, photos: Vec<Seen>) {
        doc.card_states
            .photos
            .borrow_mut()
            .insert(self.question.clone(), photos);
    }
}

pub(super) struct Profile {
    pub photo: Div,
    pub credit: Div,
    pub wide: bool,
}

pub(super) fn resolve(
    row: usize,
    text: &str,
    streaming: bool,
    automatic: bool,
    context: &mut Option<Context>,
    w: &mut Window,
    cx: &mut App,
) -> Option<Profile> {
    let owner = w
        .root::<gpui_component::Root>()??
        .read(cx)
        .view()
        .clone()
        .downcast::<Workspace>()
        .ok()?;
    let ws = owner.read(cx);
    let doc = ws.pages.get(ws.visible_chat())?;
    if doc.deleted || doc.space_id.is_some() || doc.existing.is_none() {
        return None;
    }
    let accepted = doc
        .session
        .as_ref()
        .and_then(|s| s.accepted_question.as_ref());
    let current = doc
        .items
        .get(row)
        .or_else(|| accepted.filter(|(n, _)| *n == row).map(|(_, m)| m));
    let warming = current.is_some_and(|m| m.role == "user");
    let run = if streaming {
        if row != doc.page.messages.len() {
            return None;
        }
        doc.session.as_ref()?.partial_run.as_ref()?
    } else {
        let item = current?;
        if item.body_md != text || (warming && row + 1 != doc.page.messages.len()) {
            return None;
        }
        item.run_id.as_ref()?
    };
    let question = if warming {
        current?
    } else if streaming && let Some((n, m)) = accepted {
        if *n + 1 != row {
            return None;
        }
        m
    } else {
        doc.items
            .get(..row)?
            .iter()
            .rev()
            .find(|m| m.role == "user")?
    };
    if question.run_id.as_ref() != Some(run) || !briefing::identifier(&question.id) {
        return None;
    }
    let subject = Subject::from_question(&question.body_md);
    if subject.is_none() && (warming || (automatic && !text.contains("://"))) {
        return None;
    }
    let before = doc
        .items
        .iter()
        .rposition(|m| m.id == question.id)
        .unwrap_or(doc.items.len());
    let mut history = doc.items[..before]
        .iter()
        .rev()
        .filter(|m| m.role == "user")
        .filter_map(|m| Subject::from_question(&m.body_md));
    let previous = history.next();
    let repeated = subject
        .as_ref()
        .is_some_and(|s| previous.as_ref() == Some(s) || history.any(|old| old == *s));
    let mut plan = Plan::new(
        &question.body_md,
        subject.as_ref().map(|s| s.title.as_str()),
        previous.as_ref().map(|s| s.title.as_str()),
        repeated,
    );
    let lookup = plan.limit == 1 && !repeated && subject.is_some();
    if subject.as_ref().is_some_and(|s| s.affiliation.is_some()) {
        // Ambiguous names need the identity-checked source.
        plan.limit = 0;
    }
    *context = Some(Context {
        plan,
        question: question.id.clone(),
        before,
    });
    if !lookup || !automatic {
        return None;
    }
    let subject = subject?;
    if !warming
        && (!subject.introduces(text)
            || !vesper_client_chat::chat::topic_images::should_show_topic_images(text))
    {
        return None;
    }
    let epoch = ws.account.epoch;
    let cache = ws.media.previews.clone();
    let client = ws.client.clone()?;
    let question_id = question.id.clone();
    let path = format!("/api/v1/chat-messages/{}/subject-photo", question.id);
    let data = cache.metadata(&client, format!("{epoch}-{path}"), path, 0, w, cx);
    let photo = &data["photo"];
    if photo["title"] != subject.title {
        return None;
    }
    let image = cache.image(&client, epoch, &briefing::preview_path(photo)?, w, cx);
    if warming {
        return None;
    }
    let credit = &photo["credit"];
    if let PreviewImageLoad::Ready(im, _) = &image {
        let mark = cache.mark(credit["source"].as_str()?, im, cx);
        let context = context.as_ref()?;
        let ws = owner.read(cx);
        let doc = ws.pages.get(ws.visible_chat())?;
        if context.shown(doc, &mark) {
            return None;
        }
        context.remember(doc, vec![mark]);
    }
    profile(
        row,
        subject.title,
        credit,
        image,
        format!("subject-{epoch}-{question_id}-{row}"),
        w,
        cx,
    )
}

/// A streaming introduction and its stored portrait share the same source
/// and licence controls, loading placeholder and fullscreen viewer.
pub(super) fn profile(
    row: usize,
    title: String,
    credit: &Value,
    image: PreviewImageLoad,
    key: String,
    w: &mut Window,
    cx: &mut App,
) -> Option<Profile> {
    let dimensions = match &image {
        PreviewImageLoad::Ready(_, dims) => *dims,
        PreviewImageLoad::Loading => {
            let pair = &credit["dimensions"];
            Some((
                u32::try_from(pair[0].as_u64()?).ok()?,
                u32::try_from(pair[1].as_u64()?).ok()?,
            ))
        }
        PreviewImageLoad::Failed => return None,
    };
    let wide = dimensions.is_some_and(|(x, y)| x > y);
    let author = credit["author"].as_str()?;
    let license = credit["license"].as_str()?;
    let source = credit["source"]
        .as_str()?
        .strip_prefix("https://commons.wikimedia.org/wiki/File:")?;
    let source = format!("https://commons.wikimedia.org/wiki/File:{source}");
    let terms = credit["license_url"]
        .as_str()?
        .strip_prefix("https://creativecommons.org/")?;
    let terms = format!("https://creativecommons.org/{terms}");
    let link = |id: &'static str, label: String, url: String| {
        Button::new((id, row))
            .ghost()
            .small()
            .px_1()
            .max_w_full()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .tooltip(url.clone())
            .label(label)
            .on_click(move |_, _, cx| cx.open_url(&url))
    };
    let credit_line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .child(link(
            "commons-source",
            format!("Photo · {author}"),
            source.clone(),
        ))
        .child(link("commons-license", license.to_string(), terms));
    let item = cards::RbGalleryItem {
        url: Some(source),
        caption: Some(title),
        source: Some(format!("{author} · Wikimedia Commons · {license}")),
        image: None,
    };
    let photo = w.with_id(key, |w| {
        if matches!(image, PreviewImageLoad::Loading) {
            let (x, y) = dimensions.unwrap_or((1, 1));
            return div()
                .w_full()
                .aspect_ratio((x as f32 / y.max(1) as f32).clamp(0.6, 2.6))
                .min_h(px(96.))
                .max_h(px(400.))
                .rounded(px(16.))
                .bg(rgb(hig::RAISED));
        }
        let body = w
            .root::<gpui_component::Root>()
            .flatten()
            .and_then(|root| root.read(cx).view().clone().downcast::<Workspace>().ok())
            .and_then(|view| {
                let ws = view.read(cx);
                Some(
                    ws.pages
                        .get(ws.visible_chat())?
                        .page
                        .messages
                        .get(row)?
                        .body
                        .clone(),
                )
            });
        let reply = body
            .as_deref()
            .and_then(|text| Reply::for_body(row, text, w, cx))
            .or_else(|| Reply::for_stream(row, w, cx));
        media_cards::subject_photo(reply.as_ref(), item, image, w, cx)
    });
    Some(Profile {
        photo,
        credit: credit_line,
        wide,
    })
}
