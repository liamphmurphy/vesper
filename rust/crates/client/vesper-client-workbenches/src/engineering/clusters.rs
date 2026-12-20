//! Topology derived solely from the reduced Kubernetes snapshot. Never infer
//! ownership from name prefixes, shared images or a matching name in another ns.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use vesper_client_foundation::layout::{ElkEdge, ElkError, ElkGraph, ElkNode, elk_layout_graph};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Deployment,
    ReplicaSet,
    Pod,
    Service,
    Ingress,
    Node,
}
use Kind::*;

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Deployment => "Deployment",
            ReplicaSet => "ReplicaSet",
            Pod => "Pod",
            Service => "Service",
            Ingress => "Ingress",
            Node => "Node",
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Resource {
    pub kind: Kind,
    pub namespace: String,
    pub name: String,
}

fn text<'a>(v: &'a Value, field: &str) -> &'a str {
    v[field].as_str().unwrap_or_default()
}

fn list<'a>(v: &'a Value, field: &str) -> &'a [Value] {
    v[field].as_array().map_or(&[], Vec::as_slice)
}

impl Resource {
    pub fn new(kind: Kind, value: &Value) -> Self {
        Self {
            kind,
            namespace: text(value, "namespace").into(),
            name: text(value, "name").into(),
        }
    }

    fn sibling(&self, kind: Kind, name: &str) -> Self {
        Self {
            kind,
            namespace: self.namespace.clone(),
            name: name.into(),
        }
    }
}

pub struct Ownership<'a> {
    pub items: Vec<(Resource, &'a Value)>,
    /// Pairs of indices into items. Ingress and Service edges are routes.
    pub edges: Vec<(usize, usize)>,
    pub expandable: BTreeSet<Resource>,
    pub expanded: BTreeSet<Resource>,
}

/// Keep only actual links between returned resources. Missing parents (RBAC,
/// truncation or a rollout in progress) leave visible, independent roots.
pub fn ownership<'a>(
    snapshot: &'a Value,
    namespace: &str,
    query: &str,
    expanded: &BTreeSet<Resource>,
    selected: Option<&Resource>,
) -> Ownership<'a> {
    let mut items = BTreeMap::new();
    for (kind, field) in [
        (Deployment, "deployments"),
        (ReplicaSet, "replica_sets"),
        (Pod, "pods"),
        (Service, "services"),
        (Ingress, "ingresses"),
    ] {
        for v in list(snapshot, field) {
            let id = Resource::new(kind, v);
            if !id.name.is_empty() && (namespace.is_empty() || id.namespace == namespace) {
                items.insert(id, v);
            }
        }
    }
    let mut edges = BTreeSet::new();
    let mut parent = BTreeMap::new();
    for (id, v) in &items {
        let resolve =
            |kind, name: &str| items.get_key_value(&id.sibling(kind, name)).map(|(k, _)| k);
        match id.kind {
            Ingress => {
                for route in list(v, "routes") {
                    if let Some(target) = resolve(Service, text(route, "service_name")) {
                        edges.insert((id, target));
                    }
                }
            }
            Service => {
                for name in list(v, "target_deployments")
                    .iter()
                    .filter_map(Value::as_str)
                {
                    if let Some(target) = resolve(Deployment, name) {
                        edges.insert((id, target));
                    }
                }
            }
            ReplicaSet | Pod => {
                let owner = match text(v, "owner_kind") {
                    "Deployment" => resolve(Deployment, text(v, "owner_name")),
                    "ReplicaSet" if id.kind == Pod => resolve(ReplicaSet, text(v, "owner_name")),
                    _ => None,
                }
                .or_else(|| {
                    if id.kind == Pod {
                        resolve(Deployment, text(v, "deployment_name"))
                    } else {
                        None
                    }
                });
                if let Some(owner) = owner {
                    parent.insert(id, owner);
                    edges.insert((owner, id));
                }
            }
            _ => {}
        }
    }

    let deployment = |id: &Resource| {
        parent.get(id).copied().and_then(|owner| {
            if owner.kind == Deployment {
                Some(owner)
            } else {
                parent.get(owner).copied()
            }
        })
    };
    let expandable: BTreeSet<_> = parent
        .values()
        .filter(|r| r.kind == Deployment)
        .map(|r| (*r).clone())
        .collect();
    let mut open: BTreeSet<_> = expanded.intersection(&expandable).cloned().collect();
    if let Some(dep) = selected.and_then(deployment) {
        open.insert(dep.clone());
    }
    let mut visible = BTreeSet::new();
    if !query.is_empty() {
        for (id, v) in &items {
            if matches_query(v, query) {
                visible.insert(id);
                if let Some(dep) = deployment(id) {
                    open.insert(dep.clone());
                }
            }
        }
        // Keep the upstream route and owners of each hit, without unrelated siblings.
        for kind in [Pod, ReplicaSet, Deployment, Service] {
            for &(from, to) in &edges {
                if to.kind == kind && visible.contains(to) {
                    visible.insert(from);
                }
            }
        }
    }
    let shown: Vec<_> = items
        .iter()
        .filter(|(id, _)| {
            if query.is_empty() {
                deployment(id).is_none_or(|d| open.contains(d))
            } else {
                visible.contains(*id)
            }
        })
        .map(|(id, v)| (id.clone(), *v))
        .collect();
    let indices: BTreeMap<_, _> = shown
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (id, i))
        .collect();
    let edges = edges
        .into_iter()
        .filter_map(|(a, b)| Some((*indices.get(a)?, *indices.get(b)?)))
        .collect();
    Ownership {
        items: shown,
        edges,
        expandable,
        expanded: open,
    }
}

