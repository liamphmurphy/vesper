use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::path::Path;

pub(in crate::shell::hub::tools) fn protected(key: &str) -> bool {
    let k = key.to_ascii_lowercase().replace(['-', '_'], "");
    [
        "auth",
        "cookie",
        "apikey",
        "secret",
        "token",
        "password",
        "credential",
        "signature",
        "session",
        "privatekey",
    ]
    .iter()
    .any(|x| k.contains(x))
}
pub(super) fn safe_url(raw: &str) -> String {
    if let Ok(mut u) = url::Url::parse(raw) {
        let _ = u.set_username("");
        let _ = u.set_password(None);
        u.set_fragment(None);
        if u.query().is_some() {
            u.set_query(Some("redacted"))
        }
        u.to_string()
    } else {
        "Unresolved URL".into()
    }
}
pub(super) fn headers(v: &Value) -> String {
    v.as_object()
        .into_iter()
        .flat_map(|m| m.iter())
        .map(|(k, v)| {
            let text = if protected(k) {
                "[redacted]".into()
            } else if let Some(vs) = v.as_array() {
                vs.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                v.as_str().unwrap_or("").into()
            };
            format!("{k} · {text}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}
pub(super) fn sent_request(v: &Value) -> String {
    format!(
        "{} · {}\n{}\nBody · {} bytes",
        field(v, "method"),
        field(v, "environment_name"),
        headers(&v["request_headers"]),
        field(v, "request_body").len()
    )
}
pub(super) fn folder_name(bundle: &Value, v: &Value) -> String {
    let mut names = vec![title(v)];
    let mut id = string(v, "parent_folder_id");
    for _ in 0..16 {
        let Some(next) = array(bundle, "folders").iter().find(|x| x["id"] == id) else {
            break;
        };
        names.push(title(next));
        id = string(next, "parent_folder_id");
    }
    names.reverse();
    names.join(" / ")
}
fn folder_options(bundle: &Value, exclude: &str) -> Vec<(String, String)> {
    let mut opts = vec![("".into(), "Workspace root".into())];
    opts.extend(
        array(bundle, "folders")
            .iter()
            .filter(|v| v["id"] != exclude)
            .map(|v| (string(v, "id"), folder_name(bundle, v))),
    );
    opts
}
const HIDDEN: &str = "••••••";
fn pairs_text(v: &Value, key: &str) -> String {
    array(v, key)
        .iter()
        .map(|row| {
            let name = field(row, "key");
            let value = if protected(name) || !field(row, "secret_handle").is_empty() {
                HIDDEN
            } else {
                field(row, "value")
            };
            format!(
                "{}{name}={value}",
                if row["enabled"] == false { "# " } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
pub(super) fn pairs_field(label: &'static str, v: &Value, key: &str) -> Field {
    // The row editor stores an opaque index, never a credential or secret handle.
    let entries=array(v,key).iter().enumerate().map(|(i,row)|{
        let name=field(row,"key");
        let hidden=protected(name)||!field(row,"secret_handle").is_empty();
        json!({"key":name,"value":if hidden{HIDDEN}else{field(row,"value")},"enabled":row["enabled"]!=false,"original":i,"hidden":hidden})
    }).collect::<Vec<_>>();
    area(label, json!(entries).to_string())
}
pub(super) fn request_pairs(text: &str, v: &Value, key: &str) -> Result<Value, String> {
    let entries: Vec<Value> = serde_json::from_str(text).map_err(|_| "Invalid request rows")?;
    let mut out = vec![];
    for row in entries {
        let name = required(field(&row, "key"))?;
        let value = field(&row, "value");
        if key == "headers"
            && (name
                .bytes()
                .any(|b| !b.is_ascii_alphanumeric() && !b"!#$%&'*+-.^_`|~".contains(&b))
                || value.contains(['\r', '\n']))
        {
            return Err("Check the header name and value.".into());
        }
        let mut saved = if value == HIDDEN {
            let source = row["original"]
                .as_u64()
                .and_then(|i| array(v, key).get(i as usize))
                .filter(|a| a["key"] == name)
                .ok_or("Keep the original key for hidden values.")?;
            source.clone()
        } else {
            json!({"key":name,"value":value})
        };
        saved["enabled"] = json!(row["enabled"] != false);
        out.push(saved);
    }
    Ok(Value::Array(out))
}

#[cfg(test)]
#[test]
fn hidden_duplicate_headers_follow_their_original_row() {
    let original = json!({"headers":[{"key":"Authorization","secret_handle":"one"},{"key":"Authorization","secret_handle":"two"}]});
    let encoded = pairs_field("Headers", &original, "headers").1;
    assert!(!encoded.contains("secret_handle"));
    let mut rows: Vec<Value> = serde_json::from_str(&encoded).unwrap();
    rows.remove(0);
    rows[0]["enabled"] = json!(false);
    let result = request_pairs(&json!(rows).to_string(), &original, "headers").unwrap();
    assert_eq!(result[0]["secret_handle"], "two");
    assert_eq!(result[0]["enabled"], false);
    rows[0]["key"] = json!("X-Other");
    assert!(request_pairs(&json!(rows).to_string(), &original, "headers").is_err());
}

pub(super) fn pairs(text: &str, v: &Value, key: &str) -> Result<Value, String> {
    let mut rows = vec![];
    for line in text.lines().filter(|x| !x.trim().is_empty()) {
        let enabled = !line.starts_with("# ");
        let (name, value) = line
            .trim_start_matches("# ")
            .split_once('=')
            .ok_or("Use one key=value pair per line.")?;
        let name = required(name)?;
        let mut row = if value == HIDDEN {
            array(v, key)
                .iter()
                .filter(|x| x["key"] == name)
                .nth(rows.iter().filter(|x: &&Value| x["key"] == name).count())
                .ok_or("Keep the original key for hidden values.")?
                .clone()
        } else {
            json!({"key":name,"value":value})
        };
        row["enabled"] = json!(enabled);
        rows.push(row)
    }
    Ok(Value::Array(rows))
}
impl Workspace {
    pub(super) fn collection_settings(
        &mut self,
        kind: &'static str,
        v: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let bundle = self.hub.data("Collection");
        let id = field(&v, "id");
        let root = self.selected(Http);
        let (method, path) = if id.is_empty() {
            (
                Method::POST,
                format!("/api/v1/http/workspaces/{root}/{kind}"),
            )
        } else {
            (Method::PUT, format!("/api/v1/http/{kind}/{id}"))
        };
        let env = kind == "environments";
        let folder = kind == "folders";
        let mut sh=Sheet::new(if env{"Environment"}else if folder{"Folder defaults"}else{"Workspace defaults"},"One key=value per line. Prefix disabled pairs with # and a space. Leave masked values intact to keep stored secrets.").line("Name",field(&v,"name"),w,cx);
        if env {
            sh = sh.area("Variables", pairs_text(&v, "variables"), w, cx)
        } else {
            sh = sh.area("Default headers", pairs_text(&v, "default_headers"), w, cx);
            if folder {
                sh = sh.choices(
                    "Parent",
                    folder_options(bundle, id),
                    vec![string(&v, "parent_folder_id")],
                    false,
                )
            } else {
                sh = sh.area("Default variables", pairs_text(&v, "default_vars"), w, cx)
            }
            sh = sh
                .pick(
                    "Default authentication",
                    &["inherit", "none", "bearer", "basic", "apikey", "oauth2"],
                    field(&v["default_auth"], "type"),
                )
                .secret("Credential · blank keeps existing", w, cx)
                .line(
                    "Username or API key name",
                    field(
                        &v["default_auth"],
                        if v["default_auth"]["type"] == "basic" {
                            "username"
                        } else {
                            "api_key_name"
                        },
                    ),
                    w,
                    cx,
                )
                .pick(
                    "API key placement",
                    &["header", "query"],
                    &initial(&v["default_auth"], "api_key_in", "header"),
                )
                .line(
                    "OAuth token URL",
                    field(&v["default_auth"]["oauth2"], "token_url"),
                    w,
                    cx,
                )
                .line(
                    "OAuth client ID",
                    field(&v["default_auth"]["oauth2"], "client_id"),
                    w,
                    cx,
                )
                .line(
                    "OAuth scope",
                    field(&v["default_auth"]["oauth2"], "scope"),
                    w,
                    cx,
                )
                .line(
                    "OAuth audience",
                    field(&v["default_auth"]["oauth2"], "audience"),
                    w,
                    cx,
                );
        }
        let vars = if env { "variables" } else { "default_vars" };
        let names: Vec<_> = array(&v, vars)
            .iter()
            .map(|row| string(row, "key"))
            .collect();
        if !folder {
            let mut options = vec![("literal".to_string(), "Literal value".to_string())];
            for secret in self.hub.rows("API secrets", "secrets") {
                let handle = field(secret, "handle");
                if !handle.is_empty() {
                    options.push((handle.to_owned(), format!("{} · {}", title(secret), handle)))
                }
            }
            for row in array(&v, vars) {
                let handle = field(row, "secret_handle");
                let mut opts = options.clone();
                if !handle.is_empty() && !opts.iter().any(|o| o.0 == handle) {
                    opts.push((handle.to_string(), format!("Existing · {handle}")))
                }
                sh = sh.choices(
                    &format!("{} · value source", field(row, "key")),
                    opts,
                    vec![if handle.is_empty() {
                        "literal".into()
                    } else {
                        handle.into()
                    }],
                    false,
                )
            }
            sh = sh
                .line("Add variable · name", "", w, cx)
                .choices("Value source", options, vec!["literal".into()], false)
                .line("Literal value", "", w, cx)
        }
        self.show_sheet(
            sh.action("Save", move |s, f, w, cx| {
                let mut data = v.clone();
                data["name"] = json!(required(&f[0])?);
                if env {
                    data["variables"] = pairs(&f[1], &v, "variables")?
                } else {
                    data["default_headers"] = pairs(&f[1], &v, "default_headers")?;
                    if folder {
                        data["parent_folder_id"] = json!((!f[2].is_empty()).then_some(&f[2]))
                    } else {
                        data["default_vars"] = pairs(&f[2], &v, "default_vars")?
                    }
                    if !f[3].is_empty() {
                        let mut auth = v["default_auth"].clone();
                        if auth["type"] != f[3] {
                            auth = json!({"type":f[3]})
                        }
                        let key = match f[3].as_str() {
                            "basic" => {
                                auth["username"] = json!(f[5]);
                                "password"
                            }
                            "apikey" => {
                                auth["api_key_name"] = json!(f[5]);
                                auth["api_key_in"] = json!(f[6]);
                                "api_key_value"
                            }
                            "oauth2" => {
                                let cfg = &mut auth["oauth2"];
                                for (i, key) in ["token_url", "client_id", "scope", "audience"]
                                    .into_iter()
                                    .enumerate()
                                {
                                    cfg[key] = json!(f[i + 7])
                                }
                                if !f[4].is_empty() {
                                    cfg["client_secret"] = json!(f[4])
                                }
                                ""
                            }
                            "bearer" => "token",
                            _ => "",
                        };
                        if !key.is_empty() && !f[4].is_empty() {
                            auth[key] = json!(f[4])
                        }
                        data["default_auth"] = auth;
                    }
                }
                if !folder {
                    let rows = data[vars].as_array_mut().ok_or("Missing variables")?;
                    let options = &f[if env { 2 } else { 11 }..];
                    for (i, name) in names.iter().enumerate() {
                        if let Some(row) = rows.iter_mut().find(|r| r["key"] == *name) {
                            if options[i] != "literal" {
                                row["secret_handle"] = json!(options[i]);
                                row["value"] = json!("")
                            } else if !field(row, "secret_handle").is_empty() {
                                return Err(
                                    "Provide the replacement literal in the variables list.".into(),
                                );
                            }
                        }
                    }
                    let extra = &options[names.len()..];
                    if !extra[0].trim().is_empty() {
                        let key = extra[0].trim();
                        if rows.iter().any(|r| r["key"] == key) {
                            return Err("Variable already exists.".into());
                        }
                        let mut row = json!({"key":key,"enabled":true,"value":""});
                        if extra[1] == "literal" {
                            row["value"] = json!(extra[2])
                        } else {
                            row["secret_handle"] = json!(extra[1])
                        }
                        rows.push(row)
                    }
                }
                s.sheet_request(
                    method.clone(),
                    path.clone(),
                    Some(data),
                    w,
                    cx,
                    |s, _, w, cx| {
                        s.close_sheet(cx);
                        s.refresh_hub(w, cx)
                    },
                );
                Ok(())
            }),
            w,
            cx,
        )
    }
    pub(super) fn request_folder(&mut self, req: Value, w: &mut Window, cx: &mut Cx) {
        let b = self.hub.data("Collection");
        let ws = &b["workspace"];
        let mut layers = vec![format!(
            "Workspace · {}\n{}",
            field(&ws["default_auth"], "type"),
            pairs_text(ws, "default_headers")
        )];
        let mut key = string(&req, "folder_id");
        let mut parents = vec![];
        for _ in 0..16 {
            let Some(folder) = array(b, "folders").iter().find(|v| v["id"] == key) else {
                break;
            };
            parents.push(format!(
                "{} · {}\n{}",
                title(folder),
                field(&folder["default_auth"], "type"),
                pairs_text(folder, "default_headers")
            ));
            key = string(folder, "parent_folder_id")
        }
        layers.extend(parents.into_iter().rev());
        layers.push(format!(
            "Request · {}\n{}",
            field(&req["auth"], "type"),
            pairs_text(&req, "headers")
        ));
        let sh = Sheet::new("Inherited settings", layers.join("\n\n"))
            .choices(
                "Move to",
                folder_options(b, ""),
                vec![string(&req, "folder_id")],
                false,
            )
            .action("Save folder", move |s, f, w, cx| {
                let mut data = req.clone();
                data["folder_id"] = json!((!f[0].is_empty()).then_some(&f[0]));
                s.sheet_request(
                    Method::PUT,
                    format!("/api/v1/http/requests/{}", field(&req, "id")),
                    Some(data),
                    w,
                    cx,
                    |s, _, w, cx| {
                        s.close_sheet(cx);
                        s.refresh_hub(w, cx)
                    },
                );
                Ok(())
            });
        self.show_sheet(sh, w, cx)
    }
    pub(super) fn import_files(&mut self, w: &mut Window, cx: &mut Cx) {
        let path = format!("/api/v1/http/workspaces/{}/import", self.selected(Http));
        let sh=Sheet::new("Import collection","Only the selected OpenAPI document, Bruno archive or .bru files in this folder will be uploaded.").path("File or folder",true,true,w,cx)
            .pick("Format",&["openapi","bru"],"openapi")
            .action("Import",move|s,f,w,cx|{
                let file=std::path::PathBuf::from(required(&f[0])?);let format=f[1].clone();let path=path.clone();
                let sh=s.hub.tools.sheet.as_mut().ok_or("Dialog closed.")?;let token=sh.token.clone();sh.busy=true;
                cx.spawn_in(w,async move|weak,cx|{
                    let result=cx.background_executor().spawn(async move{import_payload(&file,&format)}).await;
                    let _=weak.update_in(cx,|s,w,cx|{
                        let Some(sh)=s.hub.tools.sheet.as_mut().filter(|sh|Rc::ptr_eq(&sh.token,&token))else{return};sh.busy=false;
                        match result{Ok(data)=>s.sheet_request(Method::POST,path,Some(data),w,cx,|s,_,w,cx|{s.close_sheet(cx);s.refresh_hub(w,cx)}),Err(e)=>s.sheet_error(e,cx)}
                    });
                }).detach();Ok(())
            });
        self.show_sheet(sh, w, cx)
    }
}
fn import_payload(path: &Path, format: &str) -> Result<Value, &'static str> {
    let invalid = "Choose a regular file or Bruno folder under 16 MB.";
    if !path.is_absolute() || path.is_symlink() {
        return Err(invalid);
    }
    let mut remaining = 16 * 1024 * 1024;
    let mut read = |p: &Path| {
        use std::io::Read;
        if !p.is_file() || p.is_symlink() {
            return Err(invalid);
        }
        let mut bytes = vec![];
        std::fs::File::open(p)
            .map_err(|_| invalid)?
            .take(remaining + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid)?;
        remaining = remaining.checked_sub(bytes.len() as u64).ok_or(invalid)?;
        Ok(bytes)
    };
    if format == "bru" && path.is_dir() {
        let mut files = vec![];
        let mut dirs = vec![path.to_owned()];
        let mut count = 0;
        while let Some(dir) = dirs.pop() {
            for item in std::fs::read_dir(dir).map_err(|_| invalid)? {
                count += 1;
                if count > 5000 {
                    return Err("Choose a smaller folder.");
                }
                let p = item.map_err(|_| invalid)?.path();
                if p.is_symlink() {
                    continue;
                }
                if p.is_dir() {
                    dirs.push(p)
                } else if p.extension().is_some_and(|e| e == "bru") {
                    files.push(json!({"path":p.strip_prefix(path).map_err(|_|invalid)?,"content":String::from_utf8(read(&p)?).map_err(|_|invalid)?}))
                }
            }
        }
        if files.is_empty() {
            return Err("No Bruno files found.");
        }
        Ok(json!({"format":"bru","files":files}))
    } else {
        let bytes = read(path)?;
        if format == "bru" && bytes.starts_with(b"PK") {
            Ok(json!({"format":"bru","zip_base64":STANDARD.encode(bytes)}))
        } else {
            Ok(json!({"format":format,"content":String::from_utf8(bytes).map_err(|_|invalid)?}))
        }
    }
}

#[core::prelude::v1::test]
fn credentials_survive_edit_without_display() {
    let v = json!({"variables":[{"key":"a","secret_handle":"hidden","value":"test","enabled":true},{"key":"b","value":"x=y","enabled":false}]});
    let text = pairs_text(&v, "variables");
    assert!(!text.contains("hidden"));
    assert!(!text.contains("test"));
    assert_eq!(pairs(&text, &v, "variables").unwrap(), v["variables"]);
    assert!(!headers(&json!({"X-Api-Key":"value","Set-Cookie":["value"]})).contains("value"));
    assert!(!safe_url("https://someone:pw@example.org/?key=value").contains("pw"));
}

#[core::prelude::v1::test]
fn bruno_folder_import_keeps_subfolders_and_skips_symlinks() {
    let dir = std::env::temp_dir().join(format!("vesper-bru-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(dir.join("Nested")).unwrap();
    std::fs::write(dir.join("Nested/session.bru"), "fixture").unwrap();
    std::fs::write(dir.join("notes.md"), "private").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("notes.md"), dir.join("shortcut.bru")).unwrap();
    let imported = import_payload(&dir, "bru");
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(
        imported.unwrap()["files"],
        json!([{"path":"Nested/session.bru","content":"fixture"}])
    );
}
