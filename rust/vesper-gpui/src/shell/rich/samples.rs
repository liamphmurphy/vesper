// Shared by the screenshot harness and parser regression tests.
pub(in crate::shell) fn fixture(name: &str) -> String {
    if name == "forecast" {
        return r#"```forecast
{"title":"Lake trail","date":"Saturday, June 6 · Local time · Sample","unit":"C","hours":[{"time":"9 AM","temperature":14,"condition":"Bright spells","precipitation":15},{"time":"10 AM","temperature":16,"precipitation":10,"condition":"Clear"},{"time":"11 AM","temperature":19,"precipitation":5,"condition":"Sunny"},{"time":"Noon","temperature":21,"precipitation":15,"condition":"Sunny"},{"time":"1 PM","temperature":20,"precipitation":30,"condition":"Cloud building"},{"time":"2 PM","temperature":18,"precipitation":70,"condition":"Showers"},{"time":"3 PM","temperature":17,"precipitation":80,"condition":"Rain"}]}
```"#.into();
    }
    if name == "scoreboard" {
        return r#"```scoreboard
{"title":"City league","date":"Saturday, June 6 · Sample","games":[{"home":"Valley","away":"Lakeside","scores":[2,1],"status":"Final"},{"home":"West Hill","away":"South End","status":"6 PM"}]}
```"#.into();
    }
    if name == "sources" {
        return "See [[Roadmap]] for the release plan [7]. The benchmark report [4] covers both platforms.\n\nSources:\n4. [Benchmark report](https://example.org/benchmark)\n7. [[Roadmap]]".into();
    }
    if name == "bash" {
        return r#"```bash
# Check the workspace before building
export PROFILE="release"
cd "$HOME/Code/vesper" && git status --short
cargo test --locked --features snapshots | tee /tmp/results.log
```

```sh
make mac-app
git push origin main
```

```shell
echo "$HOME" && ls -al
```"#
            .into();
    }
    let marker = format!("```{name}\n");
    let drawing = match name {
        "math" => Some(r"\int_0^1 x^2 \,dx = \frac{1}{3}"),
        "mermaid" => {
            Some("flowchart LR\n A[Draft] --> B{Review}\n B --> C[Publish]\n B --> D[Revise]")
        }
        "svg-steps" => Some(
            "<svg width='420' height='130'><circle cx='65' cy='65' r='44' fill='var(--viz-1)'/><circle data-step='2' cx='210' cy='65' r='44' fill='var(--viz-2)'/></svg>\n1. One point\n2. Two points",
        ),
        _ => None,
    };
    if let Some(body) = drawing {
        return format!("{marker}{body}\n```");
    }
    let protocol = include_str!("../../../../../protocol/rich_blocks_skill.md");
    if let Some((_, rest)) = protocol.split_once(&marker) {
        let body = rest.split_once("\n```").unwrap().0;
        return format!("{marker}{body}\n```");
    }
    if name == "table" {
        return "| Page | What's implemented |\n|---|---|\n| **Home** | Dashboard, composer and agenda |\n| **Library** | Media previews, uploads and PDF highlighting |".into();
    }
    let body = match name {
        "map" => {
            r#"{"title":"Afternoon walk","pins":[{"label":"Park","lat":42.1,"lon":-72.7},{"label":"Library","lat":42.12,"lon":-72.64}]}"#
        }
        "timeline" => {
            r#"{"title":"Build","items":[{"lane":"CI","label":"Test","start":10,"end":20},{"lane":"CI","label":"Publish","start":20,"end":28}]}"#
        }
        "graph" => {
            r#"{"title":"Client architecture","nodes":[{"id":"Chat"},{"id":"Core"},{"id":"API"}],"edges":[{"from":"Chat","to":"Core","directed":true},{"from":"Core","to":"API","directed":true}]}"#
        }
        "plot" => {
            r#"{"title":"Signal comparison","functions":["a*sin(x)","cos(2x)"],"parameters":[{"name":"a","min":0,"max":2,"value":1,"step":0.1}]}"#
        }
        "scatter" => r#"{"series":[{"name":"Samples","points":[[1,2],[2,5],[3,4],[5,6]]}]}"#,
        "histogram" => r#"{"values":[1,2,2,4,4,4,4,5,6,6,7,8]}"#,
        "heatmap" => r#"{"xLabels":["A","B","C"],"yLabels":["1","2"],"matrix":[[4,2,1],[1,5,3]]}"#,
        "calendar-heatmap" => {
            r#"{"days":[{"date":"2026-02-14","value":1},{"date":"2026-02-17","value":3}]}"#
        }
        "waterfall" => {
            r#"{"items":[{"label":"Start","value":10,"kind":"start"},{"label":"Expense","value":-3},{"label":"Total","kind":"total"}]}"#
        }
        "sankey" => {
            r#"{"links":[{"from":"input","to":"a","value":3},{"from":"input","to":"b","value":8}]}"#
        }
        "sparkline" => r#"{"values":[1,4,2,3,5]}"#,
        _ => {
            r#"{"categories":["Mon","Tue","Wed","Thu","Fri"],"series":[{"name":"Web","values":[2,4,3,7,8]},{"name":"Mac","values":[4,2,4,2,5]}]}"#
        }
    };
    if matches!(name, "graph" | "plot" | "timeline" | "map") {
        return format!("{marker}{body}\n```");
    }
    let mut data: Value = serde_json::from_str(body).unwrap();
    data["type"] = name.into();
    data["title"] = format!("Example · {name}").into();
    format!("```chart\n{data}\n```")
}
use super::*;