/// Search displayed values, never wire keys (e.g. "one" must not match "zone").
pub fn matches_query(v: &Value, query: &str) -> bool {
    fn contains(v: &Value, needle: &str) -> bool {
        match v {
            Value::Object(fields) => fields.values().any(|v| contains(v, needle)),
            Value::Array(items) => items.iter().any(|v| contains(v, needle)),
            Value::String(s) => s.to_ascii_lowercase().contains(needle),
            Value::Null => false,
            _ => v.to_string().contains(needle),
        }
    }
    query.is_empty() || contains(v, &query.to_ascii_lowercase())
}

/// Panning and zooming only change the projection. The layout depends on
/// ordered edges, the number of equally sized tiles, and their dimensions.
#[derive(Debug, Clone, Default)]
pub struct OwnershipLayout {
    dimensions: (f64, f64),
    edges: Vec<(usize, usize)>,
    graph: Option<std::sync::Arc<ElkGraph>>,
}

impl OwnershipLayout {
    pub fn resolve(
        &mut self,
        source: &Ownership<'_>,
        width: f64,
        height: f64,
    ) -> Result<std::sync::Arc<ElkGraph>, ElkError> {
        if self.dimensions == (width, height)
            && self.edges == source.edges
            && let Some(g) = &self.graph
            && g.children.len() == source.items.len()
        {
            return Ok(g.clone());
        }
        let layout = std::sync::Arc::new(source.layout(width, height)?);
        self.dimensions = (width, height);
        self.edges.clone_from(&source.edges);
        self.graph = Some(layout.clone());
        Ok(layout)
    }
}

impl Ownership<'_> {
    pub fn layout(&self, width: f64, height: f64) -> Result<ElkGraph, ElkError> {
        let children = (0..self.items.len())
            .map(|i| ElkNode {
                id: i.to_string(),
                width: Some(width),
                height: Some(height),
                children: None,
                edges: None,
                labels: None,
                ports: None,
                layout_options: None,
                x: None,
                y: None,
            })
            .collect();
        let edges = self
            .edges
            .iter()
            .enumerate()
            .map(|(i, (a, b))| ElkEdge {
                id: format!("link-{i}"),
                sources: vec![a.to_string()],
                targets: vec![b.to_string()],
                sections: None,
                labels: None,
                layout_options: None,
            })
            .collect();
        elk_layout_graph(ElkGraph {
            id: "cluster".into(),
            x: None,
            y: None,
            width: None,
            height: None,
            children,
            edges,
            layout_options: Some(
                [
                    ("elk.spacing.nodeNode".into(), "12".into()),
                    (
                        "elk.layered.spacing.nodeNodeBetweenLayers".into(),
                        "30".into(),
                    ),
                ]
                .into(),
            ),
        })
    }
}

#[derive(Default)]
pub struct Placement<'a> {
    pub name: &'a str,
    pub node: Option<&'a Value>,
    pub pods: Vec<&'a Value>,
}

