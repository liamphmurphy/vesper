use super::*;
use crate::live::media::Preview;
use std::sync::Arc;

#[derive(Default)]
pub(in crate::shell) struct Photo {
    path: Option<String>,
    image: Option<Arc<Image>>,
    revision: u64,
    initials: String,
    color: Option<u32>,
}

// Only fetch a versioned avatar belonging to the signed-in profile.
fn photo_path(me: &Value) -> Option<String> {
    let id = me["id"].as_str()?;
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return None;
    }
    let path = me["avatar_url"].as_str()?;
    let version = path.strip_prefix(&format!("/api/v1/users/{id}/avatar?v="))?;
    version.parse::<u64>().ok()?;
    Some(path.into())
}

impl Account {
    pub(in crate::shell) fn portrait(&self, size: f32) -> Div {
        let frame = div()
            .size(px(size))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(self.photo.color.unwrap_or(0x344d72)))
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = &self.photo.image {
            return frame.child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded_full(),
            );
        }
        let initials = if self.photo.initials.is_empty() {
            self.name.chars().take(1).collect::<String>().to_uppercase()
        } else {
            self.photo.initials.clone()
        };
        frame
            .text_size(px(size * 0.42))
            .text_color(rgb(0xffffff))
            .child(initials)
    }
}

impl Workspace {
    pub(in crate::shell) fn apply_profile(
        &mut self,
        me: &Value,
        refresh: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = me["name"].as_str() else {
            return;
        };
        self.account.name = name.into();
        let path = photo_path(me);
        let photo = &mut self.account.photo;
        photo.initials = me["initials"].as_str().unwrap_or_default().into();
        photo.color = me["avatar_color"]
            .as_str()
            .and_then(|s| s.strip_prefix('#'))
            .filter(|s| s.len() == 6)
            .and_then(|s| u32::from_str_radix(s, 16).ok());
        if !refresh && path == photo.path && photo.image.is_some() {
            return;
        }
        photo.revision += 1;
        let revision = photo.revision;
        photo.image = None;
        photo.path = path.clone();
        let (Some(path), Some(client)) = (path, self.client.as_ref()) else {
            return;
        };
        let rx = client.preview(path);
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await;
            let _ = this.update_in(cx, |s, _, cx| {
                if epoch != s.account.epoch || revision != s.account.photo.revision {
                    return;
                }
                if let Ok(Ok(Preview::Png(bytes))) = result {
                    s.account.photo.image =
                        Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_photo_is_account_scoped_and_keeps_the_cache_version() {
        let mut me =
            serde_json::json!({"id":"user-1","avatar_url":"/api/v1/users/user-1/avatar?v=42"});
        assert_eq!(
            photo_path(&me).as_deref(),
            Some("/api/v1/users/user-1/avatar?v=42")
        );
        for invalid in [
            "https://other.test/photo",
            "/api/v1/users/user-2/avatar?v=42",
            "/api/v1/users/user-1/avatar?v=42&x=x",
            "",
        ] {
            me["avatar_url"] = invalid.into();
            assert!(photo_path(&me).is_none());
        }
        me["avatar_url"] = Value::Null;
        assert!(photo_path(&me).is_none());
    }
}
