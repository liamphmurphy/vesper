use super::*;

fn fixture() -> KnowledgeNetwork {
    decode_network(json!({
        "nodes":[
            {"id":"a","title":"Alpha","path":"Notes/Alpha","audience":"private"},
            {"id":"b","title":"Beta","path":"Notes/Beta","audience":"shared"},
            {"id":"c","title":"Gamma","path":"Gamma","audience":"shared"},
            {"id":"d","title":"Orphan","path":"Orphan","audience":"private"},
            {"id":"e","title":"Bot","path":"Bot","audience":"agent"}
        ],
        "links":[
            {"source":"a","target":"b"},{"source":"b","target":"c"},
            {"source":"c","target":"e"},{"source":"a","unresolved":"Docs/Plan"},
            {"source":"b","unresolved":"docs/plan"}
        ]
    }))
    .unwrap()
}

#[test]
fn graph_rejects_malformed_network_but_accepts_an_empty_vault() {
    assert!(decode_network(json!({"nodes":[]})).is_err());
    assert!(decode_network(json!({"nodes":[{}],"links":[]})).is_err());
    assert!(
        decode_network(json!({"nodes":[],"links":[]}))
            .unwrap()
            .nodes
            .is_empty()
    );
}

#[test]
fn scopes_and_depth_use_the_same_network_and_hide_agent_by_default() {
    let net = fixture();
    let mut filter = default_filter();
    let global = layout_network(&net, filter.clone());
    assert_eq!(global.nodes.len(), 4);
    assert_eq!(global.total_link_count, 2);
    assert_eq!(global.unresolved_count, 2);
    filter.scope = Scope::Local;
    filter.focus_page_id = Some("a".into());
    assert_eq!(layout_network(&net, filter.clone()).nodes.len(), 2);
    filter.hops = DomainInt(2);
    assert_eq!(layout_network(&net, filter.clone()).nodes.len(), 3);
    filter.include_agent = true;
    filter.hops = DomainInt(3);
    let local = layout_network(&net, filter.clone());
    assert!(local.nodes.iter().any(|n| n.id == "e"));
    assert!(!local.nodes.iter().any(|n| n.id == "d"));
    filter.scope = Scope::Global;
    filter.audience = Some(Audience::Shared);
    filter.show_orphans = false;
    assert_eq!(layout_network(&net, filter).total_link_count, 1);
}

#[test]
fn ghost_selection_and_creation_preserve_the_folder() {
    let net = fixture();
    let mut filter = default_filter();
    filter.show_unresolved = true;
    let s = layout_network(&net, filter);
    let ghosts: Vec<_> = s.nodes.iter().filter(|n| n.is_unresolved).collect();
    assert_eq!(ghosts.len(), 1);
    let targets = kn_shell_unresolved_targets(net);
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].sources.len(), 2);
    assert_eq!(targets[0].name, ghosts[0].title);
    assert_eq!(kn::parent_of(&targets[0].name), "Docs");
    assert_eq!(kn::name_of(&targets[0].name), "Plan");
}

#[test]
fn hit_test_accounts_for_sidebar_pan_and_zoom() {
    let s = layout_network(&fixture(), default_filter());
    let area = Bounds::new(point(px(233.), px(120.)), size(px(700.), px(500.)));
    let viewport = Viewport::default()
        .zoomed(1.25)
        .panned(10., -13., 700., 500., s.bounds);
    let n = &s.nodes[0];
    let p = viewport.world_to_screen(n.x, n.y, s.bounds, 700., 500.);
    let pos = area.origin + point(px(p.x as f32), px(p.y as f32));
    assert_eq!(canvas::hit(&s, viewport, area, pos).unwrap().id, n.id);
    assert!(canvas::hit(&s, viewport, area, point(px(-100.), px(-100.))).is_none());
}

#[test]
fn labels_are_single_line_and_search_matches_folders() {
    assert!(paint::matches("Overview", "Roadmap/Overview", "road"));
    assert_eq!(paint::label("Top\nline"), "Top line");
    let shortened = paint::label(&"界".repeat(30));
    assert_eq!(shortened.chars().count(), 28);
    assert!(shortened.ends_with('…'));
}