/// Keep empty nodes, known assignments to unreadable nodes and unscheduled
/// pods distinct. Sort independently of kubectl's return order for stable grids.
pub fn placement<'a>(snapshot: &'a Value, namespace: &str, query: &str) -> Vec<Placement<'a>> {
    let mut groups = BTreeMap::new();
    for node in list(snapshot, "nodes") {
        let name = text(node, "name");
        if !name.is_empty() {
            groups.insert(
                name,
                Placement {
                    name,
                    node: Some(node),
                    pods: vec![],
                },
            );
        }
    }
    for pod in list(snapshot, "pods") {
        if !namespace.is_empty() && text(pod, "namespace") != namespace {
            continue;
        }
        let name = text(pod, "node_name");
        groups
            .entry(name)
            .or_insert_with(|| Placement {
                name,
                ..Default::default()
            })
            .pods
            .push(pod);
    }
    let mut groups: Vec<_> = groups
        .into_values()
        .filter_map(|mut group| {
            if !group.node.is_some_and(|node| matches_query(node, query)) {
                group.pods.retain(|pod| matches_query(pod, query));
                if group.pods.is_empty() {
                    return None;
                }
            }
            group
                .pods
                .sort_by_key(|p| (text(p, "namespace"), text(p, "name")));
            Some(group)
        })
        .collect();
    groups.sort_by_key(|g| {
        let node = g.node.unwrap_or(&Value::Null);
        (
            g.node.is_none(),
            g.name.is_empty(),
            text(node, "region"),
            text(node, "zone"),
            g.name,
        )
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot() -> Value {
        json!({
            "ingresses":[{"name":"edge","namespace":"a","routes":[{"service_name":"web"},{"service_name":"web"}]}],
            "services":[{"name":"web","namespace":"a","target_deployments":["api","missing"]}],
            "deployments":[{"name":"api","namespace":"b"},{"name":"api","namespace":"a"}],
            "replica_sets":[{"name":"rs","namespace":"a","owner_kind":"Deployment","owner_name":"api"}],
            "pods":[
                {"name":"two","namespace":"a","owner_name":"rs","owner_kind":"ReplicaSet","node_name":"x"},
                {"name":"one","namespace":"a","owner_name":"rs","owner_kind":"ReplicaSet","node_name":"x"},
                {"name":"one","namespace":"b","owner_name":"rs","owner_kind":"ReplicaSet","node_name":"hidden"},
                {"name":"pending","namespace":"a","owner_name":"api","owner_kind":"Job"}
            ],
            "nodes":[{"name":"x","zone":"east"},{"name":"y","zone":"west"}]
        })
    }

    #[test]
    fn camera_moves_reuse_layout_until_graph_or_text_size_changes() {
        let snap = snapshot();
        let mut graph = ownership(&snap, "", "", &BTreeSet::new(), None);
        let mut cache = OwnershipLayout::default();
        let layout = cache.resolve(&graph, 200., 96.).unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &layout,
            &cache.resolve(&graph, 200., 96.).unwrap()
        ));
        graph.edges.pop();
        let changed = cache.resolve(&graph, 200., 96.).unwrap();
        assert_eq!(changed.edges.len(), graph.edges.len());
        assert!(!std::sync::Arc::ptr_eq(
            &changed,
            &cache.resolve(&graph, 350., 168.).unwrap()
        ));
    }

    #[test]
    fn collapsed_rollout_expands_in_namespace_and_lays_out_left_to_right() {
        let snap = snapshot();
        let graph = ownership(&snap, "", "", &BTreeSet::new(), None);
        assert_eq!(graph.items.len(), 6);
        assert_eq!(graph.edges.len(), 2);
        let dep = Resource::new(Deployment, &snap["deployments"][1]);
        assert_eq!(graph.expandable, BTreeSet::from([dep.clone()]));
        let graph = ownership(&snap, "a", "", &BTreeSet::from([dep]), None);
        assert_eq!(graph.items.len(), 7);
        assert_eq!(graph.edges.len(), 5);
        let layout = graph.layout(200., 96.).unwrap();
        assert_eq!(layout, graph.layout(200., 96.).unwrap());
        for &(from, to) in &graph.edges {
            assert!(layout.children[from].x.unwrap() + 200. < layout.children[to].x.unwrap());
        }
        assert!(
            layout
                .edges
                .iter()
                .all(|e| e.sections.as_ref().is_some_and(|s| !s.is_empty()))
        );
    }

    #[test]
    fn selecting_or_searching_a_replica_reveals_its_chain() {
        let snap = snapshot();
        let pod = Resource::new(Pod, &snap["pods"][0]);
        let graph = ownership(&snap, "", "", &BTreeSet::new(), Some(&pod));
        assert_eq!(graph.expanded.len(), 1);
        assert!(graph.items.iter().any(|(k, _)| k == &pod));
        let graph = ownership(&snap, "", "TWO", &BTreeSet::new(), None);
        assert_eq!(graph.items.len(), 5);
        assert_eq!(graph.edges.len(), 4);
        assert!(graph.items.iter().all(|(k, _)| k.namespace == "a"));
        assert!(
            ownership(&snap, "b", "two", &BTreeSet::new(), None)
                .items
                .is_empty()
        );
    }

    #[test]
    fn partial_ownership_preserves_orphans_and_explicit_deployment_links() {
        let mut snap = snapshot();
        snap["replica_sets"] = Value::Null;
        snap["pods"][0]["deployment_name"] = json!("api");
        let graph = ownership(&snap, "a", "", &BTreeSet::new(), None);
        assert!(!graph.items.iter().any(|(k, _)| k.name == "two"));
        assert!(graph.items.iter().any(|(k, _)| k.name == "one"));
        assert!(graph.items.iter().any(|(k, _)| k.name == "pending"));
        assert!(
            ownership(&Value::Null, "", "", &BTreeSet::new(), None)
                .items
                .is_empty()
        );
    }

    #[test]
    fn placement_keeps_empty_hidden_and_unscheduled_nodes_distinct() {
        let snap = snapshot();
        let groups = placement(&snap, "", "");
        assert_eq!(
            groups.iter().map(|g| g.name).collect::<Vec<_>>(),
            ["x", "y", "hidden", ""]
        );
        assert_eq!(groups[0].pods[0]["name"], "one");
        assert!(groups[1].pods.is_empty());
        assert!(groups[2].node.is_none());
        assert_eq!(groups[3].pods[0]["name"], "pending");
        assert_eq!(placement(&snap, "a", "one").len(), 1);
        assert_eq!(placement(&snap, "", "east")[0].pods.len(), 2);
        assert_eq!(placement(&snap, "b", "").len(), 3);
    }
}
