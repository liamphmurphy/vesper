//! Lower the composable tags to the same data consumed by the standalone
//! visual cards. Their parsers still enforce limits and domain-specific rules.
use super::{Node, Values, eval};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, &'static str>;

fn fields(s: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0i32;
    s.split(move |c| match c {
        '(' => {
            depth += 1;
            false
        }
        ')' => {
            depth -= 1;
            false
        }
        ',' => depth == 0,
        _ => false,
    })
    .map(str::trim)
}

fn pair(s: &str, vars: &Values) -> Result<[f64; 2]> {
    let mut iter = fields(s);
    let mut next = || {
        iter.next()
            .and_then(|v| eval(v, vars))
            .ok_or("Expected a pair of numbers")
    };
    let result = [next()?, next()?];
    if iter.next().is_some() {
        return Err("Too many coordinates");
    }
    Ok(result)
}

fn chart(n: &Node, vars: &Values) -> Result<String> {
    if let [body] = n.children.as_slice()
        && body.tag == "#"
        && n.props.is_empty()
    {
        // Full native chart JSON, including matrix, calendar, flow and waterfall data.
        return Ok(body.text.clone());
    }
    if n.props.contains_key("data") || n.children.iter().any(|s| s.tag != "Series") {
        return Err("Choose a projection, a chart with Series or a single chart JSON object");
    }
    let mut series = Vec::new();
    for s in &n.children {
        let mut item = json!({"name": s.get("name")});
        if n.get("type") == "scatter" {
            if s.props.contains_key("values") {
                return Err("Scatter needs points");
            }
            let points = s
                .get("points")
                .split(';')
                .map(|v| pair(v, vars))
                .collect::<Result<Vec<_>>>()?;
            item["points"] = json!(points);
        } else {
            if s.props.contains_key("points") {
                return Err("Use points only with scatter");
            }
            let mut values = Vec::new();
            for v in fields(s.get("values")) {
                values.push(if v == "null" {
                    Value::Null
                } else {
                    json!(eval(v, vars).ok_or("Invalid series expression")?)
                });
            }
            item["values"] = Value::Array(values);
        }
        series.push(item);
    }
    let categories: Vec<_> = n.get("categories").split(',').map(str::trim).collect();
    if !matches!(n.get("type"), "scatter" | "sparkline" | "histogram")
        && categories.iter().any(|s| s.is_empty())
    {
        return Err("Each chart category needs a label");
    }
    if matches!(n.get("type"), "sparkline" | "histogram") && series.len() != 1 {
        return Err("Use one series for this chart");
    }
    Ok(json!({
        "type": n.get("type"), "title":n.get("title"), "subtitle":n.get("subtitle"),
        "categories": categories, "series":series, "x":{"label":n.get("xLabel")},
        "y":{"label":n.get("yLabel"),"unit":n.get("unit")}
    })
    .to_string())
}

fn diagram(n: &Node, obj: &mut Value) -> Result<()> {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let directed = |node: &Node, default: bool| match node.get("directed") {
        "" => Ok(default),
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err("Use true or false for directed"),
    };
    let default = directed(n, true)?;
    let mut ids = std::collections::BTreeSet::new();
    for item in &n.children {
        if item.tag == "Node" {
            if !ids.insert(item.get("id").trim()) {
                return Err("Each node needs a unique id");
            }
            nodes.push(&item.props);
        } else {
            let mut edge = json!(item.props);
            edge["directed"] = directed(item, default)?.into();
            edges.push(edge);
        }
    }
    obj["nodes"] = json!(nodes);
    obj["edges"] = Value::Array(edges);
    Ok(())
}

fn coord([lat, lon]: [f64; 2]) -> Result<[f64; 2]> {
    if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Ok([lat, lon])
    } else {
        Err("Map coordinates are outside the latitude or longitude range")
    }
}

