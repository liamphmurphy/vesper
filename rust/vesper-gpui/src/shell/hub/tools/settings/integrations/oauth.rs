use super::*;

#[derive(Clone, Copy)]
pub(super) enum OAuth {
    Connector,
    Secret,
}

pub(super) fn sign_in_url(data: &Value, key: &str, id: &str) -> Option<url::Url> {
    if data[key]["id"] != id {
        return None;
    }
    let url = url::Url::parse(field(data, "authorize_url")).ok()?;
    (url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub(super) fn sign_in_button(i: usize, v: &Value, kind: OAuth, signed_in: bool, cx: &Cx) -> Button {
    let id = string(v, "id");
    let name = string(v, "name");
    let (key, path) = match kind {
        OAuth::Connector => ("connector", format!("/api/v1/connectors/{id}/authorize")),
        OAuth::Secret => ("secret", format!("/api/v1/api-secrets/{id}/sign-in")),
    };
    let action = if signed_in {
        "Sign in again…"
    } else {
        "Sign in…"
    };
    let label = format!("{action} {name}");
    link(("oauth", i), action, cx, move |s, w, cx| {
        let title = format!("Sign in to {name}");
        let id = id.clone();
        s.show_sheet(
            Sheet::new(title.clone(), "Requesting the sign-in page…"),
            w,
            cx,
        );
        s.sheet_request(
            Method::POST,
            path.clone(),
            None,
            w,
            cx,
            move |s, v, w, cx| {
                let Some(url) = sign_in_url(&v, key, &id) else {
                    let error = "The provider returned an invalid sign-in link.";
                    return s.sheet_error(error, cx);
                };
                let host = url.host_str().unwrap_or_default();
                let detail = format!("Sign in on {host}, then return here to refresh.");
                let sheet = Sheet::new(title, detail)
                    .action("Open sign-in page", move |_, _, _, cx| {
                        cx.open_url(url.as_str());
                        Ok(())
                    })
                    .action("Refresh connection", |s, _, w, cx| {
                        s.close_sheet(cx);
                        w.focus(&s.focus, cx);
                        s.refresh_hub(w, cx);
                        Ok(())
                    });
                s.show_sheet(sheet, w, cx);
            },
        );
    })
    .accessibility_label(label)
}

#[cfg(test)]
#[test]
fn only_opens_https_authorization_for_the_requested_record() {
    let mut response =
        json!({"connector":{"id":"one"},"authorize_url":"https://example.org/login?q=test"});
    assert!(sign_in_url(&response, "connector", "one").is_some());
    assert!(sign_in_url(&response, "connector", "other").is_none());
    assert!(sign_in_url(&response, "secret", "one").is_none());
    for value in [
        "file:///tmp/test",
        "http://example.org",
        "https://user@example.org",
        "javascript:alert(1)",
    ] {
        response["authorize_url"] = json!(value);
        assert!(sign_in_url(&response, "connector", "one").is_none());
    }
}
