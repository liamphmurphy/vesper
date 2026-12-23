// Shared by the screenshot harness and parser regression tests.
pub(in crate::shell) fn fixture(name: &str) -> String {
    if name == "ui-before-fares" {
        return "At $3 per ride, 12 single tickets cost $36. A monthly pass costs $60.\n\n- 12 rides cost $36.\n- 20 rides cost $60.\n- 24 rides cost $72.\n\nAt 20 rides the costs are equal. After that, the pass saves money.".into();
    }
    if name == "callouts" {
        return "Without one of those the request is rejected.\n\n\
> [!warning] A correction to what I told you earlier\n\
> I said Vesper checks that an image shows the right subject. Only `find_photos` does that. \
`<Image url>` fetches without checking (`photos.rs:343`).\n\n\
> [!note]\n> Context worth keeping in mind while you read.\n\n\
> [!tip]+ Faster way to check this\n> Run `golden_spine` with `TEST_DATABASE_URL` set.\n\n\
> [!caveat]- Assumptions behind this estimate\n> Hidden until opened.\n\n\
> [!conflict]\n> Two sources disagree; here is which one wins and why.\n\n\
> An ordinary quote stays a quote."
            .into();
    }
    if name == "ui-layout" {
        // The free-form example closes the guide.
        let guide = include_str!("../../../../../protocol/composable_replies.md");
        let body = guide
            .rsplit("```ui\n")
            .next()
            .unwrap()
            .split("\n```")
            .next()
            .unwrap();
        return format!("Here is how the two plans compare.\n\n```ui\n{body}\n```");
    }
    if let Some(index) = [
        "ui-weather",
        "ui-albums",
        "ui-savings",
        "ui-fares",
        "ui-timeline",
        "ui-diagram",
        "ui-map",
        "ui-controls",
    ]
    .iter()
    .position(|k| *k == name)
    {
        let guide = include_str!("../../../../../protocol/composable_replies.md");
        let body = guide
            .split("```ui\n")
            .nth(index + 1)
            .unwrap()
            .split("\n```")
            .next()
            .unwrap();
        let data = match index {
            0 => {
                let hours:Vec<_>=[39,40,41,42,44,46,48,49,48,46,44,42].iter().enumerate().map(|(i,t)|
                    serde_json::json!({"time":format!("2026-12-21T{:02}:00",i+8),"celsius":(*t as f64-32.)/1.8,"rain":([60,50,40,30,30,20,10,10,15,40,50,70][i]),"condition":"Partly cloudy"})
                ).collect();
                serde_json::json!({"1":{"kind":"forecast","place":"Portland, OR","zone":"America/Los_Angeles","hours":hours,"fahrenheit":true}})
            }
            1 => {
                let doc = vesper_client_rich_blocks::composed::parse(body, false).unwrap();
                let mut data = serde_json::json!({});
                doc.root.walk(&mut |node|{
                    if matches!(node.tag.as_str(),"Image"|"Tracks") {
                        let first=node.get("query")=="Future Nostalgia"||node.get("album")=="Future Nostalgia";
                        let (title,tracks,slug)=if first {("Future Nostalgia",["Future Nostalgia","Don't Start Now","Cool"],"fn")} else {("Radical Optimism",["End of an Era","Houdini","Training Season"],"ro")};
                        data[node.id.to_string()]=serde_json::json!({"kind":"artwork","title":title,"artist":"Dua Lipa","url":format!("https://example.org/{slug}.jpg"),"source":"https://music.apple.com/","tracks":tracks});
                    }
                });
                data
            }
            _ => serde_json::json!({}),
        };
        let lead = match index {
            0 => {
                "I’d go **between 2 and 4 PM**. It’s the warmest, driest part of the afternoon in this sample forecast.\n\n"
            }
            1 => {
                "On **Future Nostalgia**, the bass drives the song. On **Radical Optimism**, the guitars and synths get more room to breathe.\n\n"
            }
            3 => {
                "The pass starts saving you money at **21 rides per month**. Adjust the ride count to compare costs.\n\n"
            }
            4 => "Apollo 11 took **eight days** from launch to splashdown.\n\n",
            5 => {
                "The browser sends a request to the API. The API queries the database and returns the result.\n\n"
            }
            6 => "Portland lies **northwest** of Oregon City along the Willamette.\n\n",
            7 => "Try different tickets and group sizes to see how the total changes.\n\n",
            _ => "",
        };
        return format!("{lead}```ui\n{body}\n@data {data}\n```");
    }
    if name == "ui-before-weather" {
        return "It’s chilly in **Portland, Oregon**. In this sample forecast, the warmest and driest part of the afternoon is between 2 and 4 PM.\n\n- **Morning** — 39–42°F with rain likely.\n- **Afternoon** — A high of 49°F, with a 10% chance of rain at 3 PM.\n- **Evening** — Showers become more likely after 5 PM.".into();
    }
    if name == "ui-before-albums" {
        return "On **Future Nostalgia**, the bass drives the song. On **Radical Optimism**, the guitars and synths get more room to breathe.\n\n## Side by side\n\n| | Future Nostalgia | Radical Optimism |\n|---|---|---|\n| Released | 2020 | 2024 |\n| Sound | Disco pop | Psychedelic pop |\n| Start with | Physical | Houdini |\n\n## Sound\n\nA tight disco groove runs through even the breakup songs on *Future Nostalgia*. The rhythm loosens up on *Radical Optimism*.".into();
    }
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