fn map(n: &Node, obj: &mut Value) -> Result<()> {
    let mut pins = Vec::new();
    let mut routes = Vec::new();
    let mut coords = Vec::new();
    for item in &n.children {
        if item.tag == "Pin" {
            let number = |key| {
                item.get(key)
                    .parse::<f64>()
                    .map_err(|_| "Pins need numeric coordinates")
            };
            let point = coord([number("lat")?, number("lon")?])?;
            coords.push(point);
            pins.push(json!({"lat":point[0],"lon":point[1],"label":item.get("label"),"detail":item.get("detail")}));
        } else {
            let points = item
                .get("points")
                .split(';')
                .map(|p| coord(pair(p, &Values::new())?))
                .collect::<Result<Vec<_>>>()?;
            if !(2..=500).contains(&points.len()) {
                return Err("Routes need 2 to 500 coordinate pairs");
            }
            routes.push(json!({"label":item.get("label"),"points":points}));
        }
    }
    if !n.get("route").is_empty() {
        if coords.len() < 2 {
            return Err("A route between pins needs at least two pins");
        }
        routes.push(json!({"label":n.get("route"),"points":coords}));
    }
    obj["pins"] = Value::Array(pins);
    obj["routes"] = Value::Array(routes);
    Ok(())
}

fn itinerary(n: &Node) -> Result<String> {
    if let [body] = n.children.as_slice()
        && body.tag == "#"
        && n.props.is_empty()
    {
        return Ok(body.text.clone());
    }
    if n.children.is_empty() || n.children.iter().any(|d| d.tag != "Day") {
        return Err("Itinerary needs Day entries or a single itinerary JSON object");
    }
    let mut days = Vec::new();
    for day in &n.children {
        if day.children.is_empty() {
            return Err("Each itinerary day needs at least one Stop");
        }
        let mut items = Vec::new();
        for stop in &day.children {
            if stop.get("title").trim().is_empty() {
                return Err("Each itinerary stop needs a title");
            }
            let mut item = serde_json::Map::new();
            for key in ["title", "time", "place", "kind", "confirmation", "note"] {
                let val = stop.get(key);
                if !val.trim().is_empty() {
                    item.insert(key.into(), json!(val));
                }
            }
            let (lat, lon) = (stop.get("lat"), stop.get("lon"));
            if !lat.is_empty() || !lon.is_empty() {
                let parse_num = |v: &str| {
                    v.parse::<f64>()
                        .map_err(|_| "Stop coordinates need numeric lat and lon")
                };
                let [lat, lon] = coord([parse_num(lat)?, parse_num(lon)?])?;
                item.insert("lat".into(), json!(lat));
                item.insert("lon".into(), json!(lon));
            }
            items.push(Value::Object(item));
        }
        let mut day_obj = serde_json::Map::new();
        for key in ["date", "label"] {
            let val = day.get(key);
            if !val.trim().is_empty() {
                day_obj.insert(key.into(), json!(val));
            }
        }
        day_obj.insert("items".into(), Value::Array(items));
        days.push(Value::Object(day_obj));
    }
    let mut out = serde_json::Map::new();
    if !n.get("title").trim().is_empty() {
        out.insert("title".into(), json!(n.get("title")));
    }
    out.insert("days".into(), Value::Array(days));
    Ok(Value::Object(out).to_string())
}

