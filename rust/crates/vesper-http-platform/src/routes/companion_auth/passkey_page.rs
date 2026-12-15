//! Passkey controls for the device-authorization page. The page is served
//! from the same origin as the passkey ceremonies, so a plain inline script
//! with same-origin `fetch` is enough: the server enforces the Origin and
//! single-use ceremony checks, and no external script is ever loaded.

use crate::signin::SIGN_IN_PAGE;

/// Browser API <-> webauthn-rs JSON glue. webauthn-rs emits and expects
/// base64url for every binary field, while `navigator.credentials` wants
/// ArrayBuffers, so each ceremony converts at the edge.
const SCRIPT: &str = r#"<script>
(function () {
  var msg = document.getElementById("pk-msg");
  function say(t) { msg.textContent = t; }
  function toBuf(s) {
    s = s.replace(/-/g, "+").replace(/_/g, "/");
    while (s.length % 4) s += "=";
    var r = atob(s), a = new Uint8Array(r.length);
    for (var i = 0; i < r.length; i++) a[i] = r.charCodeAt(i);
    return a.buffer;
  }
  function toB64(b) {
    var s = "", a = new Uint8Array(b);
    for (var i = 0; i < a.length; i++) s += String.fromCharCode(a[i]);
    return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }
  function post(path, body) {
    return fetch(path, {
      method: "POST",
      credentials: "same-origin",
      headers: body === undefined ? {} : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body)
    });
  }
  async function ceremony(kind, build, encode) {
    var base = "/api/v1/auth/passkeys/" + kind;
    var start = await post(base + "/start");
    if (!start.ok) throw new Error(start.status === 401 ? "no-passkey" : "start");
    var pk = (await start.json()).publicKey;
    pk.challenge = toBuf(pk.challenge);
    var cred = await navigator.credentials[build.api](build.options(pk));
    if (!cred) throw new Error("cancelled");
    var finish = await post(base + "/finish", encode(cred));
    if (!finish.ok) throw new Error("finish");
  }
  var login = {
    api: "get",
    options: function (pk) {
      (pk.allowCredentials || []).forEach(function (c) { c.id = toBuf(c.id); });
      return { publicKey: pk };
    }
  };
  var enroll = {
    api: "create",
    options: function (pk) {
      pk.user.id = toBuf(pk.user.id);
      (pk.excludeCredentials || []).forEach(function (c) { c.id = toBuf(c.id); });
      return { publicKey: pk };
    }
  };
  function guard(button, work) {
    if (!button) return;
    if (!window.PublicKeyCredential) { button.disabled = true; say("This browser does not support passkeys."); return; }
    button.addEventListener("click", async function () {
      button.disabled = true;
      say("");
      try { await work(); } catch (e) {
        say(e && e.message === "no-passkey" ? "No passkey is registered yet. Use the password sign-in instead."
          : e && e.name === "NotAllowedError" ? "Passkey request was cancelled."
          : "Passkey failed. Try again.");
        button.disabled = false;
      }
    });
  }
  guard(document.getElementById("pk-login"), async function () {
    await ceremony("login", login, function (c) {
      var r = c.response;
      return {
        id: c.id, rawId: toB64(c.rawId), type: c.type, extensions: {},
        response: {
          authenticatorData: toB64(r.authenticatorData),
          clientDataJSON: toB64(r.clientDataJSON),
          signature: toB64(r.signature),
          userHandle: r.userHandle ? toB64(r.userHandle) : null
        }
      };
    });
    location.reload();
  });
  guard(document.getElementById("pk-add"), async function () {
    await ceremony("enroll", enroll, function (c) {
      var r = c.response;
      return {
        id: c.id, rawId: toB64(c.rawId), type: c.type, extensions: {},
        response: {
          attestationObject: toB64(r.attestationObject),
          clientDataJSON: toB64(r.clientDataJSON),
          transports: r.getTransports ? r.getTransports() : null
        }
      };
    });
    say("Passkey added. You can sign in with it next time.");
    document.getElementById("pk-add").disabled = true;
  });
})();
</script>"#;

/// Body shown to a visitor with no owner session. It never mentions the
/// sign-in code, so an unauthenticated visitor learns nothing about it.
pub(super) fn sign_in_body(next: &str) -> String {
    format!(
        r#"<p>Sign in as the Vesper owner to continue.</p>
<p><button id="pk-login" type="button" style="padding:8px 18px;font-weight:600;cursor:pointer;">Sign in with a passkey</button></p>
<p><a href="{SIGN_IN_PAGE}?next={next}">Sign in with a password instead</a></p>
<p id="pk-msg" role="status"></p>
{SCRIPT}"#
    )
}

/// Extra controls for an already signed-in owner, below Approve/Deny.
pub(super) fn add_passkey_body() -> String {
    format!(
        r#"<hr style="margin:24px 0;">
<p><button id="pk-add" type="button" style="padding:6px 14px;cursor:pointer;">Add a passkey to this account</button></p>
<p id="pk-msg" role="status"></p>
{SCRIPT}"#
    )
}
