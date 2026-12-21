//! Offline screenshots only. Live views get these fields from the host.
use super::*;

impl Workspace {
    pub(in crate::shell::hub::tools::pages) fn sample_releases(&mut self) {
        let base = json!({"node_id":"local-app-host","context":"gke_project_us-west1-a_vesper","namespace":"vesper"});
        let mut data = base.clone();
        data["review"] = json!({"installed":[
            {"release":"vesper-runner","version":"0.7.3","revision":28,"status":"deployed"},
            {"release":"vesper","version":"0.7.2","revision":16,"status":"deployed"}
        ]});
        let at = now();
        for r in ALL {
            data[r.capability()] = Value::Bool(true);
            let ch = self.releases_mut().channel_mut(r);
            ch.data = base.clone();
            ch.data["release"] = json!(r.name());
            ch.latest = Some("0.7.4".into());
            let history = if r == Runner {
                vec![
                    ("0.7.3", 27, 7200, 84, "succeeded"),
                    ("0.7.2", 26, 98000, 58, "succeeded"),
                    ("0.7.2", 26, 180000, 12, "check_failed"),
                    ("0.7.1", 25, 410000, 71, "succeeded"),
                ]
            } else {
                vec![
                    ("0.7.2", 15, 86530, 128, "succeeded"),
                    ("0.7.1", 14, 361000, 106, "succeeded"),
                    ("0.7.0", 13, 675000, 123, "succeeded"),
                ]
            };
            ch.data["report"] = json!({"operations":history.into_iter().enumerate().map(|(i,(version,previous,ago,len,stage))|json!({
                "plan_id":format!("sample-{i}"),"stage":stage,"version":version,"previous_revision":previous,
                "started_at":at-ago-len,"updated_at":at-ago
            })).collect::<Vec<_>>()});
        }
        self.hub.data.insert(KEY, data);
    }
}