pub fn visual_source(n: &Node, vars: &Values) -> Result<(&'static str, String)> {
    let mut obj = json!({"title":n.get("title"),"subtitle":n.get("subtitle")});
    let kind = match n.tag.as_str() {
        "Chart" => return Ok(("chart", chart(n, vars)?)),
        "Itinerary" => return Ok(("itinerary", itinerary(n)?)),
        "Map" => {
            map(n, &mut obj)?;
            "map"
        }
        "Diagram" => {
            diagram(n, &mut obj)?;
            "graph"
        }
        "Timeline" => {
            if n.children.iter().any(|e| {
                e.props.contains_key("at")
                    && (e.props.contains_key("start") || e.props.contains_key("end"))
            }) {
                return Err("Use at for a milestone or start and end for a duration");
            }
            obj["unit"] = n.get("unit").into();
            obj["items"] = json!(
                n.children
                    .iter()
                    .map(|item| &item.props)
                    .collect::<Vec<_>>()
            );
            "timeline"
        }
        _ => return Err("Expected a visual component"),
    };
    Ok((kind, obj.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{charts, comparisons, graphs};
    fn source(s: &str) -> Result<String> {
        let d = super::super::parse(s, false).unwrap();
        visual_source(&d.root.children[0], &Values::from([("n".into(), 2.)])).map(|(_, s)| s)
    }

    #[test]
    fn series_use_local_math_and_preserve_data_gaps() {
        for t in [
            "bar",
            "line",
            "area",
            "stacked-area",
            "stacked-bar",
            "radar",
        ] {
            let raw = source(&format!(r#"<Chart type="{t}" categories="A, B, C" unit="mi"><Series name="Road" values="n*2,null,balance(1,1,0)"/></Chart>"#)).unwrap();
            let chart = charts::parse_rb_chart(raw).unwrap();
            assert_eq!(chart.y.unit.as_deref(), Some("mi"));
            assert_eq!(chart.series[0].values, [Some(4.), None, Some(12.)]);
        }
        let scatter =
            source(r#"<Chart type="scatter"><Series points="1,n; 3,4"/></Chart>"#).unwrap();
        assert_eq!(
            charts::parse_rb_chart(scatter).unwrap().series[0].points[0].y,
            2.
        );
        let matrix=source(r#"<Chart>{"type":"heatmap","xLabels":["Sun","Mon"],"yLabels":["High"],"matrix":[[8,9]]}</Chart>"#).unwrap();
        assert!(charts::parse_rb_chart(matrix).is_ok());
    }

    #[test]
    fn uses_existing_timeline_graph_and_map_rules() {
        let items=source(r#"<Timeline><Event at="2026-04-01" label="A"/><Event start="2026-04-02" end="2026-04-04" label="B" lane="Two"/></Timeline>"#).unwrap();
        assert_eq!(
            comparisons::parse_rb_timeline(items).unwrap().lanes.len(),
            2
        );
        let diagram =
            source(r#"<Diagram><Node id="a"/><Node id="b"/><Edge from="a" to="b"/></Diagram>"#)
                .unwrap();
        assert!(graphs::parse_rb_graph(diagram).unwrap().edges[0].directed);
        let map=source(r#"<Map route="Pacific"><Pin lat={1} lon={179}/><Pin lat={2} lon={-179}/><Route points="0,1;2,3" label="B"/></Map>"#).unwrap();
        let map = charts::parse_rb_map(map).unwrap();
        assert_eq!((map.pins.len(), map.routes.len()), (2, 2));
        assert!(
            graphs::parse_rb_graph(
                source(r#"<Diagram><Node id="a"/><Edge from="a" to="b"/></Diagram>"#).unwrap()
            )
            .is_err()
        );
        let trip = source(
            r#"<Itinerary title="Ashland weekend"><Day date="2027-05-01" label="Arrival"><Stop time="14:00" title="Lithia Park" kind="sight" place="Downtown" lat={42.1913} lon={-122.7155} note="Walk the creek trail." /></Day></Itinerary>"#,
        )
        .unwrap();
        let parsed = crate::interactive::itinerary::parse_rb_itinerary(trip).unwrap();
        assert_eq!(parsed.title.as_deref(), Some("Ashland weekend"));
        assert_eq!(parsed.days[0].items[0].title, "Lithia Park");
        assert_eq!(parsed.days[0].items[0].lat, Some(42.1913));
    }

    #[test]
    fn rejects_unsupported_expressions_and_corrupt_coordinates() {
        for s in [
            r#"<Chart type="bar" categories="A"><Series values="1/0"/></Chart>"#,
            r#"<Chart type="bar" categories="A"><Series values="run(3)"/></Chart>"#,
            r#"<Chart data={projection(1,2,3)}><Series values="4"/></Chart>"#,
            r#"<Map><Pin lat="NaN" lon={3}/></Map>"#,
            r#"<Map><Route points="1,2;91,3"/></Map>"#,
            r#"<Itinerary><Day><Stop title="Park" lat={95} lon={-122}/></Day></Itinerary>"#,
            r#"<Itinerary><Day><Stop time="10:00"/></Day></Itinerary>"#,
            r#"<Diagram><Node id="n"/><Node id="n"/></Diagram>"#,
            r#"<Timeline><Event at={1} end={3} label="A"/></Timeline>"#,
        ] {
            assert!(source(s).is_err(), "{s}");
        }
    }
}
